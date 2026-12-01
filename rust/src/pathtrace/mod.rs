//! CPU base-surface path tracer. Linear radiance is accumulated before display mapping.
//! MIS and path termination conventions: https://pbr-book.org/4ed/Light_Transport_I_Surface_Reflection/A_Better_Path_Tracer
pub(crate) mod adaptive;
pub(crate) mod bsdf;
pub(crate) mod bvh;
pub(crate) mod caustics;
pub(crate) mod cryptomatte;
pub(crate) mod deep;
pub(crate) mod fuzz_lut;
pub(crate) mod info;
mod media;
pub(crate) mod motion;
mod neural;
mod pixel_sampling;
pub(crate) mod pmc;
mod spectral;
use crate::{
    assets::{ImageMap, MaterialMaps, SceneAssets},
    document::*,
    render_job::Sampling,
    viewport::{Camera, RenderOptions, SurfaceOverride},
};
use bsdf::*;
use bvh::*;
use eframe::egui::{Color32, ColorImage};
use std::{
    f32::consts::PI,
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) fn dielectric_priority(material: &serde_json::Value) -> i32 {
    material["beaverDielectricPriority"]
        .as_i64()
        .unwrap_or(0)
        .clamp(-32, 32) as i32
}

pub(crate) fn uses_dielectric_priorities(document: &Document) -> bool {
    document
        .materials
        .iter()
        .any(|material| dielectric_priority(material) != 0)
}

pub(crate) const LIGHT_GROUP_COUNT: u8 = 8;
pub(crate) const ENVIRONMENT_LIGHT: u16 = 1 << LIGHT_GROUP_COUNT;
pub(crate) const ALL_LIGHTS: u16 = (ENVIRONMENT_LIGHT << 1) - 1;

pub(crate) fn light_group(material: &serde_json::Value) -> u8 {
    material["beaverLightGroup"]
        .as_u64()
        .filter(|group| (1..=u64::from(LIGHT_GROUP_COUNT)).contains(group))
        .unwrap_or(1) as u8
}

pub(crate) fn light_mask(material: &serde_json::Value) -> u16 {
    material["beaverLightMask"]
        .as_u64()
        .map_or(ALL_LIGHTS, |mask| mask as u16 & ALL_LIGHTS)
}

fn light_bit(material: &serde_json::Value) -> u16 {
    1 << (light_group(material) - 1)
}

pub(crate) fn uses_light_masks(document: &Document) -> bool {
    document
        .materials
        .iter()
        .any(|material| light_mask(material) != ALL_LIGHTS)
}

struct Material {
    light_bit: u16,
    light_mask: u16,
    base: V3,
    metal: f32,
    rough: f32,
    opacity: f32,
    normal: V3,
    base_weight: f32,
    specular_color: V3,
    specular_weight: f32,
    specular_ior: f32,
    maps: MaterialMaps,
    authored: serde_json::Value,
    depth_scale: f32,
    glass_frosting: f32,
    dielectric_priority: i32,
    analytic: bool,
    plate: bool,
}
struct Surface {
    position: V3,
    normal: V3,
    mesh_normal: V3,
    geometric: V3,
    bsdf: Bsdf,
    layers: Layers,
    front: bool,
    ior: f32,
    absorption: V3,
    scattering: V3,
    scattering_anisotropy: f32,
    subsurface_weight: f32,
    subsurface_anisotropy: f32,
    dispersion: f32,
    subsurface_color: V3,
    subsurface_radius: V3,
    emission: V3,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum DirectGi {
    #[default]
    None,
    AmbientOcclusion,
    Diffuse,
}

pub(crate) struct DirectLighting {
    pub gi: DirectGi,
    pub ao_distance: f32,
    pub ao_texture: Option<ImageMap>,
}

impl Surface {
    fn sample_spectrum(&mut self, sample: spectral::Sample) {
        if let Some(reference) = &mut self.layers.reference {
            for slot in [0, 2, 4, 5, 6, 7, 9, 11] {
                let p = reference.p[slot];
                let rgb = sample.material([p[0], p[1], p[2]]);
                reference.p[slot] = crate::openpbr::four(rgb, p[3]);
            }
            let p = reference.p[13];
            reference.p[13] = crate::openpbr::four(sample.light([p[0], p[1], p[2]]), p[3]);
            reference.p[20] = [sample.nm, sample.nm, sample.nm, 0.];
        }
        self.layers.base.base = sample.material(self.layers.base.base);
        self.layers.base.specular = sample.material(self.layers.base.specular);
        self.layers.base.grazing = sample.material(self.layers.base.grazing);
        self.layers.base.wavelength_nm = Some(sample.nm);
        self.bsdf = self.layers.base;
        self.layers.tint = sample.material(self.layers.tint);
        self.layers.coat_color = sample.material(self.layers.coat_color);
        self.layers.fuzz_color = sample.material(self.layers.fuzz_color);
        self.absorption = sample.material(self.absorption);
        self.scattering = sample.material(self.scattering);
        self.subsurface_color = sample.material(self.subsurface_color);
        self.subsurface_radius = sample.material(self.subsurface_radius);
        self.emission = sample.light(self.emission);
        self.ior = (self.ior + self.dispersion * sample.ior_offset()).max(0.0001);
    }

    fn override_diffuse(&mut self, albedo: f32) {
        self.layers.reference = None;
        self.normal = self.mesh_normal;
        self.bsdf = Bsdf {
            base: [albedo; 3],
            diffuse_roughness: 0.,
            film: [0.; 3],
            metal: 0.,
            rough: 1.,
            anisotropy: 0.,
            specular: [0.; 3],
            grazing: [0.; 3],
            ..self.bsdf
        };
        self.layers.base = self.bsdf;
        self.layers.transmission = 0.;
        self.layers.coat = 0.;
        self.layers.fuzz = 0.;
        self.subsurface_weight = 0.;
    }

    fn soften_glass(&mut self, softness: f32, frosting: f32) {
        if self.layers.transmission > 0. && (softness > 0. || frosting > 0.) {
            self.layers.glass_rough =
                (self.layers.glass_rough.powi(4) + softness.powi(4) + frosting.powi(4))
                    .min(1.)
                    .sqrt()
                    .sqrt();
            if let Some(reference) = &mut self.layers.reference {
                reference.p[1][2] = self.layers.glass_rough;
            }
        }
    }
}

pub(crate) struct SceneGeometry {
    bounds: (V3, f32),
    pub triangles: Vec<Triangle>,
    pub bvh: Bvh,
    pub emitters: crate::emitters::Distribution,
}

impl SceneGeometry {
    pub(crate) fn new(
        doc: &Document,
        assets: &SceneAssets,
        bounds: (V3, f32),
        cancel: &AtomicBool,
    ) -> Option<Self> {
        let (center, extent) = bounds;
        let mut triangles = Vec::with_capacity(doc.triangles.len());
        for triangle in &doc.triangles {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let mut triangle = triangle.clone();
            triangle.positions = triangle.positions.map(|p| mul(sub(p, center), 2. / extent));
            triangles.push(triangle);
        }
        let bvh = Bvh::build(&triangles, cancel)?;
        let emitters =
            crate::emitters::Distribution::new(&triangles, &doc.materials, assets, cancel)?;
        Some(Self {
            bounds,
            triangles,
            bvh,
            emitters,
        })
    }
}

pub struct TraceScene {
    pub(crate) direct_lighting: Option<DirectLighting>,
    pub(crate) pmc: Option<pmc::Settings>,
    pub(crate) frame_seed: u32,
    neural_cache: Option<neural::Cache>,
    studio_light_bits: [u16; 3],
    render_layer: Option<Vec<bool>>,
    scene_scale: f32,
    pub(crate) ray_epsilon: f32,
    pub(crate) alpha_shadows: bool,
    /// Adobe OpenPBR translucent shadows: shadow rays pass straight through
    /// smooth transmissive and subsurface surfaces. Disabled with photon caustics.
    pub(crate) translucent_shadows: bool,
    pub(crate) surface_override: SurfaceOverride,
    scene_center: V3,
    dielectric_priorities: bool,
    caustics: Option<caustics::Caustics>,
    emitters: crate::emitters::Distribution,
    triangles: Vec<Triangle>,
    materials: Vec<Material>,
    bvh: Bvh,
    assets: SceneAssets,
}
fn interpolate<const N: usize>(values: [[f32; N]; 3], b: V3) -> [f32; N] {
    std::array::from_fn(|c| (0..3).map(|i| values[i][c] * b[i]).sum())
}
// Imported meshes may carry outward vertex normals with reversed winding.
fn outward_normal(triangle: &Triangle) -> V3 {
    let geometric = unit(cross(
        sub(triangle.positions[1], triangle.positions[0]),
        sub(triangle.positions[2], triangle.positions[0]),
    ));
    let normals = triangle.normals;
    if dot(geometric, add(add(normals[0], normals[1]), normals[2])) < 0. {
        mul(geometric, -1.)
    } else {
        geometric
    }
}
impl TraceScene {
    pub fn new(doc: &Document, assets: SceneAssets, cancel: &AtomicBool) -> Option<Self> {
        Self::with_bounds(doc, assets, doc.bounds(), cancel)
    }

    pub(crate) fn with_bounds(
        doc: &Document,
        assets: SceneAssets,
        bounds: (V3, f32),
        cancel: &AtomicBool,
    ) -> Option<Self> {
        let geometry = SceneGeometry::new(doc, &assets, bounds, cancel)?;
        Some(Self::from_geometry(doc, assets, geometry))
    }

    pub(crate) fn from_geometry(
        doc: &Document,
        assets: SceneAssets,
        geometry: SceneGeometry,
    ) -> Self {
        let SceneGeometry {
            bounds: (center, extent),
            triangles,
            bvh,
            emitters,
        } = geometry;
        let materials = doc
            .materials
            .iter()
            .enumerate()
            .map(|(i, m)| Material {
                light_bit: light_bit(m),
                light_mask: light_mask(m),
                base: input(m, "base_color", [0.8; 3]),
                metal: input(m, "base_metalness", [0.; 3])[0],
                rough: input(m, "specular_roughness", [0.3; 3])[0],
                opacity: input(m, "geometry_opacity", [1.; 3])[0],
                normal: input(m, "geometry_normal", [1.; 3]),
                base_weight: input(m, "base_weight", [1.; 3])[0],
                specular_color: input(m, "specular_color", [1.; 3]),
                specular_weight: input(m, "specular_weight", [1.; 3])[0],
                specular_ior: input(m, "specular_ior", [1.5; 3])[0],
                authored: m.clone(),
                glass_frosting: doc.glass_frosting(m),
                dielectric_priority: dielectric_priority(m),
                depth_scale: doc
                    .usd
                    .as_ref()
                    .and_then(|u| u["metersPerUnit"].as_f64())
                    .unwrap_or(1.) as f32
                    * 2.
                    / extent,
                analytic: m["beaverAnalyticLight"].as_bool().unwrap_or(false),
                plate: crate::plates::is_plate(m),
                maps: assets.materials.get(i).cloned().unwrap_or_default(),
            })
            .collect();
        let mut studio_light_bits = [1; 3];
        for (material, light) in crate::editor_lights::all(doc) {
            let index = match light.studio_role.as_deref() {
                Some("key") => 0,
                Some("fill") => 1,
                Some("rim") => 2,
                _ => continue,
            };
            studio_light_bits[index] = light_bit(&doc.materials[material]);
        }
        Self {
            studio_light_bits,
            render_layer: None,
            direct_lighting: None,
            pmc: None,
            neural_cache: None,
            scene_scale: 2. / extent,
            ray_epsilon: 0.0001,
            alpha_shadows: false,
            translucent_shadows: false,
            surface_override: SurfaceOverride::Off,
            scene_center: center,
            dielectric_priorities: uses_dielectric_priorities(doc),
            caustics: None,
            frame_seed: 0,
            emitters,
            triangles,
            materials,
            bvh,
            assets,
        }
    }
    pub(crate) fn guide_tile(
        &self,
        camera: &Camera,
        options: &RenderOptions,
        full_size: [usize; 2],
        rect: crate::denoise::Rect,
        cancel: &AtomicBool,
    ) -> Option<Vec<crate::denoise::Guide>> {
        use crate::denoise::Guide;
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let frame = CameraFrame::new(camera, options, full_size);
        let mut guides = vec![Guide::background(); rect.width * rect.height];
        let workers = std::thread::available_parallelism()
            .map_or(1, |n| n.get().saturating_sub(1).clamp(1, 8));
        let chunk = guides.len().div_ceil(workers).max(1);
        let complete = std::thread::scope(|scope| {
            let mut handles = vec![];
            for (part, destination) in guides.chunks_mut(chunk).enumerate() {
                let frame = &frame;
                handles.push(scope.spawn(move || {
                    for (offset, guide) in destination.iter_mut().enumerate() {
                        if offset % 16 == 0 && cancel.load(Ordering::Relaxed) {
                            return false;
                        }
                        let index = part * chunk + offset;
                        let ray = frame.ray(
                            (rect.x + index % rect.width) as f32 + 0.5,
                            (rect.y + index / rect.width) as f32 + 0.5,
                        );
                        if let Some(hit) = self.hit_camera(ray, true) {
                            let surface = self.surface(&hit, ray);
                            *guide = Guide::surface(
                                surface.normal,
                                hit.distance,
                                surface.bsdf.base,
                                self.triangles[hit.triangle].material,
                                self.materials[self.triangles[hit.triangle].material].plate
                                    || surface.emission.iter().any(|v| *v > 0.),
                            );
                            guide.geometric = surface.geometric;
                            guide.roughness = surface.bsdf.rough;
                            if surface.layers.transmission > 0.01 {
                                guide.tag |= crate::denoise::TRANSMISSIVE;
                            }
                        }
                    }
                    true
                }));
            }
            handles.into_iter().all(|h| h.join().unwrap_or(false))
        });
        (complete && !cancel.load(Ordering::Relaxed)).then_some(guides)
    }
    fn uv(&self, hit: &Hit) -> ([f32; 2], [f32; 2]) {
        let t = &self.triangles[hit.triangle];
        let uv = interpolate(t.uv, hit.bary);
        (uv, t.uv1.map_or(uv, |v| interpolate(v, hit.bary)))
    }
    fn hit(&self, ray: Ray) -> Option<Hit> {
        self.hit_camera(ray, false)
    }
    fn hit_camera(&self, ray: Ray, primary: bool) -> Option<Hit> {
        self.hit_filtered(ray, f32::INFINITY, primary, primary, None)
    }
    fn hit_within(&self, ray: Ray, distance: f32, primary: bool) -> Option<Hit> {
        self.hit_filtered(ray, distance, primary, false, None)
    }
    fn hit_filtered(
        &self,
        ray: Ray,
        distance: f32,
        primary: bool,
        plates: bool,
        mut rng: Option<&mut Rng>,
    ) -> Option<Hit> {
        self.bvh.closest(&self.triangles, ray, distance, |hit| {
            let m = &self.materials[self.triangles[hit.triangle].material];
            if (primary && m.analytic) || (m.plate && !plates) {
                return false;
            }
            let (uv, uv1) = self.uv(hit);
            let opacity = m.opacity
                * m.maps
                    .get("geometry_opacity")
                    .map_or(1., |map| map.sample(uv, uv1)[0]);
            match rng.as_deref_mut() {
                // OpenPBR opacity is fractional presence, which the reference BSDF
                // leaves to the renderer: traced paths pass through stochastically.
                Some(rng) => opacity >= 1. || (opacity > 0. && rng.next() < opacity),
                // Guides use any nonzero plate coverage; other queries cut out at half.
                None if m.plate => opacity > 0.,
                None => opacity >= 0.5,
            }
        })
    }
    fn shadow_hit(
        &self,
        ray: Ray,
        primary: bool,
        target: Option<usize>,
        rng: &mut Rng,
    ) -> Option<Hit> {
        self.bvh
            .closest(&self.triangles, ray, f32::INFINITY, |hit| {
                let material = &self.materials[self.triangles[hit.triangle].material];
                // Finite USD lights are visible to their own samples and to
                // scattered rays, but do not cast shadows from other lights.
                if material.plate
                    || (material.analytic && (primary || target != Some(hit.triangle)))
                {
                    return false;
                }
                let (uv, uv1) = self.uv(hit);
                let sample = |key| {
                    material
                        .maps
                        .get(key)
                        .map_or(1., |map| map.sample(uv, uv1)[0])
                };
                let opacity = (material.opacity * sample("geometry_opacity")).clamp(0., 1.);
                // Emitter samples weight their emission by presence instead.
                if target == Some(hit.triangle) {
                    return opacity > 0.;
                }
                if !self.alpha_shadows {
                    return opacity >= 0.5;
                }
                if self.surface_override == SurfaceOverride::Clay && !material.analytic {
                    return opacity >= 1. || (opacity > 0. && rng.next() < opacity);
                }
                let metal = (material.metal * sample("base_metalness")).clamp(0., 1.);
                let transmission = if self.translucent_shadows {
                    // Translucent shadows weight transmission explicitly.
                    0.
                } else {
                    (input(&material.authored, "transmission_weight", [0.; 3])[0]
                        * sample("transmission_weight"))
                    .clamp(0., 1.)
                        * (1. - metal)
                };
                let blocking = opacity * (1. - transmission);
                blocking >= 1. || (blocking > 0. && rng.next() < blocking)
            })
    }
    /// Light transmitted along a shadow ray. With translucent shadows, smooth
    /// transmissive and subsurface OpenPBR surfaces pass the ray straight
    /// through with Adobe's Fresnel/tint weight and straight-through
    /// probability, and interior media attenuate it by their extinction.
    /// Returns the transmittance and whether a translucent surface was crossed;
    /// `None` when the ray is blocked or misses its target emitter.
    /// `full_share` passes the whole translucent share straight through
    /// rather than only its smooth part; see `caustic_free_share`.
    fn shadow_transmittance(
        &self,
        origin: V3,
        direction: V3,
        target: Option<usize>,
        mut media: media::Media,
        full_share: bool,
        rng: &mut Rng,
    ) -> Option<(V3, bool)> {
        let mut ray = Ray { origin, direction };
        let mut transmittance = [1.; 3];
        let mut crossed = false;
        for _ in 0..MAX_SHADOW_CROSSINGS {
            let Some(hit) = self.shadow_hit(ray, false, target, rng) else {
                return target.is_none().then_some((transmittance, crossed));
            };
            if let Some(medium) = media.active() {
                let extinction = add(medium.absorption, medium.scattering);
                transmittance =
                    product(transmittance, extinction.map(|v| (-v * hit.distance).exp()));
            }
            if target == Some(hit.triangle) {
                return Some((transmittance, crossed));
            }
            if !self.translucent_shadows {
                return None;
            }
            let material = self.triangles[hit.triangle].material;
            let s = self.surface(&hit, ray);
            let reference = s.layers.reference?;
            let outward = if s.front { 1. } else { -1. };
            let (weight, probability) =
                reference.translucent_shadow(outward * dot(s.geometric, mul(direction, -1.)));
            if probability <= 0. {
                return None;
            }
            let share = if full_share {
                caustic_free_share(probability, reference.p[1][2])
            } else {
                probability
            };
            transmittance = mul(product(transmittance, weight), share);
            crossed = true;
            if !s.layers.thin {
                let priority = self.materials[material].dielectric_priority;
                media = media.crossing(&s, material, priority)?.0;
            }
            if transmittance.into_iter().fold(0., f32::max) <= 1e-7 {
                return None;
            }
            ray.origin = sub(s.position, mul(s.geometric, self.ray_epsilon));
        }
        None
    }
    /// Straight-through probability of the translucent surface a scattered
    /// path just transmitted through, for the complementary emission weight.
    fn translucent_transmission(&self, s: &Surface, wo: V3) -> f32 {
        if !self.translucent_shadows {
            return 0.;
        }
        s.layers.reference.map_or(0., |reference| {
            let outward = if s.front { 1. } else { -1. };
            reference
                .translucent_shadow(outward * dot(s.geometric, wo))
                .1
        })
    }
    fn surface(&self, hit: &Hit, ray: Ray) -> Surface {
        let t = &self.triangles[hit.triangle];
        let m = &self.materials[t.material];
        let (uv, uv1) = self.uv(hit);
        let sample = |key: &str| m.maps.get(key).map_or([1.; 3], |map| map.sample(uv, uv1));
        let base_weight = (m.base_weight * sample("base_weight")[0]).clamp(0., 1.);
        let base = mul(
            product(product(m.base, sample("base_color")), t.paint(hit.bary)),
            base_weight,
        )
        .map(|v| v.clamp(0., 1.));
        let reflectivity = dielectric_f0(
            m.specular_ior * sample("specular_ior")[0],
            m.specular_weight * sample("specular_weight")[0],
        );
        let tint = product(m.specular_color, sample("specular_color")).map(|v| v.clamp(0., 1.));
        let specular = mul(tint, reflectivity);
        let grazing = if reflectivity > 0. { tint } else { [0.; 3] };
        let metal = (m.metal * sample("base_metalness")[0]).clamp(0., 1.);
        let mut glass_rough = (m.rough * sample("specular_roughness")[0]).clamp(0.001, 1.);
        let mut rough = glass_rough.max(0.05);
        let dp1 = sub(t.positions[1], t.positions[0]);
        let dp2 = sub(t.positions[2], t.positions[0]);
        let mut geometric = unit(cross(dp1, dp2));
        let front = dot(geometric, ray.direction) < 0.;
        if dot(geometric, ray.direction) > 0. {
            geometric = mul(geometric, -1.);
        }
        let mut normal = unit(interpolate(t.normals, hit.bary));
        if dot(normal, geometric) < 0. {
            normal = mul(normal, -1.);
        }
        if dot(normal, geometric) < 0.1 {
            normal = geometric;
        }
        let mesh_normal = normal;
        if let Some(map) = m.maps.get("geometry_normal") {
            let uv = if m.maps.normal_uv_set() == 1 {
                t.uv1.unwrap_or(t.uv)
            } else {
                t.uv
            };
            let du1 = uv[1][0] - uv[0][0];
            let dv1 = uv[1][1] - uv[0][1];
            let du2 = uv[2][0] - uv[0][0];
            let dv2 = uv[2][1] - uv[0][1];
            let det = du1 * dv2 - du2 * dv1;
            if det.abs() > 1e-8 {
                let tangent = mul(sub(mul(dp1, dv2), mul(dp2, dv1)), 1. / det);
                let bitangent = mul(sub(mul(dp2, du1), mul(dp1, du2)), 1. / det);
                let tangent = unit(sub(tangent, mul(normal, dot(tangent, normal))));
                let mut bt = cross(normal, tangent);
                if dot(bt, bitangent) < 0. {
                    bt = mul(bt, -1.);
                }
                let (uv, uv1) = self.uv(hit);
                let value = product(map.sample(uv, uv1), m.normal).map(|v| v * 2. - 1.);
                rough = filtered_roughness(rough, dot(value, value).sqrt());
                glass_rough = filtered_roughness(glass_rough, dot(value, value).sqrt());
                normal = unit(add(
                    add(mul(tangent, value[0]), mul(bt, value[1])),
                    mul(normal, value[2]),
                ));
                if dot(normal, geometric) < 0.1 {
                    normal = geometric;
                }
            }
        }
        if m.maps.get("geometry_normal").is_none()
            && m.authored["inputs"]["geometry_normal"].is_object()
        {
            let authored = unit(m.normal);
            if dot(authored, geometric) > 0.1 {
                normal = authored;
            }
        }
        if dot(normal, mul(ray.direction, -1.)) <= 0. {
            normal = geometric;
        }
        let value = |key: &str, default: V3| product(input(&m.authored, key, default), sample(key));
        let transmission = value("transmission_weight", [0.; 3])[0].clamp(0., 1.) * (1. - metal);
        let depth = value("transmission_depth", [0.; 3])[0].max(0.) * m.depth_scale;
        let color = value("transmission_color", [1.; 3]).map(|v| v.clamp(1e-6, 1.));
        let thin = input(&m.authored, "geometry_thin_walled", [0.; 3])[0] > 0.5;
        let subsurface_weight = value("subsurface_weight", [0.; 3])[0].clamp(0., 1.);
        let mut subsurface_color = [0.; 3];
        let mut subsurface_radius = [0.; 3];
        if subsurface_weight > 0. {
            subsurface_color = mul(
                value("subsurface_color", [0.8; 3]).map(|v| v.clamp(0., 1.)),
                base_weight,
            );
            subsurface_radius = mul(
                value("subsurface_radius_scale", [1., 0.5, 0.25]).map(|v| v.clamp(0., 1.)),
                value("subsurface_radius", [1.; 3])[0].max(0.) * 0.01 * self.scene_scale,
            );
        }
        let anisotropy = value("specular_roughness_anisotropy", [0.; 3])[0].clamp(0., 1.);
        let coat_anisotropy = value("coat_roughness_anisotropy", [0.; 3])[0].clamp(0., 1.);
        let authored_vector = |key: &str, normal_map: bool, fallback: V3| -> Option<V3> {
            let authored = &m.authored["inputs"][key];
            if authored.is_null() {
                return None;
            }
            let Some(map) = m.maps.get(key) else {
                return Some(unit(input(&m.authored, key, fallback)));
            };
            let coordinates = if map.texcoord == 1 {
                t.uv1.unwrap_or(t.uv)
            } else {
                t.uv
            };
            let [a, b, c] = coordinates;
            let [du, dv] = [b[0] - a[0], b[1] - a[1]];
            let [eu, ev] = [c[0] - a[0], c[1] - a[1]];
            let determinant = du * ev - dv * eu;
            if determinant.abs() <= 1e-8 {
                return None;
            }
            let t = mul(sub(mul(dp1, ev), mul(dp2, dv)), 1. / determinant);
            let b = mul(sub(mul(dp2, du), mul(dp1, eu)), 1. / determinant);
            let t = unit(sub(t, mul(mesh_normal, dot(t, mesh_normal))));
            let mut bitangent = cross(mesh_normal, t);
            if dot(bitangent, b) < 0. {
                bitangent = mul(bitangent, -1.);
            }
            let mut v = value(key, [1.; 3]);
            if normal_map {
                v = v.map(|component| 2. * component - 1.);
            }
            Some(unit(add(
                add(mul(t, v[0]), mul(bitangent, v[1])),
                mul(mesh_normal, v[2]),
            )))
        };
        let tangent = if anisotropy > 0. || coat_anisotropy > 0. {
            authored_vector("geometry_tangent", false, [1., 0., 0.])
                .unwrap_or_else(|| t.uv_tangent())
        } else {
            [0.; 3]
        };
        let coat_normal = authored_vector("geometry_coat_normal", true, [0., 0., 1.])
            .filter(|n| dot(*n, geometric) > 0.1 && dot(*n, ray.direction) < 0.);
        let coat_tangent = authored_vector("geometry_coat_tangent", false, [1., 0., 0.]);
        let ior = (m.specular_ior * sample("specular_ior")[0]).max(0.0001);
        let bsdf = Bsdf {
            base,
            diffuse_weight: 1.,
            diffuse_roughness: value("base_diffuse_roughness", [0.; 3])[0].clamp(0., 1.),
            film: [
                value("thin_film_weight", [0.; 3])[0].clamp(0., 1.),
                value("thin_film_thickness", [0.5; 3])[0].max(0.),
                value("thin_film_ior", [1.4; 3])[0].max(1.),
            ],
            film_ior: ior.max(1.),
            wavelength_nm: None,
            metal,
            rough,
            anisotropy,
            tangent,
            specular,
            grazing,
        };
        let outward = if front { 1. } else { -1. };
        let mut reference = crate::openpbr::Inputs::from_material(
            &m.authored,
            sample,
            mul(normal, outward),
            tangent,
            mul(coat_normal.unwrap_or(normal), outward),
            coat_tangent.unwrap_or(tangent),
            100. / self.scene_scale,
        );
        // Vertex paint is an explicit texture-like modulation, applied before base weight.
        let paint = t.paint(hit.bary);
        for (value, paint) in reference.p[0][..3].iter_mut().zip(paint) {
            *value *= paint;
        }
        let derived = reference.properties(mul(ray.direction, -1.));
        Surface {
            position: add(ray.origin, mul(ray.direction, hit.distance)),
            normal,
            mesh_normal,
            geometric,
            bsdf,
            front,
            ior,
            subsurface_anisotropy: value("subsurface_scatter_anisotropy", [0.; 3])[0]
                .clamp(-0.95, 0.95),
            dispersion: value("transmission_dispersion_scale", [0.; 3])[0].clamp(0., 1.)
                * (ior - 1.)
                / value("transmission_dispersion_abbe_number", [20.; 3])[0].max(1.),
            absorption: derived.absorption,
            scattering: derived.scattering,
            scattering_anisotropy: derived.anisotropy,
            // The reference combines SSS and transmission into its interior volume.
            subsurface_weight: 0.,
            subsurface_color,
            subsurface_radius,
            layers: Layers {
                reference: Some(reference),
                base: bsdf,
                transmission,
                glass_rough,
                tint: if thin || depth <= 0. { color } else { [1.; 3] },
                thin,
                coat: value("coat_weight", [0.; 3])[0].clamp(0., 1.),
                coat_rough: value("coat_roughness", [0.; 3])[0].clamp(0.03, 1.),
                coat_ior: value("coat_ior", [1.6; 3])[0].max(0.0001),
                coat_color: value("coat_color", [1.; 3]),
                coat_anisotropy,
                coat_normal,
                coat_tangent,
                coat_darkening: value("coat_darkening", [1.; 3])[0].clamp(0., 1.),
                fuzz: value("fuzz_weight", [0.; 3])[0].clamp(0., 1.),
                fuzz_color: value("fuzz_color", [1.; 3]).map(|v| v.clamp(0., 1.)),
                fuzz_rough: value("fuzz_roughness", [0.5; 3])[0].clamp(0., 1.),
            },
            emission: if m.analytic && !front {
                [0.; 3]
            } else {
                derived.emission
            },
        }
    }

    // A bounded homogeneous random walk with a diffuse boundary. Sampling a
    // single RGB channel gives each wavelength its own free-flight distance.
    fn subsurface_exit(
        &self,
        entry: &Surface,
        entry_triangle: &Triangle,
        radius: f32,
        rng: &mut Rng,
    ) -> Option<(V3, V3, V3)> {
        let local = (entry.position, entry.normal, entry.geometric);
        if radius <= 0.0001
            || entry.layers.thin
            || dot(entry.geometric, outward_normal(entry_triangle)) <= 0.
        {
            return Some(local);
        }
        let mut ray = Ray {
            origin: sub(entry.position, mul(entry.geometric, self.ray_epsilon)),
            direction: cosine(mul(entry.geometric, -1.), rng.next(), rng.next()),
        };
        for step in 0..24 {
            let Some(boundary) = self.hit(ray) else {
                return (step == 0).then_some(local);
            };
            let triangle = &self.triangles[boundary.triangle];
            let outward = outward_normal(triangle);
            if triangle.material != entry_triangle.material || dot(outward, ray.direction) <= 0. {
                return (step == 0).then_some(local);
            }
            let distance = -(1. - rng.next()).max(1e-7).ln() * radius;
            if boundary.distance <= distance {
                let exit = self.surface(&boundary, ray);
                return Some((exit.position, mul(exit.normal, -1.), outward));
            }
            if rng.next() >= 0.94 {
                break;
            }
            ray.origin = add(ray.origin, mul(ray.direction, distance));
            let sample = rng.next();
            let g = entry.subsurface_anisotropy;
            let azimuth = 2. * PI * rng.next();
            if g.abs() < 1e-4 {
                let z = 2. * sample - 1.;
                let radial = (1. - z * z).max(0.).sqrt();
                ray.direction = [radial * azimuth.cos(), radial * azimuth.sin(), z];
            } else {
                ray.direction = bsdf::phase_direction(ray.direction, g, sample, azimuth);
            }
        }
        None
    }

    /// Environment radiance toward `d`. Without an environment image the
    /// scene has no environment light.
    fn environment(&self, d: V3, options: &RenderOptions) -> V3 {
        self.assets.environment.as_ref().map_or([0.; 3], |e| {
            product(
                mul(
                    e.radiance(
                        options.environment_local(d),
                        0.,
                        options.environment_rotation,
                    ),
                    options.ambient,
                ),
                options.environment_tint,
            )
        })
    }
    fn environment_pdf(&self, d: V3, o: &RenderOptions) -> f32 {
        self.assets.environment.as_ref().map_or(0., |env| {
            env.sampling
                .pdf(o.environment_local(d), o.environment_rotation)
        })
    }
    fn visible(&self, p: V3, n: V3, d: V3, rng: &mut Rng) -> bool {
        self.shadow_hit(
            Ray {
                origin: add(
                    p,
                    mul(
                        n,
                        if dot(n, d) > 0. {
                            self.ray_epsilon
                        } else {
                            -self.ray_epsilon
                        },
                    ),
                ),
                direction: d,
            },
            false,
            None,
            rng,
        )
        .is_none()
    }
    fn sample_emitter(
        &self,
        position: V3,
        normal: Option<V3>,
        mask: u16,
        rng: &mut Rng,
    ) -> (V3, V3, f32) {
        let (radiance, direction, pdf, visible) = self.emitter_sample(position, normal, mask, rng);
        if visible {
            (radiance, direction, pdf)
        } else {
            ([0.; 3], [0.; 3], 0.)
        }
    }
    fn emitter_sample(
        &self,
        position: V3,
        normal: Option<V3>,
        mask: u16,
        rng: &mut Rng,
    ) -> (V3, V3, f32, bool) {
        let miss = ([0.; 3], [0.; 3], 0., false);
        let Some(light) = self.emitter_light(position, mask, rng) else {
            return miss;
        };
        let origin = normal.map_or(position, |n| self.offset(position, n, light.direction));
        let visible = self
            .shadow_hit(
                Ray {
                    origin,
                    direction: light.direction,
                },
                false,
                Some(light.triangle),
                rng,
            )
            .is_some_and(|h| h.triangle == light.triangle);
        (light.emission, light.direction, light.pdf, visible)
    }
    fn offset(&self, position: V3, normal: V3, direction: V3) -> V3 {
        add(
            position,
            mul(
                normal,
                if dot(normal, direction) > 0. {
                    self.ray_epsilon
                } else {
                    -self.ray_epsilon
                },
            ),
        )
    }
    /// Chooses a point on an emissive triangle, without testing visibility.
    fn emitter_light(&self, position: V3, mask: u16, rng: &mut Rng) -> Option<EmitterLight> {
        if self.emitters.entries.is_empty() {
            return None;
        }
        let emitter = self.emitters.sample(position, rng.next(), rng.next())?;
        let triangle = &self.triangles[emitter.triangle as usize];
        let material = &self.materials[triangle.material];
        // Treat excluded samples as zero contributions, retaining the shared MIS PDF.
        if mask & material.light_bit == 0 {
            return None;
        }
        let root = rng.next().sqrt();
        let v = rng.next();
        let bary = [1. - root, root * (1. - v), root * v];
        let target = interpolate(triangle.positions, bary);
        let delta = sub(target, position);
        let distance2 = dot(delta, delta);
        let wi = unit(delta);
        let light_normal = unit(cross(
            sub(triangle.positions[1], triangle.positions[0]),
            sub(triangle.positions[2], triangle.positions[0]),
        ));
        let facing = dot(light_normal, mul(wi, -1.));
        if distance2 <= 1e-8 || facing.abs() <= 1e-8 || (material.analytic && facing <= 0.) {
            return None;
        }
        let uv = interpolate(triangle.uv, bary);
        let uv1 = interpolate(triangle.uv1.unwrap_or(triangle.uv), bary);
        // Camera and scattered rays hit a partially present emitter in proportion
        // to its presence; light samples weight its emission the same way.
        let presence = (material.opacity
            * material
                .maps
                .get("geometry_opacity")
                .map_or(1., |map| map.sample(uv, uv1)[0]))
        .clamp(0., 1.);
        if presence <= 0. {
            return None;
        }
        let emission = self
            .surface(
                &Hit {
                    triangle: emitter.triangle as usize,
                    distance: 0.,
                    bary,
                },
                Ray {
                    origin: target,
                    direction: wi,
                },
            )
            .emission;
        Some(EmitterLight {
            emission: mul(emission, presence),
            direction: wi,
            pdf: emitter.area_pdf * distance2 / facing.abs(),
            triangle: emitter.triangle as usize,
        })
    }

    /// Next-event estimation at a scattering point inside a medium. Shadow
    /// rays leave through the translucent boundary, as in Adobe's reference.
    #[allow(clippy::too_many_arguments)]
    fn volume_direct(
        &self,
        position: V3,
        incident: V3,
        g: f32,
        mask: u16,
        media: media::Media,
        frame: &CameraFrame,
        o: &RenderOptions,
        spectral: Option<spectral::Sample>,
        rng: &mut Rng,
    ) -> V3 {
        let light_at = |rgb| spectral.map_or(rgb, |sample: spectral::Sample| sample.light(rgb));
        // Medium events start caustic paths that are omitted without glass
        // caustics, so their shadow rays carry the whole translucent share.
        let full_share = self.translucent_shadows;
        let mut total = [0.; 3];
        for (index, ((direction, intensity), color)) in o
            .directions()
            .into_iter()
            .zip([o.key, o.fill, o.rim])
            .zip(o.studio_colors)
            .enumerate()
        {
            if mask & self.studio_light_bits[index] == 0 || intensity <= 0. {
                continue;
            }
            let radius = if index == 0 { o.shadow_softness } else { 0. };
            let wi = Self::studio_direction(direction, frame, radius, rng);
            if let Some((transmittance, _)) =
                self.shadow_transmittance(position, wi, None, media, full_share, rng)
            {
                let phase = henyey_greenstein(g, dot(incident, wi));
                total = add(
                    total,
                    mul(
                        product(transmittance, light_at(color)),
                        phase * intensity * 2.,
                    ),
                );
            }
        }
        if let Some(light) = self.emitter_light(position, mask, rng)
            && let Some((transmittance, crossed)) = self.shadow_transmittance(
                position,
                light.direction,
                Some(light.triangle),
                media,
                full_share,
                rng,
            )
        {
            let phase = henyey_greenstein(g, dot(incident, light.direction));
            let weight = if crossed { 1. } else { mis(light.pdf, phase) };
            total = add(
                total,
                mul(
                    product(transmittance, light_at(light.emission)),
                    phase * weight / light.pdf,
                ),
            );
        }
        if mask & ENVIRONMENT_LIGHT != 0
            && let Some(env) = &self.assets.environment
        {
            let (direction, pdf) =
                env.sampling
                    .sample(rng.next(), rng.next(), rng.next(), o.environment_rotation);
            let wi = o.environment_world(direction);
            if pdf > 0.
                && let Some((transmittance, crossed)) =
                    self.shadow_transmittance(position, wi, None, media, full_share, rng)
            {
                let phase = henyey_greenstein(g, dot(incident, wi));
                let weight = if crossed { 1. } else { mis(pdf, phase) };
                total = add(
                    total,
                    mul(
                        product(transmittance, light_at(self.environment(wi, o))),
                        phase * weight / pdf,
                    ),
                );
            }
        }
        total
    }

    fn studio_direction(direction: V3, frame: &CameraFrame, radius: f32, rng: &mut Rng) -> V3 {
        let world = frame.unrotate(direction);
        if radius <= 0. {
            return world;
        }
        let tangent = unit(cross(
            if world[1].abs() > 0.9 {
                [1., 0., 0.]
            } else {
                [0., 1., 0.]
            },
            world,
        ));
        let bitangent = cross(world, tangent);
        let angle = 2. * PI * rng.next();
        let radius = radius * rng.next().sqrt();
        unit(add(
            world,
            add(
                mul(tangent, radius * angle.cos()),
                mul(bitangent, radius * angle.sin()),
            ),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn stylized_surface(
        &self,
        s: &Surface,
        hit: &Hit,
        mask: u16,
        eye: V3,
        frame: &CameraFrame,
        o: &RenderOptions,
        rng: &mut Rng,
        spectral: Option<spectral::Sample>,
        weights: [f32; 8],
    ) -> (V3, V3) {
        use crate::shader_presets::{
            PAINT_RIM_MASK, PAINT_SPECULAR_MASK, ShaderPreset, paint_accents, paint_material,
        };
        let paint = (o.shader == ShaderPreset::PaintedCinema).then(|| {
            let material = &self.materials[self.triangles[hit.triangle].material];
            let (uv, uv1) = self.uv(hit);
            let mask = |key| {
                material
                    .maps
                    .get(key)
                    .map_or(1., |map| map.sample(uv, uv1)[0].clamp(0., 1.))
            };
            let [response, specular, rim] = paint_material(&material.authored);
            (
                uv,
                [
                    response,
                    specular * mask(PAINT_SPECULAR_MASK),
                    rim * mask(PAINT_RIM_MASK),
                ],
            )
        });
        let base = s.layers.base;
        let mut accents = [0.; 3];
        let mut adjusted_accents = [0.; 3];
        let mut light = [0.; 3];
        // Toon shadows take their ambient fill from the environment image.
        if mask & ENVIRONMENT_LIGHT != 0 && self.assets.environment.is_some() {
            light = mul(
                o.environment_tint,
                o.ambient * o.shader.ramp()[0] * o.transport.toon_shadow_ambient,
            );
        }
        let other = weights[crate::shader_presets::PaintedCinema::OTHER];
        let mut adjusted_light = mul(light, weights[3] - other);
        for (index, ((direction, intensity), color)) in o
            .directions()
            .into_iter()
            .zip([o.key, o.fill, o.rim])
            .zip(o.studio_colors)
            .enumerate()
        {
            let wi = Self::studio_direction(
                direction,
                frame,
                if index == 0 && intensity > 0. {
                    o.shadow_softness
                } else {
                    0.
                },
                rng,
            );
            let band = o.shader.diffuse(dot(s.normal, wi));
            if mask & self.studio_light_bits[index] != 0
                && band > 0.
                && intensity > 0.
                && dot(s.geometric, wi) > 0.
                && self.visible(s.position, s.geometric, wi, rng)
            {
                let diffuse = mul(color, band * intensity * (2. / PI));
                light = add(light, diffuse);
                adjusted_light = add(adjusted_light, mul(diffuse, weights[index] - other));
                if let Some((_, [_, specular_mask, rim_mask])) = paint {
                    let [specular, rim] = paint_accents(s.normal, eye, wi, base.rough);
                    let highlight = std::array::from_fn(|i| {
                        let f0 = base.specular[i] * (1. - base.metal) + base.base[i] * base.metal;
                        color[i] * intensity * f0 * specular * specular_mask
                    });
                    let edge = if index == 2 {
                        mul(product(color, base.base), intensity * rim * rim_mask)
                    } else {
                        [0.; 3]
                    };
                    accents = add(accents, add(highlight, edge));
                    adjusted_accents = add(
                        adjusted_accents,
                        add(
                            mul(highlight, weights[5] - other),
                            mul(edge, weights[2] - other),
                        ),
                    );
                }
            }
        }
        let (emission, wi, pdf) = self.sample_emitter(s.position, Some(s.geometric), mask, rng);
        if pdf > 0. && dot(s.geometric, wi) > 0. {
            let band = o.shader.diffuse(dot(s.normal, wi));
            let diffuse = mul(emission, band / (PI * pdf));
            light = add(light, diffuse);
            adjusted_light = add(adjusted_light, mul(diffuse, weights[4] - other));
        }
        let light_at = |rgb| spectral.map_or(rgb, |sample| sample.light(rgb));
        let material_at = |rgb| spectral.map_or(rgb, |sample| sample.material(rgb));
        let light = light_at(light);
        if let Some((uv, [response, _, _])) = paint {
            let pigment = o
                .painted_cinema
                .pigment_color(base.base, light, uv, response);
            (
                material_at(add(product(pigment, light), light_at(accents))),
                material_at(add(
                    product(pigment, light_at(adjusted_light)),
                    light_at(adjusted_accents),
                )),
            )
        } else {
            (
                material_at(o.shader.finish(base.base, light, dot(s.normal, eye))),
                [0.; 3],
            )
        }
    }

    // Single scattering along the camera segment. Distances are in the normalized scene.
    fn camera_haze(
        &self,
        ray: Ray,
        distance: f32,
        frame: &CameraFrame,
        o: &RenderOptions,
        rng: &mut Rng,
    ) -> (V3, f32) {
        let volume = o.transport.volume;
        let length = distance.min(volume.distance);
        let steps = ((length / volume.step).ceil() as u32).clamp(1, 64);
        let step = length / steps as f32;
        let mut scattering = [0.; 3];
        for index in 0..steps {
            let t = (index as f32 + rng.next()) * step;
            let point = add(ray.origin, mul(ray.direction, t));
            let mut incoming = [0.; 3];
            for _ in 0..volume.light_samples {
                incoming = add(incoming, self.sample_haze_lights(point, frame, o, rng));
            }
            let weight = o.atmosphere * step * (-o.atmosphere * t).exp()
                / (4. * PI * volume.light_samples as f32);
            scattering = add(scattering, mul(incoming, weight));
        }
        (scattering, (-o.atmosphere * length).exp())
    }

    fn sample_haze_lights(
        &self,
        point: V3,
        frame: &CameraFrame,
        o: &RenderOptions,
        rng: &mut Rng,
    ) -> V3 {
        let (emission, _, pdf) = self.sample_emitter(point, None, ALL_LIGHTS, rng);
        let mut incoming = mul(emission, if pdf > 0. { 1. / pdf } else { 0. });
        let directions = o.directions();
        for (index, ((direction, intensity), color)) in directions
            .into_iter()
            .zip([o.key, o.fill, o.rim])
            .zip(o.studio_colors)
            .enumerate()
        {
            if intensity > 0.
                && self
                    .shadow_hit(
                        Ray {
                            origin: point,
                            direction: Self::studio_direction(
                                direction,
                                frame,
                                if index == 0 { o.shadow_softness } else { 0. },
                                rng,
                            ),
                        },
                        false,
                        None,
                        rng,
                    )
                    .is_none()
            {
                incoming = add(incoming, mul(color, 2. * intensity));
            }
        }
        let uniform_z = 1. - 2. * rng.next();
        let phi = 2. * PI * rng.next();
        let radius = (1. - uniform_z * uniform_z).sqrt();
        let wi = [radius * phi.cos(), radius * phi.sin(), uniform_z];
        if self
            .shadow_hit(
                Ray {
                    origin: point,
                    direction: wi,
                },
                false,
                None,
                rng,
            )
            .is_none()
        {
            incoming = add(incoming, mul(self.environment(wi, o), 4. * PI));
        }
        incoming
    }

    fn ground_shadow(
        &self,
        ray: Ray,
        frame: &CameraFrame,
        options: &RenderOptions,
        rng: &mut Rng,
    ) -> f32 {
        let Some(height) = options.ground else {
            return 0.;
        };
        if ray.direction[1] >= -1e-5 {
            return 0.;
        }
        let distance = (height - ray.origin[1]) / ray.direction[1];
        if distance <= 0. {
            return 0.;
        }
        let origin = add(
            add(ray.origin, mul(ray.direction, distance)),
            [0., 2. * self.ray_epsilon, 0.],
        );
        let mut total = if self.assets.environment.is_some() {
            options.ambient.max(0.) * 0.25
        } else {
            0.
        };
        let mut blocked = 0.;
        for (index, (direction, strength)) in options
            .directions()
            .into_iter()
            .zip([options.key, options.fill, options.rim])
            .enumerate()
        {
            let direction = Self::studio_direction(
                direction,
                frame,
                if index == 0 && strength > 0. {
                    options.shadow_softness
                } else {
                    0.
                },
                rng,
            );
            let weight = strength * direction[1].max(0.);
            total += weight;
            if weight > 0.
                && self
                    .shadow_hit(Ray { origin, direction }, true, None, rng)
                    .is_some()
            {
                blocked += weight;
            }
        }
        let (radiance, direction, pdf, visible) =
            self.emitter_sample(origin, None, ALL_LIGHTS, rng);
        if pdf > 0. {
            let weight = dot(radiance, [0.2126, 0.7152, 0.0722]) * direction[1].max(0.) / pdf;
            total += weight;
            if !visible {
                blocked += weight;
            }
        }
        (blocked / total.max(1e-6)).min(0.8)
    }

    fn ambient_occlusion(
        &self,
        surface: &Surface,
        wo: V3,
        options: &RenderOptions,
        lighting: &DirectLighting,
        rng: &mut Rng,
        spectral: Option<spectral::Sample>,
    ) -> V3 {
        let wi = cosine(surface.normal, rng.next(), rng.next());
        if dot(surface.geometric, wi) <= 0. {
            return [0.; 3];
        }
        let ray = Ray {
            origin: add(surface.position, mul(surface.geometric, self.ray_epsilon)),
            direction: wi,
        };
        if self
            .hit_within(ray, lighting.ao_distance * self.scene_scale, false)
            .is_some()
        {
            return [0.; 3];
        }
        let ambient = lighting.ao_texture.as_ref().map_or_else(
            || self.environment(wi, options),
            |texture| {
                mul(
                    texture.sample_direction(
                        options.environment_local(wi),
                        options.environment_rotation,
                    ),
                    options.ambient,
                )
            },
        );
        let ambient = spectral.map_or(ambient, |sample| sample.light(ambient));
        mul(
            product(surface.layers.diffuse(surface.normal, wo, wi), ambient),
            PI,
        )
    }

    // Direct light removed by occluders, expressed as scene-linear radiance.
    #[allow(clippy::too_many_arguments)]
    fn direct_shadow_loss(
        &self,
        surface: &Surface,
        frame: &CameraFrame,
        options: &RenderOptions,
        wo: V3,
        mask: u16,
        eta: f32,
        rng: &mut Rng,
        spectral: Option<spectral::Sample>,
    ) -> V3 {
        let mut loss = [0.; 3];
        let mut add_loss = |wi: V3, radiance: V3, weight: f32| {
            let light = spectral.map_or(radiance, |sample| sample.light(radiance));
            let f = surface.layers.eval(surface.normal, wo, wi, eta).0;
            loss = add(
                loss,
                mul(product(f, light), dot(surface.normal, wi).abs() * weight),
            );
        };
        for (index, (direction, strength)) in options
            .directions()
            .into_iter()
            .zip([options.key, options.fill, options.rim])
            .enumerate()
        {
            if mask & self.studio_light_bits[index] == 0 || strength <= 0. {
                continue;
            }
            let softness = if index == 0 {
                options.shadow_softness
            } else {
                0.
            };
            let wi = Self::studio_direction(direction, frame, softness, rng);
            if !self.visible(surface.position, surface.geometric, wi, rng) {
                add_loss(wi, options.studio_colors[index], strength * 2.);
            }
        }
        let (emission, wi, pdf, visible) =
            self.emitter_sample(surface.position, Some(surface.geometric), mask, rng);
        if pdf > 0. && !visible {
            add_loss(wi, emission, 1. / pdf);
        }
        loss
    }

    pub(crate) fn set_render_layer(&mut self, doc: &Document, layer: &str) {
        let (names, objects) = info::object_names(doc);
        let visible: Vec<_> = objects
            .into_iter()
            .map(|index| names[index] == layer)
            .collect();
        self.render_layer = visible.iter().any(|included| *included).then_some(visible);
    }

    pub(crate) fn enable_neural_cache(&mut self) {
        self.neural_cache = Some(neural::Cache::new());
    }

    fn trace(
        &self,
        ray: Ray,
        frame: &CameraFrame,
        o: &RenderOptions,
        bounces: u32,
        rng: &mut Rng,
    ) -> FilmPixel {
        self.trace_with_direct(ray, frame, o, bounces, rng).0
    }

    fn trace_with_direct(
        &self,
        mut ray: Ray,
        frame: &CameraFrame,
        o: &RenderOptions,
        bounces: u32,
        rng: &mut Rng,
    ) -> (FilmPixel, V3) {
        let mut training = None;
        let mut primary_radiance = None;
        use crate::shader_presets::PaintedCinema;
        let paint = o.paint_layers().filter(|_| self.direct_lighting.is_none());
        let pass = paint.map_or(0, |paint| paint.pass);
        let reflection = pass == PaintedCinema::REFLECTION;
        let shadow = pass == PaintedCinema::SHADOW;
        let weights = paint
            .filter(|_| !reflection && !shadow)
            .map_or([1.; 8], PaintedCinema::weights);
        let other = weights[PaintedCinema::OTHER];
        let mut adjustment = Transport::default();
        let mut primary_adjustment = None;
        let mut radiance = Transport::default();
        let mut lobe_depth = [0; 3];
        let mut crossed_glass = false;
        let mut photon_chain = false;
        let mut photon_depth = 0;
        let mut photon_fraction = [0.; 3];
        let mut throughput = [1.; 3];
        // Refraction changes radiance by eta^-2, but that reversible change
        // must not prematurely terminate paths inside glass.
        let mut eta_scale = 1.;
        let mut previous: Option<(f32, V3)> = None;
        let mut path_light_mask = None;
        let mut environment_weight = [1.; 3];
        let mut alpha = 1.;
        let mut media = media::Media::new(self.dielectric_priorities);
        let mut inactive_boundaries = 0;
        let mut depth = 0;
        let mut wavelength = None;
        let mut volume_events = 0_u32;
        // Translucent shadows estimate the straight-through share of light
        // reached across smooth translucent surfaces at the last scattering
        // vertex; emission found by continuing the path through those
        // surfaces receives the complement. Camera rays perform no light
        // sampling, so their chains start with no straight-through share.
        let mut chain_probability = 0.;
        let mut chain_crossed = false;
        // Glass caustics off (translucent shadows active): light reached from a
        // diffuse point or medium event only through refractive crossings of
        // translucent surfaces and mirror-smooth bounces is a caustic. It is
        // omitted; the receiver's shadow rays carry the straight-through light.
        let mut caustic_receiver = false;
        let mut caustic_chain = false;
        let spectral = (o.transport.spectrum != crate::viewport::Spectrum::Rgb)
            .then(|| spectral::Sample::new(o.transport.spectrum, rng.next()));
        let caustics = self.caustics.as_ref().filter(|_| spectral.is_none());
        let light_at = |rgb| spectral.map_or(rgb, |sample| sample.light(rgb));
        let film_color = |value| spectral.map_or(value, |sample| sample.film(value));
        while depth <= bounces {
            if depth == 1 && primary_radiance.is_none() {
                primary_radiance = Some(radiance);
                primary_adjustment = Some(adjustment);
            }
            let primary = depth == 0;
            let Some(hit) = self.hit_filtered(ray, f32::INFINITY, primary, primary, Some(rng))
            else {
                if depth == 0 {
                    if self.render_layer.is_some() {
                        return (FilmPixel::default(), [0.; 3]);
                    }
                    let ground_shadow = self.ground_shadow(ray, frame, o, rng);
                    if o.transparent || !o.environment_background {
                        alpha = ground_shadow;
                    }
                    if o.environment_background && !shadow && !reflection {
                        radiance.add(
                            mul(
                                light_at(self.environment(ray.direction, o)),
                                1. - ground_shadow,
                            ),
                            false,
                        );
                    }
                    radiance.total = film_color(mul(radiance.total, other));
                    return (radiance.sample(alpha), radiance.total);
                }
                if path_light_mask.unwrap_or(ALL_LIGHTS) & ENVIRONMENT_LIGHT == 0
                    || self.assets.environment.is_none()
                {
                    break;
                }
                let light = product(
                    light_at(self.environment(ray.direction, o)),
                    environment_weight,
                );
                let weight = previous.map_or(1., |(pdf, _)| {
                    mis(pdf, self.environment_pdf(ray.direction, o))
                });
                let complement = if caustic_chain {
                    0.
                } else if chain_crossed {
                    1. - chain_probability
                } else {
                    1.
                };
                radiance.add(
                    mul(product(throughput, light), weight * complement),
                    crossed_glass,
                );
                break;
            };
            if primary
                && self
                    .render_layer
                    .as_ref()
                    .is_some_and(|visible| !visible[hit.triangle])
            {
                return (FilmPixel::default(), [0.; 3]);
            }
            if let Some(medium) = media.active() {
                let extinction = add(medium.absorption, medium.scattering);
                if medium.scattering.iter().all(|value| *value <= 0.) {
                    throughput = product(throughput, extinction.map(|v| (-v * hit.distance).exp()));
                } else {
                    // Spectral MIS free-flight sampling from Adobe's
                    // openpbr_homogeneous_volume.h: every channel keeps its own
                    // transmittance instead of collapsing the path to one colour.
                    let albedo: V3 = std::array::from_fn(|i| {
                        if extinction[i] > 0. {
                            medium.scattering[i] / extinction[i]
                        } else {
                            0.
                        }
                    });
                    let probability = channel_probabilities(throughput, albedo);
                    let choice = rng.next();
                    let channel = if choice < probability[0] {
                        0
                    } else if choice < probability[0] + probability[1] {
                        1
                    } else {
                        2
                    };
                    let mut distance = hit.distance;
                    if extinction[channel] > 0. {
                        distance =
                            distance.min(-(1. - rng.next()).max(1e-12).ln() / extinction[channel]);
                    }
                    let transmittance = extinction.map(|v| (-v * distance).exp());
                    if distance < hit.distance {
                        let pdf: f32 = (0..3)
                            .map(|i| probability[i] * transmittance[i] * extinction[i])
                            .sum();
                        if pdf <= 0. || !pdf.is_finite() {
                            break;
                        }
                        throughput = mul(
                            product(product(throughput, transmittance), medium.scattering),
                            1. / pdf,
                        );
                        volume_events += 1;
                        if volume_events > MAX_VOLUME_EVENTS
                            || !throughput.iter().all(|v| v.is_finite())
                        {
                            break;
                        }
                        if volume_events > 32 && o.transport.termination > 0. {
                            let survival = (throughput.iter().copied().fold(0., f32::max)
                                * eta_scale)
                                .clamp(0., 1.)
                                .powf(o.transport.termination)
                                .clamp(0.05, 0.95);
                            if rng.next() > survival {
                                break;
                            }
                            throughput = mul(throughput, 1. / survival);
                        }
                        let position = add(ray.origin, mul(ray.direction, distance));
                        let incident = ray.direction;
                        let g = medium.anisotropy;
                        let medium_mask = self.materials[medium.material()].light_mask;
                        let direct = self.volume_direct(
                            position,
                            incident,
                            g,
                            medium_mask,
                            media,
                            frame,
                            o,
                            spectral,
                            rng,
                        );
                        radiance.add(product(throughput, direct), true);
                        ray.origin = position;
                        ray.direction =
                            bsdf::phase_direction(incident, g, rng.next(), 2. * PI * rng.next());
                        let phase_pdf = henyey_greenstein(g, dot(incident, ray.direction));
                        previous = Some((phase_pdf, position));
                        chain_probability = 1.;
                        chain_crossed = false;
                        caustic_receiver = true;
                        caustic_chain = false;
                        environment_weight = [1.; 3];
                        path_light_mask = Some(medium_mask);
                        photon_chain = false;
                        photon_depth = 0;
                        photon_fraction = [0.; 3];
                        continue;
                    }
                    let survive: f32 = (0..3).map(|i| probability[i] * transmittance[i]).sum();
                    if survive <= 0. || !survive.is_finite() {
                        break;
                    }
                    throughput = mul(product(throughput, transmittance), 1. / survive);
                }
            }
            if depth == 0 && o.atmosphere > 0. && !shadow && !reflection {
                let (scattering, transmittance) =
                    self.camera_haze(ray, hit.distance, frame, o, rng);
                radiance.add(light_at(scattering), o.transport.denoise_volume);
                throughput = [transmittance; 3];
            }
            let mut s = self.surface(&hit, ray);
            let material = self.triangles[hit.triangle].material;
            let properties = &self.materials[material];
            if properties.plate {
                if primary && (shadow || reflection) {
                    return (Transport::default().sample(1.), [0.; 3]);
                }
                let plate_color =
                    if paint.is_some_and(|paint| paint.pass == PaintedCinema::BASE_COLOR) {
                        [0.; 3]
                    } else {
                        mul(product(s.layers.base.base, throughput), other)
                    };
                radiance.total = add(film_color(mul(radiance.total, other)), plate_color);
                radiance.transmitted = film_color(mul(radiance.transmitted, other));
                return (radiance.sample(1.), radiance.total);
            }
            if depth == 0 && paint.is_some_and(|paint| paint.pass == PaintedCinema::BASE_COLOR) {
                let base = s.layers.base.base;
                let mut albedo = Transport::default();
                albedo.add(base, false);
                return (albedo.sample(1.), base);
            }
            let mask = properties.light_mask;
            let override_albedo = match self.surface_override {
                SurfaceOverride::Clay if !properties.analytic => Some(0.5),
                SurfaceOverride::Irradiance if depth == 0 => {
                    s.emission = [0.; 3];
                    Some(1.)
                }
                _ => None,
            };
            if let Some(albedo) = override_albedo {
                s.override_diffuse(albedo);
            }
            if let Some(sample) = spectral {
                s.sample_spectrum(sample);
            }
            let photon_enabled = caustics::participates(&properties.authored);
            s.soften_glass(o.glass_softness, properties.glass_frosting);
            let mut crossing = media.crossing(&s, material, properties.dielectric_priority);
            if let Some((next_media, _, true)) = crossing {
                if inactive_boundaries >= 128 {
                    break;
                }
                inactive_boundaries += 1;
                media = next_media;
                ray.origin = sub(s.position, mul(s.geometric, self.ray_epsilon));
                continue;
            }
            if s.layers.reference.is_none()
                && spectral.is_none()
                && s.layers.transmission > 0.
                && s.dispersion != 0.
            {
                let channel = select_wavelength(&mut wavelength, &mut throughput, rng);
                s.ior = (s.ior + s.dispersion * [-0.36, 0., 0.64][channel]).max(0.0001);
                crossing = media.crossing(&s, material, properties.dielectric_priority);
            }
            let eta =
                crossing.map_or_else(|| s.ior / media.active().unwrap().ior, |(_, eta, _)| eta);
            if let Some(reference) = &mut s.layers.reference {
                let exterior = if s.front { s.ior / eta } else { s.ior * eta };
                reference.context(throughput, exterior, spectral.map(|sample| sample.nm));
            }
            let mut wo = mul(ray.direction, -1.);
            if primary && shadow {
                let loss = self.direct_shadow_loss(&s, frame, o, wo, mask, eta, rng, spectral);
                let loss = film_color(loss);
                let mut transport = Transport::default();
                transport.add(loss, false);
                return (transport.sample(1.), loss);
            }
            if primary && reflection {
                s.layers.base.diffuse_weight = 0.;
                s.subsurface_weight = 0.;
            }
            let emission_weight = previous.map_or(1., |(pdf, position)| {
                let delta = sub(s.position, position);
                let area_pdf = self.emitters.area_pdf_from(hit.triangle, position);
                let cosine = dot(s.geometric, mul(ray.direction, -1.)).abs();
                mis(pdf, area_pdf * dot(delta, delta) / cosine.max(1e-12))
            });
            let emission = if primary && reflection
                || path_light_mask.unwrap_or(ALL_LIGHTS) & properties.light_bit == 0
            {
                [0.; 3]
            } else if photon_chain && self.emitters.area_pdfs[hit.triangle] > 0. {
                product(s.emission, photon_fraction.map(|value| 1. - value))
            } else {
                s.emission
            };
            let complement = if caustic_chain {
                0.
            } else if chain_crossed {
                1. - chain_probability
            } else {
                1.
            };
            let emission = mul(product(throughput, emission), emission_weight * complement);
            radiance.add(emission, crossed_glass);
            adjustment.add(
                mul(emission, weights[PaintedCinema::EMISSION] - other),
                crossed_glass,
            );
            if depth == bounces {
                break;
            }
            if !reflection
                && self.direct_lighting.is_none()
                && self.surface_override == SurfaceOverride::Off
                && o.shader.ramp()[0] > 0.
                && s.layers.transmission == 0.
            {
                let (stylized, adjusted) =
                    self.stylized_surface(&s, &hit, mask, wo, frame, o, rng, spectral, weights);
                radiance.add(product(throughput, stylized), crossed_glass);
                adjustment.add(product(throughput, adjusted), crossed_glass);
                break;
            }
            if let Some(caustics) = caustics
                && !(primary && reflection)
                && photon_enabled
                && s.front
                && s.layers.transmission < 1.
                && s.bsdf.metal < 1.
            {
                let estimate = caustics.gather(&s, material, wo);
                radiance.add(product(throughput, estimate), crossed_glass);
            }
            // Sample the local BSDF or the diffuse subsurface component.
            // Conditional MIS then operates at the selected surface point.
            let mix = s.subsurface_weight;
            let amount = mix * (1. - s.bsdf.metal) * (1. - s.layers.transmission);
            if amount > 0. {
                let probability = 0.5 * amount;
                if rng.next() < probability {
                    let channel = if spectral.is_some() {
                        0
                    } else {
                        (rng.next() * 3.) as usize
                    };
                    let Some((position, normal, geometric)) = self.subsurface_exit(
                        &s,
                        &self.triangles[hit.triangle],
                        s.subsurface_radius[channel],
                        rng,
                    ) else {
                        break;
                    };
                    let filter = s.layers.attenuation(s.normal, wo, s.normal)[channel]
                        * s.layers.fuzz_scale(s.normal, wo)
                        * (1. - s.bsdf.specular[channel]);
                    let value = s.subsurface_color[channel] * filter;
                    let (color, channel_weight) = if spectral.is_some() {
                        ([value; 3], 1.)
                    } else {
                        let mut color = [0.; 3];
                        color[channel] = value;
                        (color, 3.)
                    };
                    throughput = mul(throughput, channel_weight * amount / probability);
                    s.position = position;
                    s.normal = normal;
                    s.geometric = geometric;
                    wo = normal;
                    s.layers.base = Bsdf {
                        base: color,
                        diffuse_weight: 1.,
                        diffuse_roughness: 0.,
                        film: [0.; 3],
                        metal: 0.,
                        specular: [0.; 3],
                        grazing: [0.; 3],
                        ..s.bsdf
                    };
                    s.layers.transmission = 0.;
                    s.layers.coat = 0.;
                    s.layers.coat_normal = None;
                    s.layers.fuzz = 0.;
                } else {
                    throughput = mul(throughput, 1. / (1. - probability));
                    s.layers.base.diffuse_weight = 1. - mix;
                }
            }
            let mut continuation = s.layers;
            let restrict_diffuse = self
                .direct_lighting
                .as_ref()
                .is_some_and(|lighting| lighting.gi != DirectGi::Diffuse || depth > 0);
            if restrict_diffuse {
                continuation.base.diffuse_weight = 0.;
            }
            if let Some(lighting) = &self.direct_lighting
                && lighting.gi == DirectGi::AmbientOcclusion
                && mask & ENVIRONMENT_LIGHT != 0
            {
                let ambient = self.ambient_occlusion(&s, wo, o, lighting, rng, spectral);
                radiance.add(product(throughput, ambient), crossed_glass);
            }
            // Shadow rays leave in the medium on their side of the surface. With
            // translucent shadows they pass smooth translucent surfaces; such
            // samples are not reachable by BSDF sampling, so they take no MIS.
            let origin_weight = shadow_origin_weight(&s);
            // Diffuse points start the caustic paths that are omitted without
            // glass caustics, so their shadow rays carry the whole translucent share.
            let full_share = self.translucent_shadows && origin_weight >= 1.;
            // Light refracted through this surface toward the diffuse point
            // that reached it is carried by that point's shadow rays.
            let hide_refraction = self.translucent_shadows
                && caustic_receiver
                && self.translucent_transmission(&s, wo) > 0.;
            let without_refraction = |layers: &bsdf::Layers, wi: V3, f: V3| {
                if hide_refraction && dot(s.normal, wi) < 0. {
                    layers.environment_diffuse(s.normal, wo, wi)
                } else {
                    f
                }
            };
            let transmitted_media = if s.layers.thin {
                media
            } else {
                crossing.map_or(media, |(next, _, _)| next)
            };
            let shade = |wi: V3, target: Option<usize>, rng: &mut Rng| {
                let start = if dot(s.geometric, wi) > 0. {
                    media
                } else {
                    transmitted_media
                };
                self.shadow_transmittance(
                    self.offset(s.position, s.geometric, wi),
                    wi,
                    target,
                    start,
                    full_share,
                    rng,
                )
                .map(|(transmittance, crossed)| {
                    if crossed {
                        (mul(transmittance, origin_weight), true)
                    } else {
                        (transmittance, false)
                    }
                })
            };
            // Delta directional lights need no MIS against the continuous BSDF.
            let directions = o.directions();
            for (index, ((direction, intensity), color)) in directions
                .into_iter()
                .zip([o.key, o.fill, o.rim])
                .zip(o.studio_colors)
                .enumerate()
            {
                let wi = Self::studio_direction(
                    direction,
                    frame,
                    if index == 0 && intensity > 0. {
                        o.shadow_softness
                    } else {
                        0.
                    },
                    rng,
                );
                if mask & self.studio_light_bits[index] != 0
                    && intensity > 0.
                    && (!(primary && reflection) || dot(s.normal, wi) > 0.)
                    && let Some((transmittance, _)) = shade(wi, None, rng)
                {
                    let f =
                        without_refraction(&s.layers, wi, s.layers.eval(s.normal, wo, wi, eta).0);
                    radiance.add(
                        mul(
                            product(
                                product(product(throughput, f), light_at(color)),
                                transmittance,
                            ),
                            dot(s.normal, wi).abs() * intensity * 2.,
                        ),
                        crossed_glass || dot(s.normal, wi) < 0.,
                    );
                }
            }
            if let Some(light) = self.emitter_light(s.position, mask, rng)
                && (!(primary && reflection) || dot(s.normal, light.direction) > 0.)
                && let Some((transmittance, crossed)) =
                    shade(light.direction, Some(light.triangle), rng)
            {
                let (wi, pdf) = (light.direction, light.pdf);
                let (f, bsdf_pdf) = continuation.eval(s.normal, wo, wi, eta);
                let f = without_refraction(&continuation, wi, f);
                let mut weighted = mul(f, if crossed { 1. } else { mis(pdf, bsdf_pdf) });
                if restrict_diffuse {
                    let (full, _) = s.layers.eval(s.normal, wo, wi, eta);
                    weighted = add(weighted, sub(full, f));
                }
                let direct = mul(
                    product(product(weighted, light_at(light.emission)), transmittance),
                    dot(s.normal, wi).abs() / pdf,
                );
                radiance.add(
                    product(throughput, direct),
                    crossed_glass || dot(s.normal, wi) < 0.,
                );
            }
            let (wi, pdf) = if let Some(env) = &self.assets.environment {
                let (direction, pdf) =
                    env.sampling
                        .sample(rng.next(), rng.next(), rng.next(), o.environment_rotation);
                (o.environment_world(direction), pdf)
            } else {
                // No environment light to sample.
                ([0.; 3], 0.)
            };
            if mask & ENVIRONMENT_LIGHT != 0
                && (!(primary && reflection) || dot(s.normal, wi) > 0.)
                && pdf > 0.
                && let Some((transmittance, crossed)) = shade(wi, None, rng)
            {
                let (f, bsdf_pdf) = continuation.eval(s.normal, wo, wi, eta);
                let reflection_hidden = !o.environment_reflections && dot(s.normal, wi) > 0.;
                let f = if reflection_hidden {
                    continuation.environment_diffuse(s.normal, wo, wi)
                } else {
                    without_refraction(&continuation, wi, f)
                };
                let mut weighted = mul(f, if crossed { 1. } else { mis(pdf, bsdf_pdf) });
                if restrict_diffuse
                    && self
                        .direct_lighting
                        .as_ref()
                        .is_some_and(|lighting| lighting.gi == DirectGi::Diffuse)
                {
                    let full = if reflection_hidden {
                        s.layers.environment_diffuse(s.normal, wo, wi)
                    } else {
                        s.layers.eval(s.normal, wo, wi, eta).0
                    };
                    weighted = add(weighted, sub(full, f));
                }
                let direct = mul(
                    product(
                        product(weighted, light_at(self.environment(wi, o))),
                        transmittance,
                    ),
                    dot(s.normal, wi).abs() / pdf,
                );
                radiance.add(
                    product(throughput, direct),
                    crossed_glass || dot(s.normal, wi) < 0.,
                );
            }
            if let Some(cache) = &self.neural_cache
                && depth == 2
                && !crossed_glass
                && spectral.is_none()
                && wavelength.is_none()
                && s.layers.transmission == 0.
                && s.subsurface_weight == 0.
                && s.layers.coat == 0.
                && s.bsdf.rough >= 0.35
                && s.bsdf.metal < 0.5
                && s.front
                && throughput.iter().all(|v| *v >= 1e-5)
            {
                let remaining = std::array::from_fn(|i| {
                    o.transport.depth[i]
                        .saturating_sub(lobe_depth[i])
                        .min(bounces - depth)
                });
                let query = neural::Query::new(
                    s.position,
                    s.normal,
                    wo,
                    s.bsdf.base,
                    s.bsdf.rough,
                    material,
                    remaining,
                );
                // Keep tracing a subset so predictions only learn from traced paths.
                if rng.next() >= 0.125
                    && let Some([r, g, b, tr, tg, tb]) = cache.predict(&query)
                {
                    radiance.add(product(throughput, [r, g, b]), false);
                    radiance.add(product(throughput, [tr, tg, tb]), true);
                    break;
                }
                training = Some((cache, query, radiance, throughput));
            }
            let Some(next) = continuation.sample(s.normal, wo, eta, rng) else {
                break;
            };
            if primary && reflection && next.transmitted {
                break;
            }
            let lobe = if next.transmitted {
                2
            } else {
                usize::from(next.glossy)
            };
            if lobe_depth[lobe] >= o.transport.depth[lobe] {
                break;
            }
            lobe_depth[lobe] += 1;
            let wi = next.direction;
            if (dot(wi, s.geometric) < 0.) != next.transmitted {
                break;
            }
            if let Some(map) = caustics {
                if !continuation.caustic_specular(&next) {
                    photon_chain = false;
                    photon_depth = u32::from(photon_enabled && s.front && !next.transmitted);
                    photon_fraction = if photon_depth == 0 {
                        [0.; 3]
                    } else {
                        let diffuse = s.layers.diffuse(s.normal, wo, wi);
                        std::array::from_fn(|i| {
                            (diffuse[i] * dot(s.normal, wi).max(0.)
                                / (next.pdf * next.weight[i]).max(1e-20))
                            .clamp(0., 1.)
                        })
                    };
                } else if photon_depth > 0
                    && photon_depth < map.settings.depth
                    && photon_enabled
                    && (s.layers.thin || (s.dispersion == 0. && s.scattering == [0.; 3]))
                {
                    photon_depth += 1;
                    photon_chain |= next.transmitted;
                } else {
                    photon_depth = 0;
                    photon_chain = false;
                }
            }
            if self.translucent_shadows {
                let through = if next.transmitted {
                    self.translucent_transmission(&s, wo)
                } else {
                    0.
                };
                if through > 0. {
                    chain_probability *= through;
                    chain_crossed = true;
                } else {
                    chain_probability = origin_weight;
                    chain_crossed = false;
                }
                // Diffuse transmission through thin translucent shells is not a
                // caustic; it ends the chain like any other rough bounce.
                let refracted = next.transmitted && next.glossy && through > 0.;
                if refracted || continuation.caustic_specular(&next) {
                    caustic_chain = caustic_receiver;
                } else {
                    caustic_receiver = origin_weight >= 1.;
                    caustic_chain = false;
                }
            }
            crossed_glass |= next.transmitted;
            if next.transmitted && !s.layers.thin {
                eta_scale *= eta * eta;
                let Some((next_media, _, _)) = crossing else {
                    break;
                };
                media = next_media;
            } else if !s.front && !s.layers.thin {
                media.refresh(&s, material);
            }
            environment_weight = if o.environment_reflections || next.transmitted {
                [1.; 3]
            } else if next.delta {
                [0.; 3]
            } else {
                let diffuse = continuation.environment_diffuse(s.normal, wo, wi);
                let scale = dot(s.normal, wi).max(0.) / next.pdf.max(1e-20);
                std::array::from_fn(|i| {
                    (diffuse[i] * scale / next.weight[i].max(1e-20)).clamp(0., 1.)
                })
            };
            throughput = product(throughput, next.weight);
            if !throughput.iter().all(|v| v.is_finite()) {
                break;
            }
            if depth >= 3 && o.transport.termination > 0. {
                let survival = throughput.iter().copied().fold(0., f32::max);
                let survival = (survival * eta_scale)
                    .clamp(0., 1.)
                    .powf(o.transport.termination)
                    .clamp(0.05, 0.95);
                if rng.next() > survival {
                    break;
                }
                throughput = mul(throughput, 1. / survival);
            }
            // Carry the diffuse receiver's mask through delta transmission to
            // match the photon estimator for the reverse path.
            if !next.delta || path_light_mask.is_none() {
                path_light_mask = Some(mask);
            }
            previous = if next.delta {
                None
            } else {
                Some((next.pdf, s.position))
            };
            ray = Ray {
                origin: add(
                    s.position,
                    mul(
                        s.geometric,
                        if dot(s.geometric, wi) > 0. {
                            self.ray_epsilon
                        } else {
                            -self.ray_epsilon
                        },
                    ),
                ),
                direction: wi,
            };
            depth += 1;
        }
        if let Some((cache, query, prefix, throughput)) = training {
            // Remove the prefix and its throughput so the estimate can be
            // reused by paths that arrive at this surface with different weights.
            let total = sub(radiance.total, prefix.total);
            let transmitted = sub(radiance.transmitted, prefix.transmitted);
            let reflected = sub(total, transmitted);
            let target = std::array::from_fn(|i| {
                if i < 3 {
                    reflected[i] / throughput[i]
                } else {
                    transmitted[i - 3] / throughput[i - 3]
                }
            });
            cache.train(&query, target);
        }
        let direct = primary_radiance.unwrap_or(radiance);
        let indirect = sub(radiance.total, direct.total);
        let gi_gain = clamp_gain(indirect, o.transport.gi_clamp);
        if gi_gain < 1. {
            radiance.total = add(direct.total, mul(indirect, gi_gain));
            radiance.transmitted = add(
                direct.transmitted,
                mul(sub(radiance.transmitted, direct.transmitted), gi_gain),
            );
        }
        let gain = clamp_gain(radiance.total, o.transport.firefly_clamp);
        let adjusted_direct = primary_adjustment.unwrap_or(adjustment);
        let mix = |value, delta, direct_delta| {
            let adjusted = add(direct_delta, mul(sub(delta, direct_delta), gi_gain));
            film_color(mul(
                add(mul(value, other), adjusted).map(|v| v.max(0.)),
                gain,
            ))
        };
        if paint.is_some() {
            radiance.total = mix(radiance.total, adjustment.total, adjusted_direct.total);
            radiance.transmitted = mix(
                radiance.transmitted,
                adjustment.transmitted,
                adjusted_direct.transmitted,
            );
            let direct = mix(direct.total, adjusted_direct.total, adjusted_direct.total);
            (radiance.sample(alpha), direct)
        } else {
            radiance.total = film_color(mul(radiance.total, gain));
            radiance.transmitted = film_color(mul(radiance.transmitted, gain));
            (radiance.sample(alpha), film_color(mul(direct.total, gain)))
        }
    }
}
struct CameraFrame {
    camera: Camera,
    options: RenderOptions,
    size: [usize; 2],
    basis: crate::viewport::CameraBasis,
}
impl CameraFrame {
    fn new(camera: &Camera, options: &RenderOptions, size: [usize; 2]) -> Self {
        Self {
            basis: crate::viewport::CameraBasis::new(camera),
            camera: camera.clone(),
            options: options.clone(),
            size,
        }
    }
    fn unrotate(&self, v: V3) -> V3 {
        self.basis.unrotate(v)
    }
    fn filter_offset(&self, sample: f32) -> f32 {
        let width = self.options.transport.filter_width;
        if width == 1. {
            sample
        } else {
            0.5 + (sample - 0.5) * width
        }
    }

    fn progressive_position(
        &self,
        pixel: usize,
        sample: u32,
        frame_seed: u32,
        rng: &mut Rng,
    ) -> [f32; 2] {
        // Preserve the transport stream's dimensions after replacing its two
        // independent camera offsets with a stratified pair.
        rng.next();
        rng.next();
        let [x, y] = pixel_sampling::pixel_jitter(pixel, sample, frame_seed);
        [
            (pixel % self.size[0]) as f32 + self.filter_offset(x),
            (pixel / self.size[0]) as f32 + self.filter_offset(y),
        ]
    }

    fn sample_ray(&self, x: f32, y: f32, rng: &mut Rng) -> Ray {
        use crate::viewport::{CameraBasis, TraceProjection};
        let optics = &self.options.camera_optics;
        let moved = optics.shutter.as_ref().map(|(start, [open, close])| {
            let t = if open == close {
                *open
            } else {
                open + (close - open) * rng.next()
            };
            let blend = |a, b| a + (b - a) * t;
            let angle = |a: f32, b: f32| a + ((b - a + PI).rem_euclid(2. * PI) - PI) * t;
            Camera {
                yaw: angle(start.yaw, self.camera.yaw),
                pitch: blend(start.pitch, self.camera.pitch),
                roll: angle(start.roll, self.camera.roll),
                distance: blend(start.distance, self.camera.distance),
                pan: std::array::from_fn(|i| blend(start.pan[i], self.camera.pan[i])),
                target: std::array::from_fn(|i| blend(start.target[i], self.camera.target[i])),
            }
        });
        let camera = moved.as_ref().unwrap_or(&self.camera);
        let moving_basis = moved.as_ref().map(CameraBasis::new);
        let basis = moving_basis.as_ref().unwrap_or(&self.basis);
        let mut ray = self.ray_for(camera, basis, x, y);
        if optics.projection != TraceProjection::Panorama
            && let Some([aperture, focus]) = self.options.lens
        {
            let (angle, radius) = if optics.aperture_blades >= 3 {
                // Uniformly sample one of the triangular sectors of the aperture.
                let sector = rng.next() * optics.aperture_blades as f32;
                let step = 2. * PI / optics.aperture_blades as f32;
                let a = sector.floor() * step;
                let b = a + step;
                let t = sector.fract();
                let x = (1. - t) * a.cos() + t * b.cos();
                let y = (1. - t) * a.sin() + t * b.sin();
                (y.atan2(x), aperture * rng.next().sqrt() * x.hypot(y))
            } else {
                (2. * PI * rng.next(), aperture * rng.next().sqrt())
            };
            let aspect = optics.aperture_aspect.unwrap_or(1.).sqrt();
            let focus_point = add(
                ray.origin,
                mul(
                    ray.direction,
                    focus / dot(ray.direction, basis.unrotate([0., 0., -1.])).max(1e-6),
                ),
            );
            ray.origin = add(
                ray.origin,
                basis.unrotate([
                    radius * angle.cos() * aspect,
                    radius * angle.sin() / aspect,
                    0.,
                ]),
            );
            ray.direction = unit(sub(focus_point, ray.origin));
        }
        ray
    }

    fn ray(&self, x: f32, y: f32) -> Ray {
        self.ray_for(&self.camera, &self.basis, x, y)
    }

    fn ray_for(
        &self,
        camera: &Camera,
        basis: &crate::viewport::CameraBasis,
        x: f32,
        y: f32,
    ) -> Ray {
        use crate::viewport::TraceProjection;
        let optics = &self.options.camera_optics;
        let [width, height] = self.size.map(|value| value as f32);
        let scale = height * (self.options.focal / 50.) * 1.5;
        let sx = (x - width * 0.5) / scale;
        let sy = -(y - height * 0.5) / scale;
        let center = [-camera.pan[0], -camera.pan[1], camera.distance];
        let (origin, direction) = match optics.projection {
            TraceProjection::Panorama => {
                let longitude = (x / width - 0.5) * 2. * PI;
                let latitude = (0.5 - y / height) * PI;
                let (sin_lat, cos_lat) = latitude.sin_cos();
                let (sin_lon, cos_lon) = longitude.sin_cos();
                (center, [sin_lon * cos_lat, sin_lat, -cos_lon * cos_lat])
            }
            TraceProjection::Stereo if self.size[0] > 1 => {
                let split = (self.size[0] / 2) as f32;
                let (x, eye_width, sign) = if x < split {
                    (x, split, -1.)
                } else {
                    (x - split, width - split, 1.)
                };
                let eye = sign * optics.eye_separation * 0.5;
                let horizontal =
                    (x - eye_width * 0.5) / (scale * 0.5) - eye / optics.convergence.max(1e-6);
                (add(center, [eye, 0., 0.]), unit([horizontal, sy, -1.]))
            }
            _ if self.options.ortho => (
                add(center, [sx * camera.distance, sy * camera.distance, 0.]),
                [0., 0., -1.],
            ),
            _ => (center, unit([sx, sy, -1.])),
        };
        Ray {
            origin: add(camera.target, basis.unrotate(origin)),
            direction: basis.unrotate(direction),
        }
    }
}

/// Translucent surfaces a shadow ray may pass before it is treated as blocked.
const MAX_SHADOW_CROSSINGS: usize = 16;
/// Scattering events in participating media per path. Media events do not use
/// the surface bounce budget: dense subsurface walks need many short steps.
const MAX_VOLUME_EVENTS: u32 = 256;

struct EmitterLight {
    emission: V3,
    direction: V3,
    pdf: f32,
    triangle: usize,
}

/// Henyey-Greenstein phase function value for the cosine between the incident
/// propagation direction and the scattered direction, as sampled by
/// `bsdf::phase_direction`.
/// Adobe's straight-through probability is the translucent share scaled by
/// (1 - specular roughness); the rough remainder is left to scattered paths.
/// Without glass caustics, scattered paths from diffuse points no longer carry
/// light through these surfaces, so shadow rays take the whole translucent share.
fn caustic_free_share(probability: f32, roughness: f32) -> f32 {
    (probability / (1. - roughness.clamp(0., 1.)).max(1e-6)).min(1.)
}
fn henyey_greenstein(g: f32, cosine: f32) -> f32 {
    let g = g.clamp(-0.999, 0.999);
    let denominator = (1. + g * g - 2. * g * cosine).max(1e-12);
    (1. - g * g) / (4. * PI * denominator * denominator.sqrt())
}

/// Share of straight-through shadow transport assigned to a shading point.
/// Diffuse, fuzzy and rough points use translucent shadows fully; smooth
/// specular points find lights through glass by BSDF sampling instead.
fn shadow_origin_weight(s: &Surface) -> f32 {
    s.layers.reference.map_or(1., |a| {
        let metal = a.p[1][0].clamp(0., 1.);
        let transmission = a.p[3][1].clamp(0., 1.);
        let diffuse = (1. - metal) * (1. - transmission) * a.p[0][3].clamp(0., 1.);
        if diffuse > 0.01 || a.p[11][3] > 0.01 {
            1.
        } else {
            (4. * a.p[1][2]).clamp(0., 1.)
        }
    })
}

/// Probabilities for choosing the colour channel that drives free-flight
/// sampling, following Adobe's `openpbr_calculate_color_channel_probability`.
fn channel_probabilities(throughput: V3, albedo: V3) -> V3 {
    let contribution = product(throughput.map(f32::abs), albedo);
    let total: f32 = contribution.iter().sum();
    if total >= f32::MIN_POSITIVE && total.is_finite() {
        mul(contribution, 1. / total)
    } else {
        [1. / 3.; 3]
    }
}

fn select_wavelength(wavelength: &mut Option<usize>, throughput: &mut V3, rng: &mut Rng) -> usize {
    *wavelength.get_or_insert_with(|| {
        let channel = (rng.next() * 3.) as usize;
        for (i, value) in throughput.iter_mut().enumerate() {
            *value *= if i == channel { 3. } else { 0. };
        }
        channel
    })
}

fn clamp_gain(value: V3, limit: f32) -> f32 {
    let peak = value.into_iter().fold(0., f32::max);
    if limit > 0. && peak > limit {
        limit / peak
    } else {
        1.
    }
}

#[derive(Default, Clone, Copy)]
struct Transport {
    total: V3,
    transmitted: V3,
}
impl Transport {
    fn add(&mut self, contribution: V3, transmitted: bool) {
        self.total = add(self.total, contribution);
        if transmitted {
            self.transmitted = add(self.transmitted, contribution);
        }
    }
    fn sample(self, alpha: f32) -> FilmPixel {
        let [r, g, b] = self.total;
        let [tr, tg, tb] = self.transmitted;
        let luma = dot(self.transmitted, [0.2126, 0.7152, 0.0722]);
        FilmPixel {
            beauty: [r, g, b, alpha],
            transmission: [tr, tg, tb, luma * luma],
            ..FilmPixel::default()
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct FilmPixel {
    pub beauty: [f32; 4],
    // RGB from transmission and optionally atmospheric scattering, with the second luminance moment.
    pub transmission: [f32; 4],
    // Second moments of luminance, red minus green, and blue minus green
    // for beauty with transmission removed. The last lane pads the GPU stride.
    pub base_moments: [f32; 4],
}

pub struct Film {
    pub size: [usize; 2],
    pub samples: u32,
    pixels: Vec<FilmPixel>,
    adaptive: Vec<adaptive::Pixel>,
    frame_region: Option<([usize; 2], crate::denoise::Rect)>,
    trace_region: Option<crate::denoise::Rect>,
    sampling: Sampling,
}
impl Film {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            size: [width, height],
            samples: 0,
            pixels: vec![FilmPixel::default(); width * height],
            adaptive: Vec::new(),
            frame_region: None,
            trace_region: None,
            sampling: Sampling::default(),
        }
    }
    pub(crate) fn set_trace_region(&mut self, rect: crate::denoise::Rect) {
        self.trace_region = Some(rect);
        // The caller aligns adaptive regions to the full-frame group grid.
        for (index, pixel) in self.adaptive.iter_mut().enumerate() {
            if !rect.contains(index % self.size[0], index / self.size[0]) {
                pixel.stopped_at = 1;
            }
        }
    }

    pub(crate) fn set_sampling(&mut self, sampling: Sampling) {
        self.sampling = sampling;
    }

    pub(crate) fn enable_adaptive_sampling(&mut self) {
        self.adaptive = vec![adaptive::Pixel::default(); self.pixels.len()];
    }

    pub(crate) fn update_convergence(&mut self, settings: adaptive::Settings) -> bool {
        adaptive::stop_groups(&mut self.adaptive, self.size, self.samples, settings)
    }

    pub(crate) fn sample_count(&self, index: usize) -> f32 {
        self.adaptive
            .get(index)
            .filter(|pixel| pixel.stopped_at != 0)
            .map_or(self.samples, |pixel| pixel.stopped_at)
            .max(1) as f32
    }

    /// Per-pixel seeds keep sample sequences stable. The optional online
    /// cache learns in worker completion order.
    pub fn add_sample(
        &mut self,
        scene: &TraceScene,
        camera: &Camera,
        options: &RenderOptions,
        bounces: u32,
        cancel: &AtomicBool,
    ) -> bool {
        self.add_pass(scene, camera, options, bounces, None, cancel)
    }

    pub(crate) fn add_pass(
        &mut self,
        scene: &TraceScene,
        camera: &Camera,
        options: &RenderOptions,
        bounces: u32,
        diagnostic: Option<&info::Frame<'_>>,
        cancel: &AtomicBool,
    ) -> bool {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let (frame_size, rect) = self
            .frame_region
            .unwrap_or((self.size, crate::denoise::Rect::full(self.size)));
        let frame = CameraFrame::new(camera, options, frame_size);
        let sample = self.samples;
        // Individual monochromatic samples can have negative linear RGB
        // components. Preserve them until film samples have been averaged.
        let signed_color =
            diagnostic.is_none() && options.transport.spectrum != crate::viewport::Spectrum::Rgb;
        let workers = std::thread::available_parallelism()
            .map_or(1, |n| n.get().saturating_sub(1).clamp(1, 8));
        let [width, height] = frame_size;
        let trace_region = self.trace_region;
        let ratio = self.sampling.coherent_ratio;
        let frame_seed = scene.frame_seed;
        let chunk = if self.sampling.chunk_edge == 0 {
            self.pixels.len().div_ceil(workers).max(1)
        } else {
            self.sampling.chunk_edge.pow(2)
        };
        let workers = workers.min(self.pixels.len().div_ceil(chunk));
        let mut stats = self.adaptive.chunks_mut(chunk);
        let chunks = std::sync::Mutex::new(
            self.pixels
                .chunks_mut(chunk)
                .enumerate()
                .map(|(part, pixels)| (part, pixels, stats.next().unwrap_or_default())),
        );
        let complete = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                let frame = &frame;
                let chunks = &chunks;
                handles.push(scope.spawn(move || {
                    loop {
                        let next = chunks.lock().unwrap().next();
                        let Some((part, pixels, stats)) = next else {
                            return true;
                        };
                        let mut stats = stats.iter_mut();
                        for (offset, pixel) in pixels.iter_mut().enumerate() {
                            if offset % 8 == 0 && cancel.load(Ordering::Relaxed) {
                                return false;
                            }
                            let stats = stats.next();
                            if stats.as_ref().is_some_and(|pixel| pixel.stopped_at != 0) {
                                continue;
                            }
                            let local = part * chunk + offset;
                            let index =
                                (rect.y + local / rect.width) * width + rect.x + local % rect.width;
                            if trace_region.is_some_and(|region| {
                                !region.contains(index % width, index / width)
                            }) {
                                continue;
                            }
                            let mut seed_pixel = index;
                            if ratio > 0. {
                                // Share a stream within selected 4×4 blocks for this sample.
                                let block =
                                    (index / width / 4) * width.div_ceil(4) + (index % width / 4);
                                let group = width * height + block;
                                let mut selector =
                                    Rng::for_frame(group, sample, frame_seed ^ 0x6a09e667);
                                if selector.next() < ratio {
                                    seed_pixel = group;
                                }
                            }
                            let mut rng = Rng::for_frame(seed_pixel, sample, frame_seed);
                            let mut value = if let Some(settings) =
                                scene.pmc.filter(|_| diagnostic.is_none())
                            {
                                let x = (index % width) as f32;
                                let y = (index / width) as f32;
                                pmc::sample(settings, signed_color, &mut rng, |rng| {
                                    let ray = frame.sample_ray(
                                        x + frame.filter_offset(rng.next()),
                                        y + frame.filter_offset(rng.next()),
                                        rng,
                                    );
                                    scene.trace_with_direct(ray, frame, options, bounces, rng)
                                })
                            } else {
                                let xy =
                                    frame.progressive_position(index, sample, frame_seed, &mut rng);
                                if let Some(diagnostic) = diagnostic {
                                    diagnostic.sample(scene, frame, xy, bounces, &mut rng)
                                } else {
                                    let ray = frame.sample_ray(xy[0], xy[1], &mut rng);
                                    scene.trace(ray, frame, options, bounces, &mut rng)
                                }
                            };
                            if let Some(stats) = stats {
                                stats.record(value.beauty, sample + 1);
                            }
                            for (destination, source) in pixel
                                .beauty
                                .iter_mut()
                                .chain(&mut pixel.transmission)
                                .zip(value.beauty.iter_mut().chain(&mut value.transmission))
                            {
                                if !source.is_finite() {
                                    *source = 0.;
                                } else if !signed_color {
                                    *source = source.max(0.);
                                }
                                *destination += *source;
                            }
                            if diagnostic.is_none() {
                                let base = std::array::from_fn(|i| {
                                    value.beauty[i] - value.transmission[i]
                                });
                                let signal = crate::denoise::signal(base);
                                for (moment, value) in pixel.base_moments.iter_mut().zip(signal) {
                                    let square = value * value;
                                    if square.is_finite() {
                                        *moment += square;
                                    }
                                }
                            }
                        }
                    }
                }));
            }
            let mut complete = true;
            for handle in handles {
                complete &= handle.join().unwrap_or(false);
            }
            complete
        });
        if complete && !cancel.load(Ordering::Relaxed) {
            self.samples += 1;
            true
        } else {
            false
        }
    }
    pub(crate) fn accumulation(&self) -> &[FilmPixel] {
        &self.pixels
    }
    pub(crate) fn from_accumulation(
        size: [usize; 2],
        samples: u32,
        pixels: Vec<FilmPixel>,
    ) -> Self {
        assert_eq!(pixels.len(), size[0] * size[1]);
        Self {
            size,
            samples,
            pixels,
            adaptive: Vec::new(),
            frame_region: None,
            trace_region: None,
            sampling: Sampling::default(),
        }
    }

    pub(crate) fn from_tile(
        frame_size: [usize; 2],
        rect: crate::denoise::Rect,
        samples: u32,
        pixels: Vec<FilmPixel>,
    ) -> Self {
        let mut film = Self::from_accumulation(rect.size(), samples, pixels);
        film.frame_region = Some((frame_size, rect));
        film
    }

    /// The GPU resolver carries each pixel's count in the unused fourth moment.
    /// Use it for beauty, alpha, linear output and every denoising variance.
    pub(crate) fn import_gpu_sample_counts(&mut self) {
        self.adaptive = self
            .pixels
            .iter_mut()
            .map(|pixel| {
                let stopped_at = (pixel.base_moments[3].abs() as u32).max(1);
                pixel.base_moments[3] = 0.;
                let mut stats = adaptive::Pixel::default();
                stats.stopped_at = stopped_at;
                stats
            })
            .collect();
    }

    pub(crate) fn tile(&self, rect: crate::denoise::Rect) -> Self {
        let mut pixels = Vec::with_capacity(rect.width * rect.height);
        let mut adaptive = Vec::new();
        for row in rect.y..rect.y + rect.height {
            let start = row * self.size[0] + rect.x;
            let range = start..start + rect.width;
            pixels.extend_from_slice(&self.pixels[range.clone()]);
            if !self.adaptive.is_empty() {
                adaptive.extend_from_slice(&self.adaptive[range]);
            }
        }
        let mut tile = Self::from_tile(self.size, rect, self.samples, pixels);
        tile.adaptive = adaptive;
        tile
    }

    pub(crate) fn linear_pixel(&self, index: usize, options: &RenderOptions) -> [f32; 4] {
        self.linear_from(index, self.accumulation()[index].beauty, options)
    }

    pub(crate) fn linear_from(
        &self,
        index: usize,
        [r, g, b, coverage]: [f32; 4],
        options: &RenderOptions,
    ) -> [f32; 4] {
        let count = self.sample_count(index);
        let weight = if options.environment_background {
            count
        } else {
            coverage
        };
        let alpha = if options.environment_background && !options.transparent {
            1.
        } else {
            (coverage / count.max(1.)).clamp(0., 1.)
        };
        let weight = weight.max(1e-20);
        [r / weight, g / weight, b / weight, alpha]
    }

    pub(crate) fn alpha(&self, index: usize) -> u8 {
        ((self.pixels[index].beauty[3] / self.sample_count(index)).clamp(0., 1.) * 255.) as u8
    }

    pub fn image(&self, options: &RenderOptions) -> ColorImage {
        self.image_from(
            self.size,
            self.pixels.iter().map(|p| p.beauty).enumerate(),
            options,
        )
    }
    pub(crate) fn image_from(
        &self,
        size: [usize; 2],
        accumulation: impl IntoIterator<Item = (usize, [f32; 4])>,
        options: &RenderOptions,
    ) -> ColorImage {
        let exposure_scale = 2_f32.powf(options.exposure);
        let background = if options
            .paint_layers()
            .is_some_and(|paint| paint.pass != 0 && paint.weights()[7] == 0.)
        {
            [0.; 3]
        } else {
            options.background
        };
        let (frame, offset) = self
            .frame_region
            .map_or((self.size, [0, 0]), |(frame, rect)| {
                (frame, [rect.x, rect.y])
            });
        let mut accumulation = accumulation.into_iter();
        let post_process = (size == self.size && options.post_process.halo(frame) > 0).then(|| {
            accumulation
                .by_ref()
                .map(|(index, sum)| {
                    let count = self.sample_count(index);
                    let weight = if options.environment_background {
                        count
                    } else {
                        sum[3]
                    };
                    let mut pixel = sum;
                    for value in &mut pixel[..3] {
                        *value /= weight.max(1e-20);
                    }
                    pixel
                })
                .collect::<Vec<_>>()
        });
        let taps = post_process
            .as_ref()
            .map(|_| options.post_process.highlight_taps(frame));
        let to_display = |index: usize, sum: [f32; 4]| {
            let count = self.sample_count(index);
            let (frame_size, frame_index) =
                self.frame_region
                    .map_or((self.size, index), |(size, rect)| {
                        let x = rect.x + index % rect.width;
                        let y = rect.y + index / rect.width;
                        (size, y * size[0] + x)
                    });
            let alpha = (sum[3] / count).clamp(0., 1.);
            let weight = if options.environment_background {
                count
            } else {
                sum[3]
            };
            let linear = if let Some(pixels) = &post_process {
                options.post_process.apply(
                    size,
                    frame,
                    offset,
                    pixels,
                    index,
                    taps.as_deref().unwrap(),
                )
            } else {
                std::array::from_fn(|i| sum[i] / weight.max(1e-20))
            };
            let gain = options.vignette_gain(frame_index, frame_size);
            let display = options.display_rgb(linear, exposure_scale, gain);
            let uncovered = if !options.transparent && !options.environment_background && alpha < 1.
            {
                post_process
                    .as_ref()
                    .map(|pixels| {
                        let base = std::array::from_fn(|c| pixels[index][c]);
                        let display_base = options.display_rgb(base, exposure_scale, gain);
                        std::array::from_fn::<_, 3, _>(|c| {
                            (display[c] - display_base[c]) * (1. - alpha)
                        })
                    })
                    .unwrap_or([0.; 3])
            } else {
                [0.; 3]
            };
            let offset = options.dither_offset(frame_index);
            let rgb: [u8; 3] = std::array::from_fn(|i| {
                let srgb = display[i];
                let (value, coverage) = if options.transparent || options.environment_background {
                    (srgb, 1.)
                } else {
                    (
                        srgb * alpha + background[i] * (1. - alpha) + uncovered[i],
                        alpha,
                    )
                };
                (value.clamp(0., 1.) * 255. + offset * coverage) as u8
            });
            if options.transparent && !options.environment_background {
                Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], (alpha * 255.) as u8)
            } else {
                Color32::from_rgb(rgb[0], rgb[1], rgb[2])
            }
        };
        let pixels = if let Some(pixels) = &post_process {
            pixels
                .iter()
                .copied()
                .enumerate()
                .map(|(i, sum)| to_display(i, sum))
                .collect()
        } else {
            accumulation.map(|(i, sum)| to_display(i, sum)).collect()
        };
        ColorImage::new(size, pixels)
    }
}

#[cfg(test)]
pub(crate) fn subsurface_test_document() -> Document {
    let mut doc = Document::sphere();
    // Scale the sphere to a thin form so the red mean free path reaches
    // the far surface while the shorter blue path usually scatters first.
    for triangle in &mut doc.triangles {
        for p in &mut triangle.positions {
            p[2] *= 0.001;
        }
        for n in &mut triangle.normals {
            *n = unit([n[0], n[1], n[2] * 1000.]);
        }
    }
    doc.materials[0] = material("Neutral scatter", [0.6; 3], 0., 0.42);
    set_input(&mut doc.materials[0], "subsurface_color", [0.8; 3]);
    set_input(&mut doc.materials[0], "subsurface_weight", [1.; 3]);
    set_input(&mut doc.materials[0], "subsurface_radius", [0.18; 3]);
    doc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::material;
    use serde_json::json;
    fn options() -> RenderOptions {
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
            key: 0.,
            fill: 0.,
            ambient: 1.,
            light_angle: 0.8,
            background: [0.055, 0.065, 0.08],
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
    fn scene(doc: &Document) -> TraceScene {
        TraceScene::new(doc, SceneAssets::new(doc), &AtomicBool::new(false)).unwrap()
    }
    /// A scene lit evenly from every direction by a uniform environment.
    fn sky_scene(doc: &Document) -> TraceScene {
        let mut assets = SceneAssets::new(doc);
        assets.environment = Some(std::sync::Arc::new(crate::assets::Environment::uniform(
            [0.22; 3],
        )));
        TraceScene::new(doc, assets, &AtomicBool::new(false)).unwrap()
    }
    fn emitter_measure(scene: &TraceScene, samples: u32, pixels: &[(usize, usize)]) -> Vec<V3> {
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            roll: 0.,
            distance: 3.,
            ..Default::default()
        };
        let mut options = options();
        options.key = 0.;
        options.fill = 0.;
        options.ambient = 0.;
        let frame = CameraFrame::new(&camera, &options, [32, 32]);
        pixels
            .iter()
            .map(|&(x, y)| {
                let mut sum = [0.; 3];
                for sample in 0..samples {
                    let mut rng = Rng::new(y * 32 + x, sample);
                    let ray = frame.ray(x as f32 + rng.next(), y as f32 + rng.next());
                    let value = scene.trace(ray, &frame, &options, 1, &mut rng).beauty;
                    for c in 0..3 {
                        sum[c] += value[c] / samples as f32;
                    }
                }
                sum
            })
            .collect()
    }
    #[test]
    fn thin_lens_rays_cross_at_the_same_focus_point() {
        let mut options = options();
        options.lens = Some([0.2, 3.]);
        let frame = CameraFrame::new(&Camera::default(), &options, [64, 64]);
        let first = frame.sample_ray(23.5, 21.5, &mut Rng::new(12, 0));
        let second = frame.sample_ray(23.5, 21.5, &mut Rng::new(12, 1));
        let forward = frame.unrotate([0., 0., -1.]);
        let focus = |ray: Ray| {
            add(
                ray.origin,
                mul(ray.direction, 3. / dot(ray.direction, forward)),
            )
        };
        assert!(
            dot(
                sub(first.origin, second.origin),
                sub(first.origin, second.origin)
            ) > 1e-6
        );
        let difference = sub(focus(first), focus(second));
        assert!(dot(difference, difference) < 1e-9);
    }

    #[test]
    fn ground_shadow_adds_transparent_coverage_outside_the_model() {
        let doc = Document::sphere();
        let cancel = AtomicBool::new(false);
        let scene = TraceScene::new(&doc, SceneAssets::new(&doc), &cancel).unwrap();
        let camera = Camera {
            yaw: 0.,
            pitch: 0.45,
            ..Camera::default()
        };
        let mut options = options();
        options.key = 1.;
        options.transparent = true;
        options.studio_directions = Some([[0.55, 0.83, 0.], [0., 0., 1.], [0., 0., 1.]]);
        let mut beauty = Film::new(40, 40);
        assert!(beauty.add_sample(&scene, &camera, &options, 1, &cancel));
        options.ground = Some(-1.001);
        let mut shadows = Film::new(40, 40);
        assert!(shadows.add_sample(&scene, &camera, &options, 1, &cancel));
        assert!(
            beauty
                .accumulation()
                .iter()
                .zip(shadows.accumulation())
                .any(|(before, after)| {
                    before.beauty[3] == 0. && after.beauty[3] > 0. && after.beauty[0..3] == [0.; 3]
                })
        );
    }

    #[test]
    fn subsurface_radius_transmits_warm_backlight_through_closed_geometry() {
        let mut doc = subsurface_test_document();
        let mut options = options();
        options.ambient = 0.;
        options.key = 1.;
        options.studio_directions = Some([[0., 0., -1.], [0., 0., 1.], [0., 0., 1.]]);
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            ..Default::default()
        };
        let frame = CameraFrame::new(&camera, &options, [32, 32]);
        let ray = frame.ray(16., 16.);
        let measure = |scene: &TraceScene| {
            let mut sum = [0.; 3];
            for sample in 0..2048 {
                // SSS is a volume walk and consumes real transport events.
                let value = scene.trace(ray, &frame, &options, 32, &mut Rng::new(0, sample));
                sum = std::array::from_fn(|i| sum[i] + value.beauty[i]);
            }
            mul(sum, 1. / 2048.)
        };
        set_input(&mut doc.materials[0], "subsurface_radius", [0.; 3]);
        assert_eq!(measure(&scene(&doc)), [0.; 3]);
        set_input(&mut doc.materials[0], "subsurface_radius", [0.18; 3]);
        let scattered = measure(&scene(&doc));
        assert!(
            scattered[0] > 0.01 && scattered[0] > scattered[2] * 1.3,
            "{scattered:?}"
        );
        set_input(&mut doc.materials[0], "geometry_thin_walled", [1.; 3]);
        let thin = measure(&scene(&doc));
        assert!(
            thin[0] > 0.,
            "thin-wall SSS becomes diffuse transmission: {thin:?}"
        );
    }

    #[test]
    fn toon_ramp_bands_match_raster_and_trace() {
        let doc = Document::sphere();
        let scene = scene(&doc);
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            roll: 0.,
            distance: 3.,
            ..Default::default()
        };
        let mut o = options();
        o.shader = crate::shader_presets::ShaderPreset::Toon;
        o.ortho = true;
        o.key = 1.;
        o.fill = 0.;
        o.ambient = 0.;
        o.transparent = true;
        let size = [33, 33];
        let mut bands = Vec::new();
        for cosine in [-0.5_f32, 0.3, 0.5, 0.8, 1.] {
            o.studio_directions = Some([[(1. - cosine * cosine).sqrt(), 0., cosine]; 3]);
            let frame = CameraFrame::new(&camera, &o, size);
            let ray = frame.ray(16.5, 16.5);
            let trace = scene.trace(ray, &frame, &o, 1, &mut Rng::new(0, 0));
            let raster = crate::viewport::render(&doc, &camera, 33, 33, &o, &scene.assets);
            let pixel = raster.pixels[16 * 33 + 16];
            assert_eq!(trace.beauty[3], 1.);
            assert_eq!(pixel.a(), 255);
            assert_eq!(raster.pixels[0].a(), 0);
            bands.push((trace.beauty[0], pixel.r()));
        }
        assert_eq!(bands[0], (0., 0));
        assert_eq!(bands[1], bands[2]);
        assert_eq!(bands[3], bands[4]);
        assert!(bands[3].0 > bands[1].0 && bands[1].0 > 0.);
        assert!(bands[3].1 > bands[1].1 && bands[1].1 > 0);
        o.key = 0.;
        o.ambient = 1.;
        // Toon shadow ambient lights only a scene with an environment image.
        let sky = sky_scene(&doc);
        for (scene, ambient, lit) in [(&scene, 1., false), (&sky, 0., false), (&sky, 1., true)] {
            o.transport.toon_shadow_ambient = ambient;
            let frame = CameraFrame::new(&camera, &o, size);
            let trace = scene.trace(frame.ray(16.5, 16.5), &frame, &o, 1, &mut Rng::new(0, 0));
            let raster = crate::viewport::render(&doc, &camera, 33, 33, &o, &scene.assets);
            assert_eq!(trace.beauty[0] > 0., lit);
            assert_eq!(raster.pixels[16 * 33 + 16].r() > 0, lit);
        }
    }
    #[test]
    fn shader_library_produces_distinct_looks_in_raster_and_trace() {
        use crate::shader_presets::ShaderPreset;
        use std::collections::HashSet;

        let mut doc = Document::sphere();
        doc.materials[0] = material("Pigment", [0.18, 0.42, 0.62], 0., 0.8);
        let scene = scene(&doc);
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            roll: 0.,
            distance: 3.,
            ..Default::default()
        };
        let mut o = options();
        o.ortho = true;
        o.key = 0.75;
        o.fill = 0.;
        o.ambient = 0.7;
        o.studio_directions = Some([[0.8, 0., 0.6]; 3]);
        let size = [33, 33];
        let mut raster_looks = HashSet::new();
        let mut trace_looks = HashSet::new();
        for preset in ShaderPreset::CARTOON
            .into_iter()
            .chain(ShaderPreset::PAINTERLY)
        {
            assert_eq!(
                ShaderPreset::from_setting(&serde_json::json!(preset.id())),
                preset
            );
            o.shader = preset;
            let frame = CameraFrame::new(&camera, &o, size);
            let raster =
                crate::viewport::render(&doc, &camera, size[0], size[1], &o, &scene.assets);
            let mut raster_row = Vec::new();
            let mut trace_row = Vec::new();
            for x in 11..22 {
                let ray = frame.ray(x as f32 + 0.5, 16.5);
                let value = scene.trace(ray, &frame, &o, 1, &mut Rng::new(x, 0)).beauty;
                assert_eq!(value[3], 1., "{preset:?}");
                raster_row.push(raster.pixels[16 * size[0] + x].to_array());
                trace_row.push(value.map(|channel| (channel * 255.).round() as u8));
            }
            assert!(raster_looks.insert(raster_row), "{preset:?}");
            assert!(trace_looks.insert(trace_row), "{preset:?}");
        }
    }

    #[test]
    fn studio_direction_and_color_change_key_and_fill_illumination() {
        let doc = Document::sphere();
        let scene = scene(&doc);
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            roll: 0.,
            distance: 3.,
            ..Default::default()
        };
        for role in 0..2 {
            let mut o = options();
            o.key = if role == 0 { 1. } else { 0. };
            o.fill = if role == 1 { 1. } else { 0. };
            o.ambient = 0.;
            o.studio_colors = [[1., 0., 0.], [0., 1., 0.], [1.; 3]];
            let mut values = Vec::new();
            for direction in [[0., 0., 1.], [0., 0., -1.]] {
                o.studio_directions = Some([direction; 3]);
                let frame = CameraFrame::new(&camera, &o, [32, 32]);
                let ray = frame.ray(16.5, 16.5);
                let mut rng = Rng::new(16 * 32 + 16, 0);
                let beauty = scene.trace(ray, &frame, &o, 1, &mut rng).beauty;
                assert_eq!(beauty[1 - role], 0.);
                values.push(beauty[role]);
            }
            assert!(
                values[0] > 0.01 && values[1] < values[0] * 0.1,
                "{values:?}"
            );
        }
    }

    #[test]
    fn editor_area_light_illuminates_scene_and_updates_after_move() {
        let mut doc = Document::sphere();
        let index = crate::editor_lights::add_light(&mut doc);
        let mut light = crate::editor_lights::AreaLight::read(&doc, index).unwrap();
        light.position = [0., 0., 3.];
        light.install(&mut doc, index);
        let lit = emitter_measure(&scene(&doc), 64, &[(16, 16)])[0];
        assert!(lit[0] > 0.01, "{lit:?}");
        light.position = [0., 0., -3.];
        light.install(&mut doc, index);
        let rear = emitter_measure(&scene(&doc), 64, &[(16, 16)])[0];
        assert!(rear[0] < lit[0] * 0.1, "front={lit:?}, rear={rear:?}");
        light.enabled = false;
        light.install(&mut doc, index);
        assert_eq!(emitter_measure(&scene(&doc), 64, &[(16, 16)])[0], [0.; 3]);
    }

    #[test]
    fn emissive_nee_reduces_noise_and_matches_bsdf_energy() {
        let doc = crate::emitters::test_scene();
        let cancel = AtomicBool::new(false);
        let scene = TraceScene::new(&doc, SceneAssets::new(&doc), &cancel).unwrap();
        let mut baseline = TraceScene::new(&doc, SceneAssets::new(&doc), &cancel).unwrap();
        baseline.emitters.entries.clear();
        baseline.emitters.area_pdfs.fill(0.);
        let pixels: Vec<_> = (12..20)
            .flat_map(|y| (12..20).map(move |x| (x, y)))
            .collect();
        let reference = emitter_measure(&scene, 2048, &pixels);
        let bsdf_reference = emitter_measure(&baseline, 8192, &pixels);
        let sampled = emitter_measure(&scene, 8, &pixels);
        let unsampled = emitter_measure(&baseline, 8, &pixels);
        let mse = |image: &[V3]| {
            image
                .iter()
                .zip(&reference)
                .flat_map(|(a, b)| (0..3).map(move |c| (a[c] - b[c]).powi(2)))
                .sum::<f32>()
                / pixels.len() as f32
        };
        assert!(
            mse(&sampled) < mse(&unsampled) * 0.25,
            "NEE {}, BSDF {}",
            mse(&sampled),
            mse(&unsampled)
        );
        let mean = |image: &[V3]| image.iter().map(|v| v[0]).sum::<f32>() / image.len() as f32;
        assert!(
            (mean(&reference) - mean(&bsdf_reference)).abs() / mean(&reference) < 0.12,
            "NEE {} BSDF {}",
            mean(&reference),
            mean(&bsdf_reference)
        );
    }
    #[test]
    fn light_mask_filters_sampled_and_bsdf_hit_emitters() {
        let mut doc = crate::emitters::test_scene();
        doc.materials[1]["beaverLightGroup"] = json!(2);
        assert!(!uses_light_masks(&doc));
        let pixels: Vec<_> = (12..20)
            .flat_map(|y| (12..20).map(move |x| (x, y)))
            .collect();
        let default = emitter_measure(&scene(&doc), 64, &pixels);
        assert!(default.iter().any(|pixel| pixel[0] > 0.01));

        doc.materials[0]["beaverLightMask"] = json!(1);
        assert!(uses_light_masks(&doc));
        let mut excluded = scene(&doc);
        assert!(
            emitter_measure(&excluded, 64, &pixels)
                .iter()
                .all(|pixel| *pixel == [0.; 3])
        );

        // Disable NEE to isolate the continuation estimator.
        let mut unmasked = scene(&crate::emitters::test_scene());
        for scene in [&mut excluded, &mut unmasked] {
            scene.emitters.entries.clear();
            scene.emitters.area_pdfs.fill(0.);
        }
        assert!(
            emitter_measure(&unmasked, 256, &pixels)
                .iter()
                .any(|pixel| pixel[0] > 0.)
        );
        assert!(
            emitter_measure(&excluded, 256, &pixels)
                .iter()
                .all(|pixel| *pixel == [0.; 3])
        );
    }

    #[test]
    fn emissive_shadow_sampling_respects_occluders_and_cutouts() {
        let mut doc = crate::emitters::test_scene();
        doc.materials.push(material("blocker", [0.; 3], 0., 1.));
        doc.triangles.push(Triangle {
            positions: [[0.1, 0.1, 0.5], [0.9, 0.1, 0.5], [0.1, 0.9, 0.5]],
            normals: [[0., 0., 1.]; 3],
            uv: [[0.; 2]; 3],
            colors: None,
            uv1: None,
            material: 2,
        });
        let cancel = AtomicBool::new(false);
        let blocked = TraceScene::new(&doc, SceneAssets::new(&doc), &cancel).unwrap();
        let dark = emitter_measure(&blocked, 64, &[(16, 16)]);
        assert!(dark[0][0] < 1e-8, "{:?}", dark);
        doc.materials[2]["inputs"]["geometry_opacity"] = json!({"value":[0,0,0]});
        let cutout = TraceScene::new(&doc, SceneAssets::new(&doc), &cancel).unwrap();
        let visible = emitter_measure(&cutout, 64, &[(16, 16)]);
        assert!(visible[0][0] > 0.01);
    }
    #[test]
    fn translucent_shadows_tint_light_through_smooth_glass_only() {
        let cancel = AtomicBool::new(false);
        let mut doc = crate::emitters::test_scene();
        let mut glass = material("pane", [1.; 3], 0., 0.);
        set_input(&mut glass, "transmission_weight", [1.; 3]);
        set_input(&mut glass, "transmission_color", [1., 0.5, 0.25]);
        set_input(&mut glass, "geometry_thin_walled", [1.; 3]);
        doc.materials.push(glass);
        doc.triangles.push(Triangle {
            positions: [[-3., -3., 0.5], [5., -3., 0.5], [-3., 5., 0.5]],
            normals: [[0., 0., 1.]; 3],
            uv: [[0.; 2]; 3],
            colors: None,
            uv1: None,
            material: 2,
        });
        let measure = |doc: &Document, translucent: bool| {
            let mut scene = TraceScene::new(doc, SceneAssets::new(doc), &cancel).unwrap();
            scene.translucent_shadows = translucent;
            // A floor point below the light, in normalized scene coordinates.
            let floor = &scene.triangles[0];
            let light = &scene.triangles[2];
            let centre = |t: &Triangle| {
                mul(
                    add(add(t.positions[0], t.positions[1]), t.positions[2]),
                    1. / 3.,
                )
            };
            let target = centre(light);
            let origin = [target[0], target[1], centre(floor)[2] + 1e-4];
            let direction = unit(sub(target, origin));
            scene.shadow_transmittance(
                origin,
                direction,
                Some(2),
                media::Media::new(false),
                false,
                &mut Rng::new(0, 0),
            )
        };
        assert!(
            measure(&doc, false).is_none(),
            "the pane blocks plain shadows"
        );
        let (through, crossed) = measure(&doc, true).unwrap();
        assert!(crossed);
        // Two smooth interfaces transmit (1 - 0.04)^2, tinted once by the thin wall.
        for (value, expected) in through.into_iter().zip([0.9216, 0.4608, 0.2304]) {
            assert!((value - expected).abs() < 2e-3, "{through:?}");
        }
        doc.materials[2]["inputs"]["specular_roughness"] = json!({"value":[1.,1.,1.]});
        assert!(
            measure(&doc, true).is_none(),
            "rough glass is lit by BSDF sampling, not straight shadows"
        );
        doc.materials[2]["inputs"]["specular_roughness"] = json!({"value":[0.,0.,0.]});
        doc.materials[2]["inputs"]["transmission_weight"] = json!({"value":[0.,0.,0.]});
        assert!(measure(&doc, true).is_none(), "opaque surfaces still block");
    }
    /// A pixel of the test scene with a pane covering the whole floor between
    /// the floor and the small emitter: the mean and the brightest single
    /// sample over `samples`.
    fn through_pane(
        pane: serde_json::Value,
        translucent: bool,
        (x, y): (usize, usize),
        samples: u32,
    ) -> (V3, f32) {
        let cancel = AtomicBool::new(false);
        let mut doc = crate::emitters::test_scene();
        doc.materials.push(pane);
        doc.triangles.push(Triangle {
            positions: [[-3., -3., 0.5], [5., -3., 0.5], [-3., 5., 0.5]],
            normals: [[0., 0., 1.]; 3],
            uv: [[0.; 2]; 3],
            colors: None,
            uv1: None,
            material: 2,
        });
        let mut scene = TraceScene::new(&doc, SceneAssets::new(&doc), &cancel).unwrap();
        scene.translucent_shadows = translucent;
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            roll: 0.,
            distance: 3.,
            ..Default::default()
        };
        let mut options = options();
        options.key = 0.;
        options.fill = 0.;
        options.ambient = 0.;
        let frame = CameraFrame::new(&camera, &options, [32, 32]);
        let mut mean = [0.; 3];
        let mut brightest: f32 = 0.;
        for sample in 0..samples {
            let mut rng = Rng::new(y * 32 + x, sample);
            let ray = frame.ray(x as f32 + rng.next(), y as f32 + rng.next());
            let value = scene.trace(ray, &frame, &options, 6, &mut rng).beauty;
            brightest = brightest.max(value[0]);
            for c in 0..3 {
                mean[c] += value[c] / samples as f32;
            }
        }
        (mean, brightest)
    }
    // Floor lit through the pane, and the emitter seen directly through it.
    const FLOOR: (usize, usize) = (15, 15);
    const LIGHT: (usize, usize) = (18, 14);
    #[test]
    fn caustic_paths_are_omitted_without_glass_caustics() {
        // Slightly rough clear glass. Path-traced caustics are the unbiased
        // reference for the light through the pane, but reach the small
        // emitter only by chance; that is what sparkles after denoising.
        let mut glass = material("pane", [1.; 3], 0., 0.15);
        set_input(&mut glass, "transmission_weight", [1.; 3]);
        set_input(&mut glass, "geometry_thin_walled", [1.; 3]);
        let samples = 16384;
        let (traced, traced_peak) = through_pane(glass.clone(), false, FLOOR, samples);
        let (straight, straight_peak) = through_pane(glass.clone(), true, FLOOR, samples);
        assert!(traced[0] > 0.05, "{traced:?}");
        // Straight-through shadows keep the energy...
        let ratio = straight[0] / traced[0];
        assert!((0.85..1.15).contains(&ratio), "{straight:?} vs {traced:?}");
        // ...without single samples that find the emitter by chance.
        assert!(
            straight_peak * 4. < straight[0] * 16.,
            "brightest sample {straight_peak} for mean {straight:?}"
        );
        assert!(
            straight_peak * 50. < traced_peak,
            "brightest samples {straight_peak} vs {traced_peak}"
        );
        // Looking at the emitter through the glass is not a caustic.
        let (seen, _) = through_pane(glass.clone(), false, LIGHT, 1024);
        let (seen_straight, _) = through_pane(glass, true, LIGHT, 1024);
        assert!(seen[0] > 0.01, "{seen:?}");
        assert!(
            (seen_straight[0] / seen[0] - 1.).abs() < 0.05,
            "{seen_straight:?} vs {seen:?}"
        );
    }
    #[test]
    fn diffuse_light_through_thin_shells_is_kept_without_caustics() {
        // A thin translucent shell (lampshade, leaf or the Playground figurine)
        // passes most light diffusely; that is not a caustic and must still
        // reach the floor. Its clear share makes it a translucent-shadow crossing.
        let mut shell = material("shell", [0.9; 3], 0., 0.6);
        set_input(&mut shell, "geometry_thin_walled", [1.; 3]);
        set_input(&mut shell, "transmission_weight", [0.3; 3]);
        set_input(&mut shell, "subsurface_weight", [1.; 3]);
        set_input(&mut shell, "subsurface_color", [0.9; 3]);
        let samples = 16384;
        let (traced, _) = through_pane(shell.clone(), false, FLOOR, samples);
        let (kept, _) = through_pane(shell, true, FLOOR, samples);
        assert!(traced[0] > 1e-3, "{traced:?}");
        let ratio = kept[0] / traced[0];
        assert!((0.85..1.15).contains(&ratio), "{kept:?} vs {traced:?}");
    }
    #[test]
    fn caustic_free_shadows_carry_the_whole_translucent_share() {
        // Adobe's probability is translucency * (1 - roughness).
        assert!((caustic_free_share(0.85 * 0.7, 0.3) - 0.85).abs() < 1e-6);
        assert!((caustic_free_share(0.9, 0.) - 0.9).abs() < 1e-6);
        assert_eq!(caustic_free_share(0.5, 1.), 1.);
        assert_eq!(caustic_free_share(1., 0.2), 1.);
    }
    #[test]
    fn media_keep_every_channel_and_sample_lights_from_inside() {
        let mut doc = subsurface_test_document();
        set_input(
            &mut doc.materials[0],
            "subsurface_radius_scale",
            [1., 0.5, 0.25],
        );
        set_input(&mut doc.materials[0], "specular_roughness", [0.; 3]);
        let mut options = options();
        options.ambient = 0.;
        options.key = 1.;
        options.studio_directions = Some([[0., 0., 1.], [0., 0., 1.], [0., 0., 1.]]);
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            ..Default::default()
        };
        let frame = CameraFrame::new(&camera, &options, [32, 32]);
        let ray = frame.ray(16., 16.);
        let mut scene = scene(&doc);
        scene.translucent_shadows = true;
        let (mut single, mut lit) = (0, 0);
        let mut sum = [0.; 3];
        for sample in 0..1024 {
            let value = scene
                .trace(ray, &frame, &options, 8, &mut Rng::new(0, sample))
                .beauty;
            let channels = value[..3].iter().filter(|v| **v > 1e-6).count();
            lit += usize::from(channels > 0);
            single += usize::from(channels == 1);
            sum = std::array::from_fn(|i| sum[i] + value[i]);
        }
        assert!(
            lit > 900,
            "smooth media are lit through their boundary: {lit}"
        );
        assert!(
            single < 50,
            "paths must not collapse to one colour: {single}"
        );
        assert!(sum.iter().all(|v| v.is_finite() && *v > 0.), "{sum:?}");
    }
    #[test]
    fn emission_is_visible_without_lights() {
        let mut doc = Document::sphere();
        doc.materials[0]["inputs"]["emission_color"] = json!({"value":[1.,0.1,0.]});
        doc.materials[0]["inputs"]["emission_luminance"] = json!({"value":[2.,2.,2.]});
        let scene = scene(&doc);
        let mut o = options();
        o.ambient = 0.;
        let frame = CameraFrame::new(&Camera::default(), &o, [32, 32]);
        let ray = frame.ray(16., 16.);
        let pixel = scene.trace(ray, &frame, &o, 1, &mut Rng::new(0, 0)).beauty;
        assert!((pixel[0] - 2.).abs() < 1e-6);
        assert!((pixel[1] - 0.2).abs() < 1e-6);
        assert_eq!(pixel[3], 1.);
    }
    #[test]
    fn second_bounce_adds_red_indirect_light() {
        let mut doc = Document::obj(
            "v -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\nf 1 2 3 4\nv 1 -1 2\nv 1 1 2\nf 2 5 6 3",
            "bounce".into(),
        )
        .unwrap();
        doc.materials = vec![
            material("white", [0.8; 3], 0., 0.8),
            material("red", [0.9, 0.01, 0.01], 0., 0.8),
        ];
        for t in &mut doc.triangles[2..] {
            t.material = 1;
        }
        let scene = sky_scene(&doc);
        let o = options();
        let frame = CameraFrame::new(&Camera::default(), &o, [32, 32]);
        let ray = Ray {
            origin: [0., 0., 3.],
            direction: [0., 0., -1.],
        };
        let mut one = [0.; 3];
        let mut two = [0.; 3];
        for i in 0..4096 {
            let a = scene.trace(ray, &frame, &o, 1, &mut Rng::new(i, 0)).beauty;
            let b = scene.trace(ray, &frame, &o, 2, &mut Rng::new(i, 0)).beauty;
            for c in 0..3 {
                one[c] += a[c] / 4096.;
                two[c] += b[c] / 4096.;
            }
        }
        assert!(two[0] > two[1] + 0.005, "{two:?}");
        assert!(two[0] > one[0] + 0.005, "one {one:?}, two {two:?}");
    }
    #[test]
    fn direct_lighting_ao_respects_distance_and_ambient_texture() {
        let doc = Document::obj(
            "v -10 -10 0\nv 10 -10 0\nv 10 10 0\nv -10 10 0\nf 1 2 3 4\n\
             v -10 -10 1\nv 10 -10 1\nv 10 10 1\nv -10 10 1\nf 5 6 7 8",
            "ao".into(),
        )
        .unwrap();
        let scene = sky_scene(&doc);
        let ray = Ray {
            origin: [0.; 3],
            direction: [0., 0., -1.],
        };
        let surface = scene.surface(&scene.hit(ray).unwrap(), ray);
        let mut o = options();
        o.ambient = 1.;
        let wo = mul(ray.direction, -1.);
        let mut lighting = DirectLighting {
            gi: DirectGi::AmbientOcclusion,
            ao_distance: 0.5,
            ao_texture: None,
        };
        let measure = |lighting: &DirectLighting| {
            scene.ambient_occlusion(&surface, wo, &o, lighting, &mut Rng::new(7, 0), None)
        };
        let neutral = measure(&lighting);
        assert!(neutral[0] > 0. && neutral[1] > 0. && neutral[2] > 0.);
        lighting.ao_texture = Some(ImageMap {
            width: 1,
            height: 1,
            pixels: vec![[1., 0., 0., 1.]],
            compact: None,
        });
        let red = measure(&lighting);
        assert!(red[0] > neutral[0]);
        assert_eq!([red[1], red[2]], [0.; 2]);
        lighting.ao_distance = 10.;
        assert_eq!(measure(&lighting), [0.; 3]);
    }
    #[test]
    fn shadow_rays_respect_opacity_cutouts() {
        let mut doc =
            Document::obj("v -1 -1 0\nv 1 -1 0\nv 0 1 0\nf 1 2 3", "blocker".into()).unwrap();
        let opaque = scene(&doc);
        let ray = Ray {
            origin: [0., 0., 2.],
            direction: [0., 0., -1.],
        };
        assert!(opaque.hit(ray).is_some());
        doc.materials[0]["inputs"]["geometry_opacity"] = json!({"value":[0.,0.,0.]});
        let cutout = scene(&doc);
        assert!(cutout.hit(ray).is_none());
        assert!(!opaque.visible(
            [0., 0., 2.],
            [0., 0., -1.],
            [0., 0., -1.],
            &mut Rng::new(0, 0)
        ));
        assert!(cutout.visible(
            [0., 0., 2.],
            [0., 0., -1.],
            [0., 0., -1.],
            &mut Rng::new(0, 0)
        ));
    }
    #[test]
    fn alpha_shadows_pass_fractional_opacity_without_changing_camera_hits() {
        let mut doc =
            Document::obj("v -1 -1 0\nv 1 -1 0\nv 0 1 0\nf 1 2 3", "blocker".into()).unwrap();
        doc.materials[0]["inputs"]["geometry_opacity"] = json!({"value": [0.75, 0.75, 0.75]});
        let mut scene = scene(&doc);
        let ray = Ray {
            origin: [0., 0., 2.],
            direction: [0., 0., -1.],
        };
        scene.alpha_shadows = true;
        assert!(scene.hit_camera(ray, true).is_some());
        let mut rng = Rng::new(0, 0);
        let blocked = (0..4096)
            .filter(|_| scene.shadow_hit(ray, false, None, &mut rng).is_some())
            .count();
        assert!((2900..3200).contains(&blocked), "{blocked}");
    }
    #[test]
    fn traced_rays_hit_fractional_presence_stochastically() {
        let mut doc =
            Document::obj("v -1 -1 0\nv 1 -1 0\nv 0 1 0\nf 1 2 3", "bottle".into()).unwrap();
        doc.materials[0]["inputs"]["geometry_opacity"] = json!({"value": [0.625, 0.625, 0.625]});
        let scene = scene(&doc);
        let ray = Ray {
            origin: [0., 0., 2.],
            direction: [0., 0., -1.],
        };
        // Queries without a random stream keep the half-coverage cutout.
        assert!(scene.hit(ray).is_some());
        let mut rng = Rng::new(0, 0);
        let hits = (0..4096)
            .filter(|_| {
                scene
                    .hit_filtered(ray, f32::INFINITY, true, true, Some(&mut rng))
                    .is_some()
            })
            .count();
        assert!((2400..2720).contains(&hits), "{hits}");
    }
    #[test]
    fn partially_present_emitters_match_between_light_and_bsdf_sampling() {
        let pixels: Vec<_> = (12..20)
            .flat_map(|y| (12..20).map(move |x| (x, y)))
            .collect();
        let mean = |image: Vec<V3>| image.iter().map(|v| v[0]).sum::<f32>() / image.len() as f32;
        let full = mean(emitter_measure(
            &scene(&crate::emitters::test_scene()),
            512,
            &pixels,
        ));
        for opacity in [0.25, 0.75] {
            let mut doc = crate::emitters::test_scene();
            doc.materials[1]["inputs"]["geometry_opacity"] =
                json!({"value": [opacity, opacity, opacity]});
            let sampled = mean(emitter_measure(&scene(&doc), 512, &pixels));
            let mut unsampled = scene(&doc);
            unsampled.emitters.entries.clear();
            unsampled.emitters.area_pdfs.fill(0.);
            let continued = mean(emitter_measure(&unsampled, 8192, &pixels));
            for estimate in [sampled, continued] {
                let ratio = estimate / full;
                assert!((ratio - opacity).abs() < 0.1, "{opacity}: {ratio}");
            }
        }
    }

    #[test]
    fn nested_dielectric_priority_orders_crossings_and_removes_inactive_media() {
        let doc = Document::sphere();
        let scene = scene(&doc);
        let ray = Ray {
            origin: [0., 0., 2.],
            direction: [0., 0., -1.],
        };
        let mut surface = scene.surface(&scene.hit(ray).unwrap(), ray);
        surface.layers.transmission = 1.;
        surface.layers.thin = false;
        surface.front = true;
        surface.ior = 1.5;
        let (media, eta, inactive) = media::Media::new(true).crossing(&surface, 0, 2).unwrap();
        assert_eq!(eta, 1.5);
        assert!(!inactive);
        surface.ior = 1.33;
        let (media, eta, inactive) = media.crossing(&surface, 1, 0).unwrap();
        assert_eq!(eta, 1.);
        assert!(inactive);
        surface.front = false;
        let (media, eta, inactive) = media.crossing(&surface, 1, 0).unwrap();
        assert_eq!(eta, 1.);
        assert!(inactive);
        let (media, eta, inactive) = media.crossing(&surface, 0, 2).unwrap();
        assert_eq!(eta, 1. / 1.5);
        assert!(!inactive);
        assert!(media.active().is_none());
    }

    #[test]
    fn accumulation_is_deterministic_and_resets_for_a_new_film() {
        let doc = Document::sphere();
        let scene = scene(&doc);
        let o = options();
        let camera = Camera::default();
        let cancel = AtomicBool::new(false);
        let mut a = Film::new(16, 16);
        let mut b = Film::new(16, 16);
        for _ in 0..3 {
            assert!(a.add_sample(&scene, &camera, &o, 2, &cancel));
            assert!(b.add_sample(&scene, &camera, &o, 2, &cancel));
        }
        assert_eq!(a.pixels, b.pixels);
        assert_eq!(a.samples, 3);
        let mut reset = Film::new(16, 16);
        assert!(reset.add_sample(&scene, &camera, &o, 2, &cancel));
        assert_eq!(reset.samples, 1);
        assert_ne!(a.pixels, reset.pixels);
    }
    #[test]
    fn glass_uses_filtered_normal_variance_without_blurring_unmapped_glass() {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let mut doc = Document::sphere();
        doc.materials[0]["inputs"]["specular_roughness"] = json!({"value":[0.001,0.001,0.001]});
        doc.materials[0]["inputs"]["transmission_weight"] = json!({"value":[1.,1.,1.]});
        let ray = Ray {
            origin: [0., 0., 3.],
            direction: [0., 0., -1.],
        };
        let plain = scene(&doc);
        let hit = plain.hit(ray).unwrap();
        assert!(plain.surface(&hit, ray).layers.glass_rough <= 0.0011);
        // A short decoded normal represents unresolved, opposing surface slopes.
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([128, 128, 224, 255]),
        ));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        doc.materials[0]["inputs"]["geometry_normal"] = json!({"value":[1.,1.,1.],"texture":{"data":STANDARD.encode(bytes.into_inner()),"filename":"Normal.png","channel":4,"colorSpace":"linear","scale":[1.,1.],"offset":[0.,0.],"texcoord":0}});
        let mapped = scene(&doc);
        let surface = mapped.surface(&mapped.hit(ray).unwrap(), ray);
        assert!(surface.layers.glass_rough > 0.5);
        assert!((surface.layers.glass_rough - surface.bsdf.rough).abs() < 0.0001);
    }

    #[test]
    fn environment_visibility_removes_metal_reflections_and_retains_diffuse_light() {
        let mut doc = Document::sphere();
        let mut options = options();
        options.key = 0.;
        options.fill = 0.;
        options.rim = 0.;
        options.ambient = 1.;
        let render_center = |doc: &Document, options: &RenderOptions| {
            let scene = sky_scene(doc);
            let mut film = Film::new(24, 24);
            let camera = Camera {
                yaw: 0.,
                pitch: 0.,
                ..Default::default()
            };
            for _ in 0..4 {
                assert!(film.add_sample(&scene, &camera, options, 2, &AtomicBool::new(false)));
            }
            film.image(options).pixels[12 * 24 + 12]
        };
        doc.materials[0]["inputs"]["base_metalness"] = json!({"value":[1.,1.,1.]});
        assert!(render_center(&doc, &options).r() > 10);
        options.environment_reflections = false;
        assert_eq!(render_center(&doc, &options), Color32::BLACK);
        doc.materials[0]["inputs"]["base_metalness"] = json!({"value":[0.,0.,0.]});
        assert!(render_center(&doc, &options).r() > 10);
    }

    #[test]
    fn unlit_scene_without_an_environment_image_is_black() {
        let doc = Document::sphere();
        let options = options();
        assert_eq!([options.key, options.fill, options.rim], [0.; 3]);
        assert_eq!(options.ambient, 1.);
        let render_center = |scene: &TraceScene| {
            let mut film = Film::new(24, 24);
            let camera = Camera {
                yaw: 0.,
                pitch: 0.,
                ..Default::default()
            };
            for _ in 0..4 {
                assert!(film.add_sample(scene, &camera, &options, 2, &AtomicBool::new(false)));
            }
            film.image(&options).pixels[12 * 24 + 12]
        };
        assert_eq!(render_center(&scene(&doc)), Color32::BLACK);
        assert!(render_center(&sky_scene(&doc)).r() > 10);
    }

    #[test]
    fn film_cancellation_and_alpha_are_correct() {
        let doc = Document::sphere();
        let scene = scene(&doc);
        let mut film = Film::new(1, 1);
        let o = options();
        assert!(!film.add_sample(&scene, &Camera::default(), &o, 2, &AtomicBool::new(true)));
        assert_eq!(film.samples, 0);
        film.samples = 2;
        film.pixels[0].beauty = [1., 0., 0., 1.];
        let pixel = film.image(&o).pixels[0].to_srgba_unmultiplied();
        assert_eq!(pixel[3], 127);
        assert!(pixel[0] > 180);
        assert_eq!(pixel[1], 0);
        let mut opaque = o.clone();
        opaque.transparent = false;
        film.pixels[0].beauty = [0.; 4];
        assert_eq!(film.image(&opaque).pixels[0], Color32::from_rgb(14, 16, 20));
    }
    #[test]
    fn adaptive_film_normalizes_pixels_and_tiles_by_their_own_counts() {
        let mut film = Film::new(2, 1);
        film.enable_adaptive_sampling();
        film.samples = 8;
        film.adaptive[0].stopped_at = 4;
        film.pixels[0].beauty = [1., 1., 1., 2.];
        film.pixels[1].beauty = [2., 2., 2., 4.];
        let mut options = options();
        options.environment_background = true;
        let image = film.image(&options);
        assert_eq!(image.pixels[0], image.pixels[1]);
        assert_eq!([film.alpha(0), film.alpha(1)], [127, 127]);

        let tile = film.tile(crate::denoise::Rect::full(film.size));
        assert_eq!(tile.image(&options), image);
        assert_eq!(tile.alpha(0), 127);
    }

    #[test]
    fn gpu_resolved_counts_normalize_beauty_coverage_and_denoising_moments() {
        let mut film = Film::from_tile(
            [100, 80],
            crate::denoise::Rect {
                x: 7,
                y: 5,
                width: 2,
                height: 1,
            },
            64,
            vec![
                FilmPixel {
                    beauty: [1., 2., 3., 2.],
                    base_moments: [8., 12., 16., -4.],
                    ..Default::default()
                },
                FilmPixel {
                    beauty: [2., 4., 6., 4.],
                    base_moments: [16., 24., 32., 8.],
                    ..Default::default()
                },
            ],
        );
        film.import_gpu_sample_counts();
        assert_eq!([film.sample_count(0), film.sample_count(1)], [4., 8.]);
        assert_eq!([film.alpha(0), film.alpha(1)], [127, 127]);
        let options = options();
        assert_eq!(
            film.linear_pixel(0, &options),
            film.linear_pixel(1, &options)
        );
        assert_eq!(film.pixels[0].base_moments, [8., 12., 16., 0.]);
        assert_eq!(film.pixels[1].base_moments, [16., 24., 32., 0.]);
        assert_eq!(
            film.tile(crate::denoise::Rect::full(film.size))
                .sample_count(0),
            4.
        );
    }

    #[test]
    fn imager_adjusts_film_color_and_preserves_alpha() {
        let film = Film::from_accumulation(
            [1, 1],
            2,
            vec![FilmPixel {
                beauty: [0.25, 0.1, 0.05, 1.],
                ..FilmPixel::default()
            }],
        );
        let mut options = options();
        let original = film.image(&options).pixels[0].to_srgba_unmultiplied();
        assert!(original[0] > original[1] && original[1] > original[2]);

        options.saturation = 0.;
        let gray = film.image(&options).pixels[0].to_srgba_unmultiplied();
        assert_eq!(gray[0], gray[1]);
        assert_eq!(gray[1], gray[2]);

        options.gamma = 2.;
        let brighter = film.image(&options).pixels[0].to_srgba_unmultiplied();
        assert!(brighter[0] > gray[0]);
        assert_eq!(brighter[0], brighter[1]);
        assert_eq!(brighter[1], brighter[2]);
        assert_eq!(brighter[3], original[3]);
        assert_eq!(gray[3], original[3]);

        options.display_lut = Some(std::sync::Arc::new(
            crate::imager::Lut::parse(b"LUT_1D_SIZE 2\n1 0 0\n1 0 0\n").unwrap(),
        ));
        let graded = film.image(&options).pixels[0].to_srgba_unmultiplied();
        assert_eq!(graded, [255, 0, 0, original[3]]);
        options.lut_strength = 0.;
        assert_eq!(
            film.image(&options).pixels[0].to_srgba_unmultiplied(),
            brighter
        );
    }

    #[test]
    fn imager_balances_a_reference_color_and_compresses_highlights() {
        let mut o = options();
        o.white_balance = [0.5, 1., 2.];
        let balanced = o.display_rgb([0.8, 0.4, 0.2], 1., 1.);
        assert_eq!(balanced, [balanced[0]; 3]);

        let midtones = o.display_rgb([0.5, 0.5, 0.25], 1., 1.);
        let highlights = o.display_rgb([10., 5., 2.5], 1., 1.);
        o.highlight_compression = 1.;
        assert_eq!(o.display_rgb([0.5, 0.5, 0.25], 1., 1.), midtones);
        let compressed = o.display_rgb([10., 5., 2.5], 1., 1.);
        assert_eq!(compressed, [compressed[0]; 3]);
        assert!(compressed[0] < highlights[0]);
    }

    #[test]
    fn imager_response_and_pixel_effects_match_across_film_views() {
        use crate::{denoise::Rect, viewport::CameraResponse};

        let size = [17, 17];
        let pixel = FilmPixel {
            beauty: [0.2, 0.2, 0.2, 1.],
            ..FilmPixel::default()
        };
        let film = Film::from_accumulation(size, 1, vec![pixel; size[0] * size[1]]);
        let mut o = options();
        let baseline = film.image(&o);
        o.camera_response = CameraResponse::Gamma18;
        assert!(film.image(&o).pixels[0].r() < baseline.pixels[0].r());
        o.camera_response = CameraResponse::Srgb;

        o.dither = true;
        let dithered = film.image(&o);
        assert!(
            dithered
                .pixels
                .iter()
                .any(|pixel| *pixel != baseline.pixels[0])
        );
        assert!(
            dithered.pixels.iter().all(|pixel| {
                pixel.r().abs_diff(baseline.pixels[0].r()) <= 1 && pixel.a() == 255
            })
        );

        o.vignette = 0.8;
        let vignetted = film.image(&o);
        let center = 8 * size[0] + 8;
        assert_eq!(vignetted.pixels[center], dithered.pixels[center]);
        assert!(vignetted.pixels[0].r() < vignetted.pixels[center].r());
        let rect = Rect {
            x: 3,
            y: 10,
            width: 2,
            height: 2,
        };
        let indices = [173, 174, 190, 191];
        let expected = indices.map(|i| vignetted.pixels[i]);
        let tile = Film::from_tile(size, rect, 1, vec![pixel; 4]);
        assert_eq!(tile.image(&o).pixels, expected);
        let preview = film.image_from([2, 2], indices.map(|i| (i, pixel.beauty)), &o);
        assert_eq!(preview.pixels, expected);
    }

    #[test]
    fn panorama_stereo_and_shutter_generate_expected_camera_rays() {
        use crate::viewport::TraceProjection;
        let mut options = options();
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            roll: 0.,
            distance: 4.,
            pan: [0.; 2],
            target: [0.; 3],
        };
        let size = [200, 100];
        options.camera_optics.projection = TraceProjection::Panorama;
        let panorama = CameraFrame::new(&camera, &options, size);
        assert!(
            dot(
                panorama.ray(0., 50.).direction,
                panorama.ray(200., 50.).direction
            ) > 0.9999
        );
        assert!(panorama.ray(100., 0.).direction[1] > 0.9999);
        assert!(panorama.ray(100., 50.).direction[2] < -0.9999);

        options.camera_optics.projection = TraceProjection::Stereo;
        options.camera_optics.eye_separation = 0.2;
        options.camera_optics.convergence = 4.;
        let stereo = CameraFrame::new(&camera, &options, size);
        for x in [50., 150.] {
            let ray = stereo.ray(x, 50.);
            assert!((ray.origin[0].abs() - 0.1).abs() < 1e-6);
            let convergence = add(ray.origin, mul(ray.direction, -4. / ray.direction[2]));
            assert!(dot(convergence, convergence) < 1e-10);
        }

        options.camera_optics.projection = TraceProjection::Standard;
        let start = Camera {
            pan: [2., 0.],
            target: [1., -2., 3.],
            ..camera
        };
        options.camera_optics.shutter = Some((start, [0.25, 0.25]));
        let motion = CameraFrame::new(&camera, &options, size);
        let moved = motion.sample_ray(100., 50., &mut Rng::new(0, 0));
        assert!((moved.origin[0] + 0.75).abs() < 1e-6);
        assert!((moved.origin[1] + 1.5).abs() < 1e-6);
        assert!((moved.origin[2] - 6.25).abs() < 1e-6);
    }

    #[test]
    fn camera_pan_and_orthographic_projection_match_navigation() {
        let mut o = options();
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            roll: 0.,
            distance: 4.,
            pan: [0.5, -0.25],
            target: [1., 2., -3.],
        };
        let f = CameraFrame::new(&camera, &o, [100, 100]);
        let ray = f.ray(50., 50.);
        assert_eq!(ray.origin, [0.5, 2.25, 1.]);
        assert_eq!(ray.direction, [0., 0., -1.]);
        o.ortho = true;
        let f = CameraFrame::new(&camera, &o, [100, 100]);
        let ray = f.ray(65., 50.);
        assert!((ray.origin[0] - 0.9).abs() < 1e-6);
        assert_eq!(ray.direction, [0., 0., -1.]);
    }
}
