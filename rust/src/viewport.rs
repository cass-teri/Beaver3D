use crate::pathtrace::bsdf::{anisotropic_alpha, surface_tangent};
use crate::{assets::SceneAssets, document::*, shader_presets::ShaderPreset};
use eframe::egui::{Color32, ColorImage};
use serde::{Deserialize, Serialize};

pub(crate) mod navigation;
mod occlusion;

#[derive(Clone, Serialize, Deserialize)]
pub struct Camera {
    pub yaw: f32,
    pub pitch: f32,
    #[serde(default)]
    pub roll: f32,
    pub distance: f32,
    pub pan: [f32; 2],
    /// Orbit-center offset in normalized world units; zero in older projects.
    #[serde(default)]
    pub target: V3,
}
impl Default for Camera {
    fn default() -> Self {
        Self {
            yaw: 0.55,
            pitch: 0.22,
            roll: 0.,
            distance: 4.7,
            pan: [0.; 2],
            target: [0.; 3],
        }
    }
}
impl Camera {
    pub(crate) fn eye(&self) -> V3 {
        self.unrotate_point([-self.pan[0], -self.pan[1], self.distance])
    }

    pub(crate) fn rotate_point(&self, point: V3) -> V3 {
        CameraBasis::new(self).rotate(sub(point, self.target))
    }

    pub(crate) fn unrotate_point(&self, point: V3) -> V3 {
        add(self.target, CameraBasis::new(self).unrotate(point))
    }

    pub fn preferred_usd_metadata(doc: &Document) -> Option<&serde_json::Value> {
        let cameras = doc.usd.as_ref()?["cameras"].as_array()?;
        cameras
            .iter()
            .find(|c| c["name"].as_str().is_some_and(|n| n.ends_with("_mainCU")))
            .or_else(|| {
                cameras
                    .iter()
                    .find(|c| c["name"].as_str().is_some_and(|n| n.ends_with("_main")))
            })
    }
    #[cfg(test)]
    pub fn preferred_usd(doc: &Document) -> Option<(Self, f32, f32)> {
        let camera = Self::preferred_usd_metadata(doc)?;
        let (view, focal, scale, _) = Self::from_usd(doc, camera)?;
        Some((view, focal, scale))
    }

    pub fn from_usd(
        doc: &Document,
        authored: &serde_json::Value,
    ) -> Option<(Self, f32, f32, bool)> {
        let usd = doc.usd.as_ref()?;
        let convert = |p: V3| {
            if usd["upAxis"].as_str() == Some("Z") {
                [p[0], p[2], -p[1]]
            } else {
                p
            }
        };
        let units = usd["metersPerUnit"].as_f64()? as f32;
        let (camera, extent) =
            Self::from_transform(doc, &authored["worldTransform"], units, convert)?;
        let aperture = authored["verticalAperture"].as_f64()? as f32;
        let focal = authored["focalLength"].as_f64()? as f32;
        if aperture <= 0. || focal <= 0. {
            return None;
        }
        let ortho = authored["projection"].as_str() == Some("orthographic");
        let scale = if ortho {
            let height = aperture * units * 0.1 * 2. / extent;
            (camera.distance * 50.) / (1.5 * focal * height)
        } else {
            33.333333 / aperture
        };
        (scale.is_finite() && scale > 0.).then_some((camera, focal, scale, ortho))
    }

    pub fn from_legacy(
        doc: &Document,
        settings: &serde_json::Value,
    ) -> Option<(Self, Option<f32>)> {
        let (view, extent) = Self::from_transform(doc, &settings["cameraTransform"], 1., |v| v)?;
        let scale = (settings["orthographic"] == true)
            .then(|| {
                let height = settings["cameraScale"].as_f64()? as f32 * 2. / extent;
                let focal = settings["focalLength"].as_f64().unwrap_or(50.) as f32;
                let scale = view.distance * 50. / (1.5 * focal * height);
                (scale.is_finite() && scale > 0.).then_some(scale)
            })
            .flatten();
        let scale = scale.or_else(|| {
            let sensor = settings["cameraSensorHeight"].as_f64()? as f32;
            (sensor.is_finite() && sensor > 0. && settings["orthographic"] != true)
                .then_some(33.333333 / sensor)
        });
        Some((view, scale))
    }

    fn from_transform(
        doc: &Document,
        transform: &serde_json::Value,
        units: f32,
        convert: impl Fn(V3) -> V3,
    ) -> Option<(Self, f32)> {
        let values = transform.as_array()?;
        if values.len() != 16 {
            return None;
        }
        let matrix: Vec<_> = values
            .iter()
            .map(|v| v.as_f64().map(|v| v as f32))
            .collect::<Option<_>>()?;
        if !matrix.iter().all(|v| v.is_finite()) || !units.is_finite() || units <= 0. {
            return None;
        }
        let back = unit(convert([matrix[8], matrix[9], matrix[10]]));
        let right = unit(convert([matrix[0], matrix[1], matrix[2]]));
        if dot(back, back) < 0.5 || dot(right, right) < 0.5 {
            return None;
        }
        let yaw = back[0].atan2(back[2]);
        let pitch = back[1].clamp(-1., 1.).asin();
        let unrolled = Self {
            yaw,
            pitch,
            ..Self::default()
        };
        let [rx, ry, _] = CameraBasis::new(&unrolled).rotate(right);
        let roll = ry.atan2(rx);
        let (center, extent) = doc.bounds();
        let origin = mul(convert([matrix[12], matrix[13], matrix[14]]), units);
        let origin = mul(sub(origin, center), 2. / extent);
        let basis = Self { roll, ..unrolled };
        let [x, y, distance] = CameraBasis::new(&basis).rotate(origin);
        if !distance.is_finite() || distance <= 0. {
            return None;
        }
        Some((
            Self {
                distance,
                pan: [-x, -y],
                ..basis
            },
            extent,
        ))
    }
}
/// Camera-space axes expressed in normalized world coordinates.
pub(crate) struct CameraBasis([V3; 3]);

impl CameraBasis {
    pub(crate) fn new(camera: &Camera) -> Self {
        let (sy, cy) = camera.yaw.sin_cos();
        let (sp, cp) = camera.pitch.sin_cos();
        let (sr, cr) = camera.roll.sin_cos();
        let right = [cy, 0., -sy];
        let up = [-sy * sp, cp, -cy * sp];
        Self([
            add(mul(right, cr), mul(up, sr)),
            add(mul(right, -sr), mul(up, cr)),
            [sy * cp, sp, cy * cp],
        ])
    }

    pub(crate) fn rotate(&self, v: V3) -> V3 {
        self.0.map(|axis| dot(axis, v))
    }

    pub(crate) fn unrotate(&self, v: V3) -> V3 {
        add(
            add(mul(self.0[0], v[0]), mul(self.0[1], v[1])),
            mul(self.0[2], v[2]),
        )
    }
}

pub const IDENTITY_AXES: [V3; 3] = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];

pub const DEFAULT_HAZE_DENSITY: f32 = 0.;
pub const DEFAULT_GLASS_SOFTNESS: f32 = 0.;

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CameraResponse {
    #[default]
    Srgb,
    Gamma22,
    Gamma18,
}

impl CameraResponse {
    pub const ALL: [Self; 3] = [Self::Srgb, Self::Gamma22, Self::Gamma18];

    pub fn from_setting(key: Option<&str>) -> Self {
        Self::ALL
            .into_iter()
            .find(|response| Some(response.choice().0) == key)
            .unwrap_or_default()
    }

    pub fn choice(self) -> (&'static str, &'static str) {
        match self {
            Self::Srgb => ("srgb", "sRGB"),
            Self::Gamma22 => ("gamma22", "Gamma 2.2"),
            Self::Gamma18 => ("gamma18", "Gamma 1.8"),
        }
    }

    fn encode(self, value: f32) -> f32 {
        match self {
            Self::Srgb if value <= 0.0031308 => 12.92 * value,
            Self::Srgb => 1.055 * value.powf(1. / 2.4) - 0.055,
            Self::Gamma22 => value.powf(1. / 2.2),
            Self::Gamma18 => value.powf(1. / 1.8),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub(crate) enum TraceProjection {
    #[default]
    Standard,
    Panorama,
    Stereo,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct CameraOptics {
    pub projection: TraceProjection,
    pub eye_separation: f32,
    pub convergence: f32,
    pub aperture_blades: u32,
    pub aperture_aspect: Option<f32>,
    pub shutter: Option<(Camera, [f32; 2])>,
    #[serde(skip)]
    pub(crate) geometry: Option<std::sync::Arc<crate::pathtrace::motion::Geometry>>,
}

impl CameraOptics {
    pub(crate) fn requires_cpu(&self) -> bool {
        self.projection != TraceProjection::Standard
            || self.aperture_blades >= 3
            || self.aperture_aspect.is_some_and(|aspect| aspect != 1.)
            || self.shutter.is_some()
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct RenderOptions {
    pub shader: ShaderPreset,
    pub style_strength: f32,
    pub painted_cinema: crate::shader_presets::PaintedCinema,
    pub ortho: bool,
    pub wire: bool,
    pub exposure: f32,
    pub gamma: f32,
    pub saturation: f32,
    pub white_balance: V3,
    pub highlight_compression: f32,
    #[serde(default)]
    pub(crate) post_process: crate::post_process::Settings,
    #[serde(default)]
    pub(crate) camera_optics: CameraOptics,
    #[serde(default)]
    pub(crate) render_layer: Option<String>,
    pub camera_response: CameraResponse,
    pub vignette: f32,
    pub dither: bool,
    pub key: f32,
    pub fill: f32,
    pub rim: f32,
    pub lens: Option<[f32; 2]>, // aperture radius and focus distance in normalized coordinates
    pub shadow_softness: f32,
    pub reinhard: bool,
    #[serde(skip)]
    pub(crate) display_transform: Option<std::sync::Arc<crate::imager::DisplayTable>>,
    #[serde(skip)]
    pub(crate) display_lut: Option<std::sync::Arc<crate::imager::Lut>>,
    pub(crate) lut_strength: f32,
    pub ground: Option<f32>, // normalized export-only shadow plane
    pub ambient: f32,
    pub light_angle: f32,
    pub background: V3,
    pub transparent: bool,
    pub focal: f32,
    pub environment_rotation: f32,
    pub environment_axes: [V3; 3],
    pub environment_background: bool,
    pub environment_reflections: bool,
    pub environment_tint: V3,
    pub atmosphere: f32,
    pub glass_softness: f32,
    pub transport: TransportOptions,
    pub studio_directions: Option<[V3; 3]>,
    pub studio_colors: [V3; 3],
}
#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SurfaceOverride {
    #[default]
    Off,
    Clay,
    Irradiance,
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct VolumeOptions {
    pub distance: f32,
    pub step: f32,
    pub light_samples: u32,
}

impl Default for VolumeOptions {
    fn default() -> Self {
        Self {
            distance: 4.,
            step: 4.,
            light_samples: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Spectrum {
    #[default]
    Rgb,
    D65,
    Flat,
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct TransportOptions {
    pub depth: [u32; 3], // diffuse, glossy, transmission
    pub termination: f32,
    pub gi_clamp: f32,
    pub firefly_clamp: f32,
    pub ray_epsilon: f32, // normalized scene coordinates
    pub alpha_shadows: bool,
    /// Adobe OpenPBR translucent shadows through smooth glass and subsurface media.
    #[serde(default = "translucent_shadows_default")]
    pub translucent_shadows: bool,
    pub neural_cache: bool,
    pub spectrum: Spectrum,
    pub volume: VolumeOptions,
    #[serde(default)]
    pub denoise_volume: bool,
    pub surface_override: SurfaceOverride,
    pub toon_shadow_ambient: f32,
    pub filter_width: f32, // box filter width in pixels
}
fn translucent_shadows_default() -> bool {
    true
}
impl Default for TransportOptions {
    fn default() -> Self {
        Self {
            depth: [128; 3],
            termination: 1.,
            gi_clamp: 0.,
            firefly_clamp: 0.,
            ray_epsilon: 0.0001,
            alpha_shadows: false,
            translucent_shadows: true,
            neural_cache: false,
            spectrum: Spectrum::Rgb,
            volume: VolumeOptions::default(),
            denoise_volume: false,
            surface_override: SurfaceOverride::Off,
            toon_shadow_ambient: 1.,
            filter_width: 1.,
        }
    }
}
impl RenderOptions {
    pub fn environment_local(&self, direction: V3) -> V3 {
        self.environment_axes.map(|axis| dot(axis, direction))
    }

    pub fn environment_world(&self, direction: V3) -> V3 {
        let [x, y, z] = self.environment_axes;
        add(
            add(mul(x, direction[0]), mul(y, direction[1])),
            mul(z, direction[2]),
        )
    }

    fn tone_map(&self, value: f32) -> f32 {
        if self.reinhard {
            let value = value.max(0.);
            value / (1. + value)
        } else {
            crate::assets::filmic(value)
        }
    }

    pub(crate) fn vignette_gain(&self, index: usize, [width, height]: [usize; 2]) -> f32 {
        if self.vignette == 0. {
            return 1.;
        }
        let x = 2. * ((index % width) as f32 + 0.5) / width as f32 - 1.;
        let y = 2. * ((index / width) as f32 + 0.5) / height as f32 - 1.;
        1. - self.vignette * (x * x + y * y) * 0.5
    }

    pub(crate) fn dither_offset(&self, index: usize) -> f32 {
        if !self.dither {
            return 0.;
        }
        // Stable per-pixel noise in units of one 8-bit code value.
        let bits = (index as u32).wrapping_mul(0x9e37_79b9);
        let bits = (bits ^ (bits >> 16)).wrapping_mul(0x7feb_352d);
        ((bits ^ (bits >> 15)) & 0xffff) as f32 / 65536.
    }

    pub(crate) fn display_rgb(&self, linear: V3, exposure_scale: f32, vignette_gain: f32) -> V3 {
        let mut exposed: V3 =
            std::array::from_fn(|i| linear[i] * exposure_scale * self.white_balance[i]);
        if self.highlight_compression > 0. {
            let peak = exposed.into_iter().fold(0_f32, f32::max);
            if peak > 1. && peak.is_finite() {
                let excess = peak - 1.;
                let compressed = 1. + excess / (1. + self.highlight_compression * excess);
                exposed = mul(exposed, compressed / peak);
            }
        }
        let mut mapped = if let Some(transform) = &self.display_transform {
            transform.apply(mul(exposed, vignette_gain))
        } else {
            exposed.map(|value| self.tone_map(value))
        };
        if self.saturation != 1. {
            let [r, g, b] = mapped;
            let gray = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            mapped = mapped.map(|value| gray + (value - gray) * self.saturation);
        }
        let display = mapped.map(|value| {
            let mut value = value.max(0.);
            if self.gamma != 1. {
                value = value.powf(self.gamma.recip());
            }
            if self.display_transform.is_some() {
                value
            } else {
                self.camera_response.encode(value * vignette_gain)
            }
        });
        self.display_lut.as_ref().map_or(display, |lut| {
            crate::imager::grade(lut, self.lut_strength, display)
        })
    }

    pub fn paint_layers(&self) -> Option<crate::shader_presets::PaintedCinema> {
        (self.shader == ShaderPreset::PaintedCinema
            && self.transport.surface_override == SurfaceOverride::Off)
            .then_some(self.painted_cinema)
    }

    pub fn style_finish(&self) -> crate::style_finish::Finish {
        crate::style_finish::Finish {
            preset: self.shader,
            strength: if self.paint_layers().is_some_and(|paint| paint.pass != 0) {
                0.
            } else {
                self.style_strength
            },
        }
    }

    pub fn directions(&self) -> [V3; 3] {
        self.studio_directions.unwrap_or([
            unit([self.light_angle.cos(), 0.8, self.light_angle.sin()]),
            unit([-0.7, 0.3, 0.6]),
            unit([0.35, 0.55, -0.8]),
        ])
    }
}
pub fn render(
    doc: &Document,
    camera: &Camera,
    width: usize,
    height: usize,
    o: &RenderOptions,
    assets: &SceneAssets,
) -> ColorImage {
    rasterize(doc, camera, [width, height], o, assets, None, true)
}

pub(crate) fn render_with_alpha(
    doc: &Document,
    camera: &Camera,
    width: usize,
    height: usize,
    o: &RenderOptions,
    assets: &SceneAssets,
    alpha: Option<&mut [u8]>,
) -> ColorImage {
    rasterize(doc, camera, [width, height], o, assets, alpha, false)
}

#[derive(Clone, Copy, Default)]
struct ContactLighting {
    radiance: V3,
    ambient_diffuse: V3,
    normal: V3,
}

fn rasterize(
    doc: &Document,
    camera: &Camera,
    [width, height]: [usize; 2],
    o: &RenderOptions,
    assets: &SceneAssets,
    mut alpha: Option<&mut [u8]>,
    navigation: bool,
) -> ColorImage {
    let width = width.max(1);
    let height = height.max(1);
    let paint_layers = o.paint_layers();
    let other = paint_layers.map_or(1., |paint| paint.weights()[7]);
    // Toon shadows take their ambient fill from the environment image.
    let toon_ambient = if assets.environment.is_some() {
        o.ambient * o.transport.toon_shadow_ambient
    } else {
        0.
    };
    let bg = if paint_layers.is_some_and(|paint| paint.pass != 0 && other == 0.) {
        Color32::BLACK
    } else {
        Color32::from_rgb(
            (o.background[0] * 255.) as u8,
            (o.background[1] * 255.) as u8,
            (o.background[2] * 255.) as u8,
        )
    };
    let mut image = ColorImage::filled(
        [width, height],
        if o.transparent && !o.environment_background {
            Color32::TRANSPARENT
        } else {
            bg
        },
    );
    let mut depth = vec![f32::INFINITY; width * height];
    let mut contact_lighting = (navigation
        && o.shader == ShaderPreset::OpenPbr
        && !o.wire
        && o.ambient > 0.
        && assets.environment.is_some())
    .then(|| vec![ContactLighting::default(); width * height]);
    let mut layer_base = doc
        .materials
        .iter()
        .any(crate::plates::is_plate)
        .then(|| vec![[0.; 4]; width * height]);
    let has_sky = o.environment_background && assets.environment.is_some();
    let finish = o.style_finish();
    let mut style_surfaces = (finish.active() && !o.wire)
        .then(|| vec![crate::style_finish::Surface::default(); width * height]);
    let (center, extent) = doc.bounds();
    let scene_lights: Vec<_> = crate::editor_lights::all(doc)
        .into_iter()
        .filter(|(_, l)| l.enabled && l.studio_role.is_none())
        .map(|(_, l)| {
            let position = mul(sub(l.position, center), 2. / extent);
            let normal = l.basis().2;
            let area = l.size[0] * l.size[1] * 4. / (extent * extent);
            (position, normal, l.color, l.intensity * area)
        })
        .collect();
    let basis = CameraBasis::new(camera);
    let rotate = |point| basis.rotate(point);
    let unrotate = |point| basis.unrotate(point);
    let exposure_scale = 2_f32.powf(o.exposure);
    let map_color = |index: usize, linear: V3| -> Color32 {
        let gain = o.vignette_gain(index, [width, height]);
        let offset = o.dither_offset(index);
        let [r, g, b] = o
            .display_rgb(linear, exposure_scale, gain)
            .map(|value| (value.clamp(0., 1.) * 255. + offset) as u8);
        Color32::from_rgb(r, g, b)
    };
    let scale = height as f32 * (o.focal / 50.0) * 1.5;
    let [light, fill_direction, rim_direction] = o.directions();
    if o.environment_background
        && let Some(environment) = &assets.environment
    {
        for y in 0..height {
            for x in 0..width {
                let d = unrotate(unit([
                    (x as f32 + 0.5 - width as f32 * 0.5) / scale,
                    -(y as f32 + 0.5 - height as f32 * 0.5) / scale,
                    -1.,
                ]));
                let light = mul(
                    environment.radiance(o.environment_local(d), 0., o.environment_rotation),
                    other,
                );
                let index = y * width + x;
                let linear = std::array::from_fn(|i| light[i] * o.ambient * o.environment_tint[i]);
                image.pixels[index] = map_color(index, linear);
                if let Some(pixels) = &mut layer_base {
                    pixels[index] = [linear[0], linear[1], linear[2], 0.];
                }
            }
        }
    }
    for t in &doc.triangles {
        if doc.materials[t.material]["beaverAnalyticLight"]
            .as_bool()
            .unwrap_or(false)
            || crate::plates::is_plate(&doc.materials[t.material])
        {
            continue;
        }
        let view = t.positions.map(|p| {
            let mut v = rotate(sub(mul(sub(p, center), 2. / extent), camera.target));
            v[0] += camera.pan[0];
            v[1] += camera.pan[1];
            v[2] = camera.distance - v[2];
            v
        });
        if view.iter().any(|p| p[2] < 0.05) {
            continue;
        }
        let screen = view.map(|p| {
            let divisor = if o.ortho { camera.distance } else { p[2] };
            [
                width as f32 * 0.5 + p[0] * scale / divisor,
                height as f32 * 0.5 - p[1] * scale / divisor,
            ]
        });
        let edge = |a: [f32; 2], b: [f32; 2], p: [f32; 2]| {
            (p[0] - a[0]) * (b[1] - a[1]) - (p[1] - a[1]) * (b[0] - a[0])
        };
        let area = edge(screen[0], screen[1], screen[2]);
        if area.abs() < 0.00001 {
            continue;
        }
        let min_x = screen
            .iter()
            .map(|p| p[0])
            .fold(f32::INFINITY, f32::min)
            .floor()
            .max(0.) as usize;
        let max_x = screen
            .iter()
            .map(|p| p[0])
            .fold(f32::NEG_INFINITY, f32::max)
            .ceil()
            .clamp(0., width as f32) as usize;
        let min_y = screen
            .iter()
            .map(|p| p[1])
            .fold(f32::INFINITY, f32::min)
            .floor()
            .max(0.) as usize;
        let max_y = screen
            .iter()
            .map(|p| p[1])
            .fold(f32::NEG_INFINITY, f32::max)
            .ceil()
            .clamp(0., height as f32) as usize;
        let m = &doc.materials[t.material];
        let paint_settings = (o.shader == ShaderPreset::PaintedCinema)
            .then(|| crate::shader_presets::paint_material(m));
        let base_value = input(m, "base_color", [0.8; 3]);
        let metal_value = input(m, "base_metalness", [0.; 3])[0];
        let rough_value = input(m, "specular_roughness", [0.3; 3])[0];
        let anisotropy_value = input(m, "specular_roughness_anisotropy", [0.; 3])[0];
        let specular_tangent = if anisotropy_value > 0. {
            t.uv_tangent()
        } else {
            [0.; 3]
        };
        let opacity_value = input(m, "geometry_opacity", [1.; 3])[0];
        let normal_value = input(m, "geometry_normal", [1.; 3]);
        let maps = assets.materials.get(t.material);
        let base_map = maps.and_then(|m| m.get("base_color"));
        let metal_map = maps.and_then(|m| m.get("base_metalness"));
        let rough_map = maps.and_then(|m| m.get("specular_roughness"));
        let opacity_map = maps.and_then(|m| m.get("geometry_opacity"));
        let normal_map = maps.and_then(|m| m.get("geometry_normal"));
        let normal_uv = if maps.is_some_and(|m| m.normal_uv_set() == 1) {
            t.uv1.unwrap_or(t.uv)
        } else {
            t.uv
        };
        let dp1 = sub(t.positions[1], t.positions[0]);
        let dp2 = sub(t.positions[2], t.positions[0]);
        let du1 = normal_uv[1][0] - normal_uv[0][0];
        let dv1 = normal_uv[1][1] - normal_uv[0][1];
        let du2 = normal_uv[2][0] - normal_uv[0][0];
        let dv2 = normal_uv[2][1] - normal_uv[0][1];
        let determinant = du1 * dv2 - du2 * dv1;
        let tangent = if determinant.abs() > 1e-8 {
            mul(sub(mul(dp1, dv2), mul(dp2, dv1)), 1. / determinant)
        } else {
            [0.; 3]
        };
        let bitangent = if determinant.abs() > 1e-8 {
            mul(sub(mul(dp2, du1), mul(dp1, du2)), 1. / determinant)
        } else {
            [0.; 3]
        };
        for y in min_y..max_y {
            for x in min_x..max_x {
                let p = [x as f32 + 0.5, y as f32 + 0.5];
                let mut b = [
                    edge(screen[1], screen[2], p) / area,
                    edge(screen[2], screen[0], p) / area,
                    edge(screen[0], screen[1], p) / area,
                ];
                if b.iter().any(|v| *v < 0.) {
                    continue;
                }
                let wire_edge = b.iter().copied().fold(f32::INFINITY, f32::min) < 0.025;
                if !o.ortho {
                    for i in 0..3 {
                        b[i] /= view[i][2];
                    }
                    let sum = b.iter().sum::<f32>();
                    for v in &mut b {
                        *v /= sum;
                    }
                }
                let z = (0..3).map(|i| b[i] * view[i][2]).sum::<f32>();
                let index = y * width + x;
                if z >= depth[index] {
                    continue;
                }
                let uv0 = std::array::from_fn(|j| (0..3).map(|i| t.uv[i][j] * b[i]).sum());
                let uv1 = t.uv1.map_or(uv0, |uv| {
                    std::array::from_fn(|j| (0..3).map(|i| uv[i][j] * b[i]).sum())
                });
                let opacity = opacity_value * opacity_map.map_or(1., |map| map.sample(uv0, uv1)[0]);
                if opacity < 0.5 {
                    continue;
                }
                depth[index] = z;
                let tex = base_map.map_or([1.; 3], |map| map.sample(uv0, uv1));
                let sample = |key: &str| {
                    maps.and_then(|m| m.get(key))
                        .map_or([1.; 3], |map| map.sample(uv0, uv1))
                };
                let base_weight =
                    (input(m, "base_weight", [1.; 3])[0] * sample("base_weight")[0]).clamp(0., 1.);
                let paint = t.paint(b);
                let base = std::array::from_fn::<_, 3, _>(|i| {
                    (base_value[i] * tex[i] * paint[i] * base_weight).clamp(0., 1.)
                });
                let reflectivity = dielectric_f0(
                    input(m, "specular_ior", [1.5; 3])[0] * sample("specular_ior")[0],
                    input(m, "specular_weight", [1.; 3])[0] * sample("specular_weight")[0],
                );
                let tint = input(m, "specular_color", [1.; 3]);
                let specular_map = sample("specular_color");
                let emission = mul(
                    std::array::from_fn(|i| {
                        input(m, "emission_color", [1.; 3])[i] * sample("emission_color")[i]
                    }),
                    (input(m, "emission_luminance", [0.; 3])[0] * sample("emission_luminance")[0])
                        .max(0.),
                );
                let metal = (metal_value * metal_map.map_or(1., |map| map.sample(uv0, uv1)[0]))
                    .clamp(0., 1.);
                let mut rough = (rough_value * rough_map.map_or(1., |map| map.sample(uv0, uv1)[0]))
                    .clamp(0.04, 1.);
                let mut world_normal = unit(std::array::from_fn(|j| {
                    (0..3).map(|i| t.normals[i][j] * b[i]).sum()
                }));
                let mut contact_normal = rotate(world_normal);
                if contact_normal[2] < 0. {
                    world_normal = mul(world_normal, -1.);
                    contact_normal = mul(contact_normal, -1.);
                }
                if let Some(map) = normal_map
                    && determinant.abs() > 1e-8
                {
                    let sampled = map.sample(uv0, uv1);
                    let n =
                        std::array::from_fn::<_, 3, _>(|i| sampled[i] * normal_value[i] * 2. - 1.);
                    rough = filtered_roughness(rough, dot(n, n).sqrt());
                    let t = unit(sub(tangent, mul(world_normal, dot(tangent, world_normal))));
                    let mut bt = cross(world_normal, t);
                    if dot(bt, bitangent) < 0. {
                        bt = mul(bt, -1.);
                    }
                    world_normal = unit(add(
                        add(mul(t, n[0]), mul(bt, n[1])),
                        mul(world_normal, n[2]),
                    ));
                }
                let normal = rotate(world_normal);
                let shader = if o.shader != ShaderPreset::OpenPbr
                    && metal < 1.
                    && input(m, "transmission_weight", [0.; 3])[0]
                        * sample("transmission_weight")[0]
                        > 0.
                {
                    ShaderPreset::OpenPbr
                } else {
                    o.shader
                };
                let key_diffuse = shader.diffuse(dot(normal, light)) * o.key;
                let rim_diffuse = shader.diffuse(dot(normal, rim_direction)) * o.rim;
                let fill_diffuse = shader.diffuse(dot(normal, fill_direction)) * o.fill;
                let anisotropy =
                    (anisotropy_value * sample("specular_roughness_anisotropy")[0]).clamp(0., 1.);
                let tangent_frame = (anisotropy > 0.).then(|| {
                    let tangent = rotate(surface_tangent(world_normal, specular_tangent));
                    (
                        tangent,
                        cross(normal, tangent),
                        anisotropic_alpha(1., anisotropy),
                    )
                });
                let highlight = |half| {
                    let mut cosine = dot(normal, half).max(0.);
                    if let Some((tangent, bitangent, [ax, ay])) = tangent_frame {
                        let x = dot(tangent, half) / ax;
                        let y = dot(bitangent, half) / ay;
                        cosine /= (x * x + y * y + cosine * cosine).sqrt().max(1e-12);
                    }
                    cosine.powf(2. + (1. - rough).powi(3) * 250.)
                };
                let spec = highlight(unit(add(light, [0., 0., 1.]))) * o.key;
                // Indirect light comes only from an environment image.
                let mut indirect_diffuse = [0.; 3];
                let mut indirect_specular = [0.; 3];
                let ramp = shader.ramp();
                let eye = || {
                    if o.ortho {
                        [0., 0., 1.]
                    } else {
                        let point: V3 =
                            std::array::from_fn(|j| (0..3).map(|i| view[i][j] * b[i]).sum::<f32>());
                        unit([-point[0], -point[1], point[2]])
                    }
                };
                if ramp[0] == 0.
                    && let Some(environment) = &assets.environment
                {
                    let world_eye = unrotate(eye());
                    let reflection = sub(
                        mul(world_normal, 2. * dot(world_normal, world_eye)),
                        world_eye,
                    );
                    let diffuse = environment
                        .diffuse(o.environment_local(world_normal), o.environment_rotation);
                    let reflection = environment.radiance(
                        o.environment_local(reflection),
                        rough,
                        o.environment_rotation,
                    );
                    indirect_diffuse =
                        std::array::from_fn(|i| diffuse[i] * o.ambient * o.environment_tint[i]);
                    indirect_specular =
                        std::array::from_fn(|i| reflection[i] * o.ambient * o.environment_tint[i]);
                }
                if !o.environment_reflections {
                    indirect_specular = [0.; 3];
                }
                let mut area_diffuse = [0.; 3];
                let mut area_specular = [0.; 3];
                let point = || {
                    mul(
                        sub(
                            std::array::from_fn(|j| (0..3).map(|i| t.positions[i][j] * b[i]).sum()),
                            center,
                        ),
                        2. / extent,
                    )
                };
                if !scene_lights.is_empty() {
                    let point = point();
                    for &(position, light_normal, color, power) in &scene_lights {
                        let offset = sub(position, point);
                        let distance2 = dot(offset, offset).max(0.01);
                        let direction = unit(offset);
                        let attenuation =
                            power * dot(light_normal, mul(direction, -1.)).max(0.) / distance2;
                        let cosine = shader.diffuse(dot(world_normal, direction));
                        let half = unit(add(rotate(direction), [0., 0., 1.]));
                        let highlight = highlight(half);
                        for c in 0..3 {
                            area_diffuse[c] +=
                                color[c] * attenuation * cosine / std::f32::consts::PI;
                            area_specular[c] += color[c] * attenuation * highlight;
                        }
                    }
                }
                let diffuse: V3 = std::array::from_fn(|i| {
                    key_diffuse * o.studio_colors[0][i]
                        + fill_diffuse * o.studio_colors[1][i]
                        + rim_diffuse * o.studio_colors[2][i]
                });
                let linear = if paint_layers.is_some_and(|paint| {
                    paint.pass == crate::shader_presets::PaintedCinema::BASE_COLOR
                }) {
                    base
                } else if ramp[0] > 0. {
                    let illumination = std::array::from_fn(|i| {
                        diffuse[i] * (2. / std::f32::consts::PI)
                            + toon_ambient * o.environment_tint[i] * ramp[0]
                            + area_diffuse[i]
                    });
                    if let Some([response, specular_mask, rim_mask]) = paint_settings {
                        let paint = o.painted_cinema;
                        let pigment = paint.pigment_color(base, illumination, uv0, response);
                        let mut layers = [[0.; 3]; 8];
                        for (i, strength) in [key_diffuse, fill_diffuse, rim_diffuse]
                            .into_iter()
                            .enumerate()
                        {
                            layers[i] = std::array::from_fn(|c| {
                                pigment[c]
                                    * o.studio_colors[i][c]
                                    * strength
                                    * (2. / std::f32::consts::PI)
                            });
                        }
                        layers[3] = std::array::from_fn(|i| {
                            pigment[i] * toon_ambient * o.environment_tint[i] * ramp[0]
                        });
                        layers[4] = std::array::from_fn(|i| pigment[i] * area_diffuse[i]);
                        layers[6] = emission;
                        let specular_mask = specular_mask
                            * sample(crate::shader_presets::PAINT_SPECULAR_MASK)[0].clamp(0., 1.);
                        let rim_mask = rim_mask
                            * sample(crate::shader_presets::PAINT_RIM_MASK)[0].clamp(0., 1.);
                        let view = eye();
                        for (index, (direction, intensity)) in
                            [light, fill_direction, rim_direction]
                                .into_iter()
                                .zip([o.key, o.fill, o.rim])
                                .enumerate()
                        {
                            if intensity <= 0. || shader.diffuse(dot(normal, direction)) == 0. {
                                continue;
                            }
                            let [specular, rim] = crate::shader_presets::paint_accents(
                                normal, view, direction, rough,
                            );
                            for i in 0..3 {
                                let f0 = reflectivity
                                    * (tint[i] * specular_map[i]).clamp(0., 1.)
                                    * (1. - metal)
                                    + base[i] * metal;
                                let lit = o.studio_colors[index][i] * intensity;
                                layers[5][i] += f0 * specular * specular_mask * lit;
                                if index == 2 {
                                    layers[2][i] += base[i] * rim * rim_mask * lit;
                                }
                            }
                        }
                        paint.mix_layers(layers)
                    } else {
                        add(
                            shader.finish(base, illumination, dot(normal, eye())),
                            emission,
                        )
                    }
                } else {
                    let weights = paint_layers.map_or([1.; 8], |paint| paint.weights());
                    std::array::from_fn(|i| {
                        let f0 =
                            reflectivity * (tint[i] * specular_map[i]).clamp(0., 1.) * (1. - metal)
                                + base[i] * metal;
                        let specular = spec * o.studio_colors[0][i];
                        let reflected = base[i]
                            * (1. - metal)
                            * (diffuse[i] * 0.65 + indirect_diffuse[i] + area_diffuse[i])
                            + (specular * 3. + area_specular[i]) * f0 * (1. - rough * 0.5)
                            + indirect_specular[i] * f0 * (1. - rough * 0.5);
                        reflected * weights[7] + emission[i] * weights[6]
                    })
                };
                if let Some(surfaces) = &mut style_surfaces {
                    surfaces[index] = crate::style_finish::Surface::new(
                        z,
                        t.material as u32 + 1,
                        world_normal,
                        shader == ShaderPreset::OpenPbr || emission.iter().any(|&c| c > 0.),
                    );
                }
                if let Some(alpha) = alpha.as_deref_mut() {
                    alpha[index] = 255;
                }
                if let Some(lighting) = &mut contact_lighting {
                    lighting[index] = ContactLighting {
                        radiance: linear,
                        ambient_diffuse: std::array::from_fn(|i| {
                            base[i] * (1. - metal) * indirect_diffuse[i]
                        }),
                        normal: contact_normal,
                    };
                } else {
                    if let Some(pixels) = &mut layer_base {
                        pixels[index] = [linear[0], linear[1], linear[2], 1.];
                    }
                    image.pixels[index] = if o.wire && wire_edge {
                        Color32::from_rgb(125, 189, 205)
                    } else {
                        map_color(index, linear)
                    };
                }
            }
        }
    }
    if let Some(lighting) = contact_lighting {
        let occlusion = occlusion::ScreenOcclusion {
            depth: &depth,
            size: [width, height],
            scale,
            ortho_distance: o.ortho.then_some(camera.distance),
        };
        let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
        let rows = height.div_ceil(workers).max(32_768_usize.div_ceil(width));
        let chunk_size = rows * width;
        std::thread::scope(|scope| {
            let mut layers = layer_base
                .iter_mut()
                .flat_map(|pixels| pixels.chunks_mut(chunk_size));
            for (part, pixels) in image.pixels.chunks_mut(chunk_size).enumerate() {
                let layers = layers.next().unwrap_or_default();
                let start = part * chunk_size;
                let end = start + pixels.len();
                let surfaces = &lighting[start..end];
                let occlusion = &occlusion;
                let map_color = &map_color;
                let mut resolve = move || {
                    for (offset, (pixel, surface)) in pixels.iter_mut().zip(surfaces).enumerate() {
                        let index = start + offset;
                        if !occlusion.depth[index].is_finite() {
                            continue;
                        }
                        let mut linear = surface.radiance;
                        if surface.ambient_diffuse.iter().any(|&value| value > 0.) {
                            let amount =
                                occlusion.amount(index % width, index / width, surface.normal);
                            linear = sub(linear, mul(surface.ambient_diffuse, amount));
                        }
                        *pixel = map_color(index, linear);
                        if let Some(layer) = layers.get_mut(offset) {
                            *layer = [linear[0], linear[1], linear[2], 1.];
                        }
                    }
                };
                if end == lighting.len() {
                    resolve();
                } else {
                    scope.spawn(resolve);
                }
            }
        });
    }
    if let Some(pixels) = &mut layer_base {
        crate::plates::raster_layers(
            doc,
            assets,
            camera,
            o,
            [width, height],
            &depth,
            |index, [r, g, b, opacity]| {
                let [dr, dg, db, old_coverage] = pixels[index];
                let old_alpha = if has_sky { 1. } else { old_coverage };
                let coverage = opacity + (1. - opacity) * old_coverage;
                let color_alpha = if has_sky { 1. } else { coverage };
                let linear = std::array::from_fn(|i| {
                    ([r, g, b][i] * other * opacity + [dr, dg, db][i] * old_alpha * (1. - opacity))
                        / color_alpha
                });
                pixels[index] = [linear[0], linear[1], linear[2], coverage];
                let color = map_color(index, linear);
                let alpha_byte = (coverage * 255.).round() as u8;
                image.pixels[index] = if o.transparent && !has_sky {
                    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha_byte)
                } else if has_sky {
                    color
                } else {
                    let [r, g, b] = std::array::from_fn(|c| {
                        (f32::from(color.to_array()[c]) * coverage
                            + f32::from(bg.to_array()[c]) * (1. - coverage))
                            .round() as u8
                    });
                    Color32::from_rgb(r, g, b)
                };
                if let Some(alpha) = alpha.as_deref_mut() {
                    alpha[index] = alpha_byte;
                }
                if let Some(surfaces) = &mut style_surfaces {
                    surfaces[index] = crate::style_finish::Surface::default();
                }
            },
        );
    }
    if let Some(surfaces) = style_surfaces {
        let size = image.size;
        return crate::style_finish::apply(
            image,
            finish,
            size,
            crate::denoise::Rect::full(size),
            &surfaces,
            None,
        )
        .expect("uncancelled raster finish");
    }
    image
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn raster_has_visible_geometry() {
        let d = Document::sphere();
        let mut o = RenderOptions {
            shader: Default::default(),
            style_strength: 1.,
            painted_cinema: Default::default(),
            ortho: false,
            wire: false,
            exposure: 0.,
            gamma: 1.,
            saturation: 1.,
            white_balance: [1.; 3],
            highlight_compression: 0.,
            post_process: Default::default(),
            camera_optics: Default::default(),
            render_layer: None,
            camera_response: Default::default(),
            vignette: 0.,
            dither: false,
            key: 1.,
            fill: 0.3,
            ambient: 1.,
            light_angle: 0.8,
            background: [0.; 3],
            transparent: true,
            focal: 50.,
            environment_rotation: 0.,
            environment_axes: crate::viewport::IDENTITY_AXES,
            environment_background: false,
            environment_reflections: true,
            environment_tint: [1.; 3],
            atmosphere: 0.,
            glass_softness: 0.,
            transport: Default::default(),
            studio_directions: None,
            studio_colors: [[1.; 3]; 3],
            rim: 0.,
            lens: None,
            ground: None,
            shadow_softness: 0.,
            reinhard: false,
            display_transform: None,
            display_lut: None,
            lut_strength: 1.,
        };
        let assets = SceneAssets::new(&d);
        let camera = Camera::default();
        let image = render(&d, &camera, 128, 128, &o, &assets);
        let visible = image.pixels.iter().filter(|p| p.a() > 0).count();
        assert!(visible > 1000 && visible < 128 * 128);
        o.ambient = 0.;
        o.studio_directions = Some([[0., 0., 1.]; 3]);
        o.studio_colors = [[1., 0., 0.], [0., 1., 0.], [1.; 3]];
        for role in 0..2 {
            o.key = if role == 0 { 1. } else { 0. };
            o.fill = if role == 1 { 1. } else { 0. };
            let lit = render(&d, &camera, 128, 128, &o, &assets);
            let pixel = lit.pixels[64 * 128 + 64].to_array();
            assert!(pixel[role] > 20, "{pixel:?}");
            assert_eq!(pixel[1 - role], 0);
        }
    }
}

#[cfg(test)]
mod texture_render_tests {
    use super::*;
    use crate::assets::{SceneAssets, checker_input};
    use serde_json::json;
    #[test]
    fn free_flight_offset_matches_equivalent_pan_in_raster() {
        let doc = Document::sphere();
        let assets = SceneAssets::new(&doc);
        let offset = Camera {
            yaw: 0.,
            pitch: 0.,
            target: [0.3, -0.2, 0.],
            ..Default::default()
        };
        let equivalent = Camera {
            target: [0.; 3],
            pan: [-0.3, 0.2],
            ..offset.clone()
        };
        for ortho in [false, true] {
            let mut options = options();
            options.ortho = ortho;
            let actual = render(&doc, &offset, 64, 64, &options, &assets);
            let expected = render(&doc, &equivalent, 64, 64, &options, &assets);
            assert_eq!(actual, expected, "ortho={ortho}");
        }
    }

    pub(super) fn options() -> RenderOptions {
        RenderOptions {
            shader: Default::default(),
            style_strength: 1.,
            painted_cinema: Default::default(),
            ortho: false,
            wire: false,
            exposure: 0.,
            gamma: 1.,
            saturation: 1.,
            white_balance: [1.; 3],
            highlight_compression: 0.,
            post_process: Default::default(),
            camera_optics: Default::default(),
            render_layer: None,
            camera_response: Default::default(),
            vignette: 0.,
            dither: false,
            key: 1.,
            fill: 0.3,
            ambient: 1.,
            light_angle: 0.8,
            background: [0.; 3],
            transparent: true,
            focal: 50.,
            environment_rotation: 0.,
            environment_axes: crate::viewport::IDENTITY_AXES,
            environment_background: false,
            environment_reflections: true,
            environment_tint: [1.; 3],
            atmosphere: 0.,
            glass_softness: 0.,
            transport: Default::default(),
            studio_directions: None,
            studio_colors: [[1.; 3]; 3],
            rim: 0.,
            lens: None,
            ground: None,
            shadow_softness: 0.,
            reinhard: false,
            display_transform: None,
            display_lut: None,
            lut_strength: 1.,
        }
    }
    #[test]
    fn navigation_adds_contact_occlusion_to_ambient_diffuse() {
        let doc = Document::obj(
            "v -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\nf 1 2 3 4\n\
             v 0 -0.6 0.07\nv 0.6 -0.6 0.07\nv 0.6 0.6 0.07\nv 0 0.6 0.07\nf 5 6 7 8",
            "contact".into(),
        )
        .unwrap();
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            ..Default::default()
        };
        let mut assets = SceneAssets::new(&doc);
        assets.environment = Some(std::sync::Arc::new(crate::assets::Environment::uniform(
            [0.22; 3],
        )));
        let mut options = options();
        options.ortho = true;
        options.key = 0.;
        options.fill = 0.;
        let images = |o: &RenderOptions| {
            [
                render_with_alpha(&doc, &camera, 160, 160, o, &assets, None),
                render(&doc, &camera, 160, 160, o, &assets),
            ]
        };
        let [raster, navigation] = images(&options);
        let near_contact = 80 * 160 + 78;
        let exposed = 80 * 160 + 50;
        assert!(navigation.pixels[near_contact].r() + 4 < raster.pixels[near_contact].r());
        assert_eq!(navigation.pixels[exposed], raster.pixels[exposed]);
        assert_eq!(navigation.pixels[0], Color32::TRANSPARENT);

        options.ambient = 0.;
        options.key = 1.;
        let [raster, navigation] = images(&options);
        assert_eq!(raster, navigation);
    }

    #[test]
    fn unlit_scene_without_an_environment_image_is_black() {
        let doc = Document::sphere();
        let camera = Camera::default();
        let mut o = options();
        o.key = 0.;
        o.fill = 0.;
        o.rim = 0.;
        o.ambient = 1.;
        let mut assets = SceneAssets::new(&doc);
        let center = 40 * 80 + 40;
        let images = |assets: &SceneAssets| {
            [
                render_with_alpha(&doc, &camera, 80, 80, &o, assets, None),
                render(&doc, &camera, 80, 80, &o, assets),
                super::navigation::render(&doc, &camera, 80, 80, &o, assets),
            ]
        };
        for image in images(&assets) {
            assert_eq!(image.pixels[center], Color32::BLACK);
        }
        assets.environment = Some(std::sync::Arc::new(crate::assets::Environment::uniform(
            [0.22; 3],
        )));
        for image in images(&assets) {
            assert!(image.pixels[center].r() > 10);
        }
    }

    #[test]
    fn checker_texture_changes_real_raster_output() {
        let mut doc = Document::sphere();
        let camera = Camera::default();
        let options = options();
        let before = render(&doc, &camera, 96, 96, &options, &SceneAssets::new(&doc));
        doc.materials[0]["inputs"]["base_color"] = checker_input().unwrap();
        let assets = SceneAssets::new(&doc);
        assert!(assets.warnings.is_empty());
        let after = render(&doc, &camera, 96, 96, &options, &assets);
        let changed = before
            .pixels
            .iter()
            .zip(&after.pixels)
            .filter(|(a, b)| a != b)
            .count();
        assert!(changed > 1000);
    }
    #[test]
    fn opacity_cutout_does_not_occlude_an_opaque_surface_behind_it() {
        let mut doc =
            Document::obj("v -1 -1 0\nv 1 -1 0\nv 0 1 0\nf 1 2 3", "cutout".into()).unwrap();
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            ..Default::default()
        };
        let options = options();
        doc.materials[0]["inputs"]["geometry_opacity"] = json!({"value":[0.,0.,0.]});
        let empty = render(&doc, &camera, 96, 96, &options, &SceneAssets::new(&doc));
        assert!(empty.pixels.iter().all(|p| p.a() == 0));
        let mut rear = doc.triangles[0].clone();
        rear.positions.iter_mut().for_each(|p| p[2] -= 0.1);
        rear.material = 1;
        doc.materials
            .push(material("rear", [0.1, 0.7, 0.1], 0., 0.5));
        doc.triangles.push(rear);
        let visible = render(&doc, &camera, 96, 96, &options, &SceneAssets::new(&doc));
        assert!(visible.pixels.iter().filter(|p| p.a() > 0).count() > 1000);
    }
    #[test]
    fn normal_texture_changes_lighting() {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let mut doc = Document::sphere();
        let camera = Camera::default();
        let options = options();
        let before = render(&doc, &camera, 96, 96, &options, &SceneAssets::new(&doc));
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([240, 128, 190, 255]),
        ));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        doc.materials[0]["inputs"]["geometry_normal"] = json!({"value":[1.,1.,1.],"texture":{"data":STANDARD.encode(bytes.into_inner()),"filename":"Normal.png","channel":4,"colorSpace":"linear","scale":[1.,1.],"offset":[0.,0.],"texcoord":0}});
        let after = render(&doc, &camera, 96, 96, &options, &SceneAssets::new(&doc));
        assert!(
            before
                .pixels
                .iter()
                .zip(&after.pixels)
                .filter(|(a, b)| a != b)
                .count()
                > 1000
        );
    }
}

#[cfg(test)]
mod environment_render_tests {
    use super::*;
    use crate::assets::{SceneAssets, studio_environment};
    #[test]
    fn hdr_rotation_changes_render_and_transparency_still_hides_background() {
        let mut doc = Document::sphere();
        doc.environment = Some(studio_environment().unwrap());
        let assets = SceneAssets::new(&doc);
        assert!(assets.warnings.is_empty());
        let camera = Camera::default();
        let mut options = RenderOptions {
            shader: Default::default(),
            style_strength: 1.,
            painted_cinema: Default::default(),
            ortho: false,
            wire: false,
            exposure: 0.,
            gamma: 1.,
            saturation: 1.,
            white_balance: [1.; 3],
            highlight_compression: 0.,
            post_process: Default::default(),
            camera_optics: Default::default(),
            render_layer: None,
            camera_response: Default::default(),
            vignette: 0.,
            dither: false,
            key: 0.,
            fill: 0.,
            ambient: 1.,
            light_angle: 0.8,
            background: [0.; 3],
            transparent: false,
            focal: 50.,
            environment_rotation: 0.,
            environment_axes: crate::viewport::IDENTITY_AXES,
            environment_background: true,
            environment_reflections: true,
            environment_tint: [1.; 3],
            atmosphere: 0.,
            glass_softness: 0.,
            transport: Default::default(),
            studio_directions: None,
            studio_colors: [[1.; 3]; 3],
            rim: 0.,
            lens: None,
            ground: None,
            shadow_softness: 0.,
            reinhard: false,
            display_transform: None,
            display_lut: None,
            lut_strength: 1.,
        };
        let before = render(&doc, &camera, 96, 96, &options, &assets);
        options.environment_rotation = std::f32::consts::PI;
        let rotated = render(&doc, &camera, 96, 96, &options, &assets);
        assert!(
            before
                .pixels
                .iter()
                .zip(&rotated.pixels)
                .filter(|(a, b)| a != b)
                .count()
                > 1000
        );
        options.transparent = true;
        let mut coverage = vec![0; 96 * 96];
        let visible = render_with_alpha(
            &doc,
            &camera,
            96,
            96,
            &options,
            &assets,
            Some(&mut coverage),
        );
        assert_eq!(visible, rotated);
        assert_eq!(coverage[0], 0);
        assert_eq!(coverage[48 * 96 + 48], 255);
        options.environment_background = false;
        let alpha = render(&doc, &camera, 96, 96, &options, &assets);
        assert_eq!(alpha.pixels[0].a(), 0);
        assert!(alpha.pixels[48 * 96 + 48].a() > 0);
    }
}

#[cfg(test)]
mod usd_camera_tests {
    use super::*;
    #[test]
    fn camera_uses_stage_units_and_preserves_authored_focal_length() {
        let mut doc = Document::sphere();
        doc.usd = Some(
            serde_json::json!({"metersPerUnit":0.01,"upAxis":"Y","cameras":[{"name":"renderCam_mainCU","projection":"perspective","focalLength":35,"verticalAperture":25,"worldTransform":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,300,1]}]}),
        );
        let (camera, focal, scale) = Camera::preferred_usd(&doc).unwrap();
        assert!((camera.distance - 3.).abs() < 1e-5);
        assert_eq!(focal, 35.);
        assert!((scale - 33.333333 / 25.).abs() < 1e-5);
    }
}
