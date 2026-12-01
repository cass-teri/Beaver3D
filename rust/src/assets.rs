//! Cached, linear-light texture sampling. The JSON remains authoritative for interchange.
use crate::document::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{DynamicImage, ImageReader};
use serde_json::{Value, json};
use std::{collections::HashMap, io::Cursor, path::Path, sync::Arc};

pub const SURFACE_MAPS: [(&str, &str, V3); 42] = [
    ("base_color", "Base color", [0.8; 3]),
    ("base_metalness", "Metallic", [0.; 3]),
    ("specular_roughness", "Roughness", [0.3; 3]),
    ("geometry_normal", "Normal", [0., 0., 1.]),
    ("geometry_opacity", "Opacity", [1.; 3]),
    ("base_weight", "Base weight", [1.; 3]),
    ("specular_weight", "Specular weight", [1.; 3]),
    ("specular_color", "Specular color", [1.; 3]),
    ("specular_ior", "Specular IOR", [1.5; 3]),
    ("emission_color", "Emission color", [1.; 3]),
    ("emission_luminance", "Emission luminance", [0.; 3]),
    ("transmission_weight", "Transmission", [0.; 3]),
    ("transmission_color", "Transmission color", [1.; 3]),
    ("transmission_depth", "Absorption depth", [0.; 3]),
    ("coat_weight", "Coat", [0.; 3]),
    ("coat_roughness", "Coat roughness", [0.; 3]),
    ("coat_ior", "Coat IOR", [1.6; 3]),
    ("coat_color", "Coat color", [1.; 3]),
    ("fuzz_weight", "Fuzz", [0.; 3]),
    ("fuzz_color", "Fuzz color", [1.; 3]),
    ("fuzz_roughness", "Fuzz roughness", [0.5; 3]),
    ("subsurface_weight", "Subsurface weight", [0.; 3]),
    ("subsurface_color", "Subsurface color", [0.8; 3]),
    ("subsurface_radius", "Subsurface radius", [1.; 3]),
    (
        "subsurface_radius_scale",
        "Subsurface RGB radius scale",
        [1., 0.5, 0.25],
    ),
    (
        "specular_roughness_anisotropy",
        "Specular anisotropy",
        [0.; 3],
    ),
    ("base_diffuse_roughness", "Diffuse roughness", [0.; 3]),
    ("coat_roughness_anisotropy", "Coat anisotropy", [0.; 3]),
    ("coat_darkening", "Coat darkening", [1.; 3]),
    ("thin_film_weight", "Thin film weight", [0.; 3]),
    ("thin_film_thickness", "Thin film thickness", [0.5; 3]),
    ("thin_film_ior", "Thin film IOR", [1.4; 3]),
    ("transmission_dispersion_scale", "Dispersion scale", [0.; 3]),
    (
        "transmission_dispersion_abbe_number",
        "Dispersion Abbe number",
        [20.; 3],
    ),
    (
        "subsurface_scatter_anisotropy",
        "Subsurface anisotropy",
        [0.; 3],
    ),
    ("transmission_scatter", "Transmission scatter", [0.; 3]),
    (
        "transmission_scatter_anisotropy",
        "Transmission scatter anisotropy",
        [0.; 3],
    ),
    ("geometry_tangent", "Surface tangent", [1., 0., 0.]),
    ("geometry_coat_normal", "Coat normal", [0., 0., 1.]),
    ("geometry_coat_tangent", "Coat tangent", [1., 0., 0.]),
    (
        crate::shader_presets::PAINT_SPECULAR_MASK,
        "Painted specular mask",
        [1.; 3],
    ),
    (
        crate::shader_presets::PAINT_RIM_MASK,
        "Painted rim mask",
        [1.; 3],
    ),
];
/// Rendered OpenPBR inputs that take no texture.
pub const CONSTANT_INPUTS: [(&str, &str, V3); 1] =
    [("geometry_thin_walled", "Thin walled (1 or 0)", [0.; 3])];

/// Fitted filmic display curve, applied after exposure; raw radiance stays linear.
pub fn filmic(v: f32) -> f32 {
    if !v.is_finite() {
        return if v.is_nan() || v < 0. { 0. } else { 1. };
    }
    let x = v.clamp(0., 1e10);
    ((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)).clamp(0., 1.)
}
pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

// Some TIFF decoders reconstruct RGB horizontal prediction using three samples
// even when a fourth, unspecified sample is stored. Mark that sample as alpha
// for decoding, then discard it. This changes only a private byte copy.
fn tiff_unspecified_sample(data: &[u8]) -> Option<Vec<u8>> {
    let little = match data.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let short = |at: usize| -> Option<u16> {
        let v: [u8; 2] = data.get(at..at + 2)?.try_into().ok()?;
        Some(if little {
            u16::from_le_bytes(v)
        } else {
            u16::from_be_bytes(v)
        })
    };
    let long = |at: usize| -> Option<u32> {
        let v: [u8; 4] = data.get(at..at + 4)?.try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(v)
        } else {
            u32::from_be_bytes(v)
        })
    };
    if short(2)? != 42 {
        return None;
    }
    let ifd = long(4)? as usize;
    let count = short(ifd)? as usize;
    let mut rgb = false;
    let mut four = false;
    let mut extra = None;
    for index in 0..count {
        let at = ifd.checked_add(2)?.checked_add(index.checked_mul(12)?)?;
        let tag = short(at)?;
        if short(at + 2)? != 3 || long(at + 4)? != 1 {
            continue;
        }
        let value = short(at + 8)?;
        match tag {
            262 => rgb = value == 2,
            277 => four = value == 4,
            338 if value == 0 => extra = Some(at + 8),
            _ => {}
        }
    }
    if !rgb || !four {
        return None;
    }
    let at = extra?;
    let mut copy = data.to_vec();
    copy[at..at + 2].copy_from_slice(&if little {
        2u16.to_le_bytes()
    } else {
        2u16.to_be_bytes()
    });
    Some(copy)
}

pub fn decode_image(data: &[u8]) -> Result<DynamicImage, String> {
    let normalized = tiff_unspecified_sample(data);
    let mut reader = ImageReader::new(Cursor::new(normalized.as_deref().unwrap_or(data)))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|e| e.to_string())?;
    if normalized.is_some() {
        let mut rgba = decoded.to_rgba32f();
        for pixel in rgba.pixels_mut() {
            pixel[3] = 1.;
        }
        Ok(DynamicImage::ImageRgba32F(rgba))
    } else {
        Ok(decoded)
    }
}

/// Largest edge kept for 8-bit material textures, such as UDIM atlases. They are
/// stored as 4-byte texels, so a 16384 x 4096 atlas costs what a 4096 x 4096
/// float texture did.
pub(crate) const COMPACT_TEXTURE_LIMIT: u32 = 16384;
/// Largest edge kept for float material textures (16 bytes per texel).
const FLOAT_TEXTURE_LIMIT: u32 = 4096;

static SRGB_DECODE: std::sync::LazyLock<[f32; 256]> =
    std::sync::LazyLock::new(|| std::array::from_fn(|i| srgb_to_linear(i as f32 / 255.)));
static UNIT_DECODE: std::sync::LazyLock<[f32; 256]> =
    std::sync::LazyLock::new(|| std::array::from_fn(|i| i as f32 / 255.));

/// 8-bit texels decoded through the exact values the float path computes for
/// 8-bit sources (`value / 255`, then the sRGB transfer for colour channels).
#[derive(Clone)]
pub(crate) struct CompactTexels {
    texels: Vec<[u8; 4]>,
    color: &'static [f32; 256],
}
impl CompactTexels {
    #[inline]
    fn decode(&self, [r, g, b, a]: [u8; 4]) -> [f32; 4] {
        let unit: &[f32; 256] = &UNIT_DECODE;
        [
            self.color[r as usize],
            self.color[g as usize],
            self.color[b as usize],
            unit[a as usize],
        ]
    }
    fn encode(table: &[f32; 256], value: f32) -> u8 {
        let index = table.partition_point(|entry| *entry < value).min(255);
        if index > 0 && value - table[index - 1] <= table[index] - value {
            index as u8 - 1
        } else {
            index as u8
        }
    }
}

#[derive(Clone)]
pub struct ImageMap {
    pub(crate) width: usize,
    pub(crate) height: usize,
    /// Linear float texels; empty when `compact` holds the image.
    pub(crate) pixels: Vec<[f32; 4]>,
    pub(crate) compact: Option<CompactTexels>,
}
impl ImageMap {
    /// Material texture: 8-bit sources stay 8-bit (4 bytes per texel) unless a
    /// colour matrix or premultiplication must be applied in float.
    pub(crate) fn from_texture(image: DynamicImage, srgb: bool, float_ops: bool) -> Self {
        let eight_bit = matches!(
            image,
            DynamicImage::ImageLuma8(_)
                | DynamicImage::ImageLumaA8(_)
                | DynamicImage::ImageRgb8(_)
                | DynamicImage::ImageRgba8(_)
        );
        if !eight_bit || float_ops {
            return Self::from_image(image, srgb, FLOAT_TEXTURE_LIMIT);
        }
        let limit = COMPACT_TEXTURE_LIMIT;
        let image = if image.width() > limit || image.height() > limit {
            image.resize(limit, limit, image::imageops::FilterType::Triangle)
        } else {
            image
        };
        let rgba = image.to_rgba8();
        Self {
            width: rgba.width() as usize,
            height: rgba.height() as usize,
            pixels: Vec::new(),
            compact: Some(CompactTexels {
                texels: rgba.pixels().map(|p| p.0).collect(),
                color: if srgb { &SRGB_DECODE } else { &UNIT_DECODE },
            }),
        }
    }
    pub(crate) fn texel_count(&self) -> usize {
        self.compact
            .as_ref()
            .map_or(self.pixels.len(), |compact| compact.texels.len())
    }
    /// Original bytes and their colour transfer, for lossless compact GPU upload.
    pub(crate) fn compact_texels(&self) -> Option<(&[[u8; 4]], bool)> {
        self.compact.as_ref().map(|compact| {
            (
                compact.texels.as_slice(),
                std::ptr::eq(compact.color, &*SRGB_DECODE),
            )
        })
    }
    #[inline]
    pub(crate) fn texel(&self, index: usize) -> [f32; 4] {
        match &self.compact {
            None => self.pixels[index],
            Some(compact) => compact.decode(compact.texels[index]),
        }
    }
    /// Linear texels for a contiguous range, decoding compact storage on demand.
    #[cfg(test)]
    pub(crate) fn texels(&self, range: std::ops::Range<usize>) -> std::borrow::Cow<'_, [[f32; 4]]> {
        match &self.compact {
            None => std::borrow::Cow::Borrowed(&self.pixels[range]),
            Some(compact) => std::borrow::Cow::Owned(
                compact.texels[range]
                    .iter()
                    .map(|texel| compact.decode(*texel))
                    .collect(),
            ),
        }
    }
    pub(crate) fn decode_color(data: &[u8]) -> Result<Self, String> {
        let image = decode_image(data)?;
        let srgb = !matches!(
            image,
            DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_)
        );
        Ok(Self::from_image(image, srgb, 2048))
    }

    pub(crate) fn sample_direction(&self, direction: V3, rotation: f32) -> V3 {
        let [r, g, b, _] = self.sample(spherical(direction, rotation), false);
        [r, g, b]
    }

    fn from_image(image: DynamicImage, srgb: bool, max_size: u32) -> Self {
        let image = if image.width() > max_size || image.height() > max_size {
            match &image {
                // The image crate clamps resized float channels to 0..1, which
                // would remove an HDRI's sun.
                DynamicImage::ImageRgb32F(buffer) => {
                    shrink_float(buffer.as_raw(), 3, buffer.dimensions(), max_size)
                }
                DynamicImage::ImageRgba32F(buffer) => {
                    shrink_float(buffer.as_raw(), 4, buffer.dimensions(), max_size)
                }
                _ => image.resize(max_size, max_size, image::imageops::FilterType::Triangle),
            }
        } else {
            image
        };
        let rgba = image.to_rgba32f();
        Self {
            width: rgba.width() as usize,
            height: rgba.height() as usize,
            pixels: rgba
                .pixels()
                .map(|p| {
                    std::array::from_fn(|i| {
                        let value = if p[i].is_finite() { p[i].max(0.) } else { 0. };
                        if srgb && i < 3 {
                            srgb_to_linear(value)
                        } else {
                            value
                        }
                    })
                })
                .collect(),
            compact: None,
        }
    }
    pub(crate) fn scaled_dimensions(&self, scale: f64) -> [usize; 2] {
        [self.width, self.height].map(|edge| (edge as f64 * scale).floor().max(1.) as usize)
    }
    pub(crate) fn resized(&self, scale: f64) -> Self {
        let [width, height] = self.scaled_dimensions(scale);
        let sample = |i: usize| {
            self.sample(
                [
                    ((i % width) as f32 + 0.5) / width as f32,
                    ((i / width) as f32 + 0.5) / height as f32,
                ],
                false,
            )
        };
        if let Some(compact) = &self.compact {
            // Stay compact: a GPU budget fit must not expand an atlas fourfold.
            let unit: &[f32; 256] = &UNIT_DECODE;
            let texels = (0..width * height)
                .map(|i| {
                    let [r, g, b, a] = sample(i);
                    [
                        CompactTexels::encode(compact.color, r),
                        CompactTexels::encode(compact.color, g),
                        CompactTexels::encode(compact.color, b),
                        CompactTexels::encode(unit, a),
                    ]
                })
                .collect();
            return Self {
                width,
                height,
                pixels: Vec::new(),
                compact: Some(CompactTexels {
                    texels,
                    color: compact.color,
                }),
            };
        }
        Self {
            width,
            height,
            pixels: (0..width * height).map(sample).collect(),
            compact: None,
        }
    }
    fn pixel(&self, x: isize, y: isize, wrap_v: bool) -> [f32; 4] {
        let x = x.rem_euclid(self.width as isize) as usize;
        let y = if wrap_v {
            y.rem_euclid(self.height as isize) as usize
        } else {
            y.clamp(0, self.height as isize - 1) as usize
        };
        self.texel(y * self.width + x)
    }
    /// UV here uses image origin at top left. Material bindings flip V before calling.
    fn sample(&self, uv: [f32; 2], wrap_v: bool) -> [f32; 4] {
        let x = uv[0].rem_euclid(1.) * self.width as f32 - 0.5;
        let y = (if wrap_v {
            uv[1].rem_euclid(1.)
        } else {
            uv[1].clamp(0., 1.)
        }) * self.height as f32
            - 0.5;
        let tx = x - x.floor();
        let ty = y - y.floor();
        let a = self.pixel(x.floor() as isize, y.floor() as isize, wrap_v);
        let b = self.pixel(x.floor() as isize + 1, y.floor() as isize, wrap_v);
        let c = self.pixel(x.floor() as isize, y.floor() as isize + 1, wrap_v);
        let d = self.pixel(x.floor() as isize + 1, y.floor() as isize + 1, wrap_v);
        std::array::from_fn(|i| {
            (a[i] * (1. - tx) + b[i] * tx) * (1. - ty) + (c[i] * (1. - tx) + d[i] * tx) * ty
        })
    }
    fn downsample(&self) -> Self {
        let width = (self.width / 2).max(1);
        let height = (self.height / 2).max(1);
        let pixels = (0..height)
            .flat_map(|y| {
                (0..width).map(move |x| {
                    let samples = [
                        self.pixel((x * 2) as isize, (y * 2) as isize, false),
                        self.pixel((x * 2 + 1) as isize, (y * 2) as isize, false),
                        self.pixel((x * 2) as isize, (y * 2 + 1) as isize, false),
                        self.pixel((x * 2 + 1) as isize, (y * 2 + 1) as isize, false),
                    ];
                    std::array::from_fn(|i| samples.iter().map(|p| p[i]).sum::<f32>() * 0.25)
                })
            })
            .collect();
        Self {
            width,
            height,
            pixels,
            compact: None,
        }
    }
}

/// Fit float texels with `channels` per texel within `max_size`, keeping the
/// aspect ratio as `DynamicImage::resize` does, without clamping to 0..1.
fn shrink_float(raw: &[f32], channels: usize, size: (u32, u32), max_size: u32) -> DynamicImage {
    let [width, height] = [size.0, size.1].map(|edge| edge as usize);
    let ratio = f64::from(max_size) / width.max(height) as f64;
    let size = [width, height].map(|edge| ((edge as f64 * ratio).round() as usize).max(1));
    let pixels = tent_resample(
        [width, height],
        |i| {
            std::array::from_fn(|c| {
                let value = if c < channels {
                    raw[i * channels + c]
                } else {
                    1.
                };
                if value.is_finite() { value.max(0.) } else { 0. }
            })
        },
        size,
    );
    DynamicImage::ImageRgba32F(
        image::ImageBuffer::from_raw(size[0] as u32, size[1] as u32, pixels.concat()).unwrap(),
    )
}

/// Resample float texels with a tent filter, as `FilterType::Triangle` does,
/// but without its clamp. Rows are filtered first, so the only intermediate is
/// the source width by the new height.
fn tent_resample(
    [width, height]: [usize; 2],
    texel: impl Fn(usize) -> [f32; 4],
    [new_width, new_height]: [usize; 2],
) -> Vec<[f32; 4]> {
    let mut rows = vec![[0.; 4]; width * new_height];
    for (y, (start, weights)) in tent_weights(height, new_height).into_iter().enumerate() {
        let row = &mut rows[y * width..][..width];
        for (k, weight) in weights.into_iter().enumerate() {
            let source = (start + k) * width;
            for (x, sum) in row.iter_mut().enumerate() {
                let p = texel(source + x);
                for c in 0..4 {
                    sum[c] += p[c] * weight;
                }
            }
        }
    }
    let columns = tent_weights(width, new_width);
    (0..new_width * new_height)
        .map(|i| {
            let (start, weights) = &columns[i % new_width];
            let row = &rows[i / new_width * width + start..];
            let mut sum = [0.; 4];
            for (p, weight) in row.iter().zip(weights) {
                for c in 0..4 {
                    sum[c] += p[c] * weight;
                }
            }
            sum
        })
        .collect()
}

/// First source texel and normalized tent weights for each of `to` texels
/// resampled from `from`, matching the image crate's triangle filter.
fn tent_weights(from: usize, to: usize) -> Vec<(usize, Vec<f32>)> {
    let ratio = from as f32 / to as f32;
    let support = ratio.max(1.);
    (0..to)
        .map(|i| {
            let center = (i as f32 + 0.5) * ratio;
            let start = ((center - support).floor().max(0.) as usize).min(from - 1);
            let end = ((center + support).ceil() as usize).clamp(start + 1, from);
            let mut weights: Vec<f32> = (start..end)
                .map(|j| (1. - ((j as f32 + 0.5 - center) / support).abs()).max(0.))
                .collect();
            let sum: f32 = weights.iter().sum();
            for weight in &mut weights {
                *weight /= sum;
            }
            (start, weights)
        })
        .collect()
}

#[derive(Clone)]
pub struct TextureBinding {
    image: Arc<ImageMap>,
    channel: usize,
    scale: [f32; 2],
    offset: [f32; 2],
    pub(crate) texcoord: usize,
    clamp_edges: bool,
    premultiplied: bool,
}
impl TextureBinding {
    pub(crate) fn peak(&self) -> f32 {
        (0..self.image.texel_count())
            .map(|i| self.image.texel(i))
            .map(|p| {
                if self.channel < 4 {
                    p[self.channel]
                } else {
                    p[0].max(p[1]).max(p[2])
                }
            })
            .fold(0., f32::max)
    }

    pub(crate) fn gpu_binding(&self) -> (&Arc<ImageMap>, u32, [f32; 4]) {
        (
            &self.image,
            self.channel as u32
                | ((self.texcoord as u32) << 8)
                | (u32::from(self.clamp_edges) << 9)
                | (u32::from(self.premultiplied) << 10),
            [self.scale[0], self.scale[1], self.offset[0], self.offset[1]],
        )
    }
    pub fn sample(&self, uv0: [f32; 2], uv1: [f32; 2]) -> V3 {
        let uv = if self.texcoord == 1 { uv1 } else { uv0 };
        let [u, v] = std::array::from_fn(|i| uv[i] * self.scale[i] + self.offset[i]);
        let mut st = [u, 1. - v];
        if self.clamp_edges {
            for (value, size) in st.iter_mut().zip([self.image.width, self.image.height]) {
                let edge = 0.5 / size as f32;
                *value = value.clamp(edge, 1. - edge);
            }
        }
        let p = self.image.sample(st, true);
        let alpha = if self.premultiplied && self.channel != 3 {
            p[3].max(1e-10)
        } else {
            1.
        };
        if self.channel == 4 {
            [p[0] / alpha, p[1] / alpha, p[2] / alpha]
        } else {
            [p[self.channel] / alpha; 3]
        }
    }
}
#[derive(Clone, Default)]
pub struct MaterialMaps {
    maps: HashMap<String, TextureBinding>,
}
impl MaterialMaps {
    #[cfg(test)]
    pub fn resolve(
        &self,
        material: &Value,
        key: &str,
        default: V3,
        uv0: [f32; 2],
        uv1: [f32; 2],
    ) -> V3 {
        let value = input(material, key, default);
        if let Some(map) = self.maps.get(key) {
            let tex = map.sample(uv0, uv1);
            std::array::from_fn(|i| value[i] * tex[i])
        } else {
            value
        }
    }
    pub fn get(&self, key: &str) -> Option<&TextureBinding> {
        self.maps.get(key)
    }
    pub fn update_settings(&mut self, material: &Value, key: &str) {
        if let Some(map) = self.maps.get_mut(key) {
            let texture = &material["inputs"][key]["texture"];
            map.channel = texture["channel"].as_u64().unwrap_or(4).min(4) as usize;
            map.texcoord = texture["texcoord"].as_u64().unwrap_or(0).min(1) as usize;
            map.scale = std::array::from_fn(|i| texture["scale"][i].as_f64().unwrap_or(1.) as f32);
            map.offset =
                std::array::from_fn(|i| texture["offset"][i].as_f64().unwrap_or(0.) as f32);
        }
        if key == "base_color"
            && crate::plates::is_plate(material)
            && material["inputs"]["geometry_opacity"]["texture"].is_null()
            && let Some(mut alpha) = self.get(key).cloned()
        {
            alpha.channel = 3;
            self.maps.insert("geometry_opacity".into(), alpha);
        }
    }
    pub fn normal_uv_set(&self) -> usize {
        self.maps.get("geometry_normal").map_or(0, |m| m.texcoord)
    }
}

pub struct Environment {
    pub(crate) sampling: crate::environment_sampling::Distribution,
    levels: Vec<ImageMap>,
    irradiance: ImageMap,
}
fn direction(uv: [f32; 2]) -> V3 {
    let phi = (uv[0] - 0.5) * std::f32::consts::TAU;
    let theta = uv[1] * std::f32::consts::PI;
    [
        theta.sin() * phi.cos(),
        theta.cos(),
        theta.sin() * phi.sin(),
    ]
}
fn spherical(d: V3, rotation: f32) -> [f32; 2] {
    [
        (d[2].atan2(d[0]) + rotation) / std::f32::consts::TAU + 0.5,
        d[1].clamp(-1., 1.).acos() / std::f32::consts::PI,
    ]
}
impl Environment {
    pub fn decode(data: &[u8]) -> Result<Self, String> {
        Ok(Self::from_image(decode_image(data)?))
    }
    /// A sky of constant linear `radiance` in every direction.
    #[cfg(test)]
    pub(crate) fn uniform(radiance: V3) -> Self {
        Self::linear(image::ImageBuffer::from_pixel(8, 4, image::Rgb(radiance)))
    }
    /// A sky from a linear lat-long image.
    #[cfg(test)]
    pub(crate) fn linear(image: image::Rgb32FImage) -> Self {
        Self::from_image(DynamicImage::ImageRgb32F(image))
    }
    fn from_image(image: DynamicImage) -> Self {
        let linear = matches!(
            image,
            DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_)
        );
        let base = ImageMap::from_image(image, !linear, 2048);
        let mut levels = vec![base];
        while levels.last().unwrap().width > 1 || levels.last().unwrap().height > 1 {
            levels.push(levels.last().unwrap().downsample());
        }
        // Cosine-weighted integral over a 64 x 32 grid of directions, each lit by
        // the first mip level that fits the grid: result is irradiance / pi. Mip
        // levels average texels, so a sun much smaller than a grid cell keeps its
        // power, which point samples of the full image would usually miss.
        let [grid_width, grid_height] = [64, 32];
        let level = levels
            .iter()
            .find(|level| level.width <= grid_width && level.height <= grid_height)
            .unwrap();
        let cells: Vec<(V3, V3, f32)> = (0..grid_width * grid_height)
            .map(|i| {
                let (x, y) = (i % grid_width, i / grid_width);
                let uv = [
                    (x as f32 + 0.5) / grid_width as f32,
                    (y as f32 + 0.5) / grid_height as f32,
                ];
                let row = |y: usize| (std::f32::consts::PI * y as f32 / grid_height as f32).cos();
                let area = std::f32::consts::TAU / grid_width as f32 * (row(y) - row(y + 1));
                let p = level.texel(
                    (uv[1] * level.height as f32) as usize * level.width
                        + (uv[0] * level.width as f32) as usize,
                );
                (direction(uv), [p[0] * area, p[1] * area, p[2] * area], area)
            })
            .collect();
        let irradiance = ImageMap {
            width: 32,
            height: 16,
            pixels: (0..512)
                .map(|i| {
                    let n =
                        direction([((i % 32) as f32 + 0.5) / 32., ((i / 32) as f32 + 0.5) / 16.]);
                    let mut sum = [0.; 3];
                    let mut weight = 0.;
                    for (d, power, area) in &cells {
                        let cosine = dot(n, *d);
                        if cosine > 0. {
                            sum = add(sum, mul(*power, cosine));
                            weight += area * cosine;
                        }
                    }
                    // Dividing by the grid's own cosine integral, about pi,
                    // keeps a uniform sky's radiance exact.
                    let [r, g, b] = mul(sum, 1. / weight);
                    [r, g, b, 1.]
                })
                .collect(),
            compact: None,
        };
        let sampling = crate::environment_sampling::Distribution::new(&levels[0]);
        Self {
            sampling,
            levels,
            irradiance,
        }
    }
    pub(crate) fn source(&self) -> &ImageMap {
        &self.levels[0]
    }
    pub fn radiance(&self, d: V3, rough: f32, rotation: f32) -> V3 {
        let level = rough.clamp(0., 1.) * (self.levels.len() - 1) as f32;
        let a = level.floor() as usize;
        let b = (a + 1).min(self.levels.len() - 1);
        let t = level - a as f32;
        let uv = spherical(unit(d), rotation);
        let p = self.levels[a].sample(uv, false);
        let q = self.levels[b].sample(uv, false);
        std::array::from_fn(|i| p[i] * (1. - t) + q[i] * t)
    }
    pub fn diffuse(&self, n: V3, rotation: f32) -> V3 {
        let p = self.irradiance.sample(spherical(unit(n), rotation), false);
        [p[0], p[1], p[2]]
    }
}
#[derive(Clone, Default)]
pub struct SceneAssets {
    pub materials: Vec<MaterialMaps>,
    pub environment: Option<Arc<Environment>>,
    pub warnings: Vec<String>,
}
impl SceneAssets {
    pub fn new(doc: &Document) -> Self {
        let mut result = Self::default();
        let mut images: HashMap<(String, bool, bool, String), Arc<ImageMap>> = HashMap::new();
        for material in &doc.materials {
            let mut maps = MaterialMaps::default();
            for (key, _, _) in SURFACE_MAPS {
                let texture = &material["inputs"][key]["texture"];
                if texture.is_null() {
                    continue;
                }
                let parsed = (|| -> Result<TextureBinding, String> {
                    let encoded = texture["data"]
                        .as_str()
                        .ok_or("Missing embedded image data")?;
                    let srgb = texture["colorSpace"].as_str() == Some("sRGB");
                    let premultiplied = crate::plates::is_plate(material) && key == "base_color";
                    let matrix_key = texture["colorMatrix"].to_string();
                    let cache_key = (encoded.to_owned(), srgb, premultiplied, matrix_key);
                    let image = if let Some(image) = images.get(&cache_key) {
                        image.clone()
                    } else {
                        let data = STANDARD.decode(encoded).map_err(|e| e.to_string())?;
                        let float_ops = premultiplied || texture["colorMatrix"].is_array();
                        let mut image =
                            ImageMap::from_texture(decode_image(&data)?, srgb, float_ops);
                        if let Some(rows) = texture["colorMatrix"].as_array() {
                            if rows.len() != 3
                                || rows.iter().any(|row| {
                                    row.as_array().is_none_or(|r| {
                                        r.len() != 3
                                            || r.iter()
                                                .any(|v| v.as_f64().is_none_or(|x| !x.is_finite()))
                                    })
                                })
                            {
                                return Err("Invalid input color-space matrix".into());
                            }
                            let matrix: [[f32; 3]; 3] = std::array::from_fn(|i| {
                                std::array::from_fn(|j| rows[i][j].as_f64().unwrap() as f32)
                            });
                            for pixel in &mut image.pixels {
                                let rgb = [pixel[0], pixel[1], pixel[2]];
                                for i in 0..3 {
                                    pixel[i] = dot(matrix[i], rgb);
                                }
                            }
                        }
                        if premultiplied {
                            for [r, g, b, alpha] in &mut image.pixels {
                                *r *= *alpha;
                                *g *= *alpha;
                                *b *= *alpha;
                            }
                        }
                        let image = Arc::new(image);
                        images.insert(cache_key, image.clone());
                        image
                    };
                    let channel = texture["channel"].as_u64().unwrap_or(4) as usize;
                    let texcoord = texture["texcoord"].as_u64().unwrap_or(0) as usize;
                    if channel > 4 || texcoord > 1 {
                        return Err("Unsupported texture channel or UV set".into());
                    }
                    let scale =
                        std::array::from_fn(|i| texture["scale"][i].as_f64().unwrap_or(1.) as f32);
                    let offset =
                        std::array::from_fn(|i| texture["offset"][i].as_f64().unwrap_or(0.) as f32);
                    if !scale.iter().chain(offset.iter()).all(|v| v.is_finite()) {
                        return Err("Invalid UV transform".into());
                    }
                    Ok(TextureBinding {
                        clamp_edges: crate::plates::is_plate(material),
                        premultiplied,
                        image,
                        channel,
                        scale,
                        offset,
                        texcoord,
                    })
                })();
                match parsed {
                    Ok(map) => {
                        maps.maps.insert(key.into(), map);
                    }
                    Err(e) => result.warnings.push(format!(
                        "{} / {key}: {e}",
                        material["name"].as_str().unwrap_or("Material")
                    )),
                }
            }
            if crate::plates::is_plate(material)
                && maps.get("geometry_opacity").is_none()
                && let Some(mut alpha) = maps.get("base_color").cloned()
            {
                alpha.channel = 3;
                maps.maps.insert("geometry_opacity".into(), alpha);
            }
            result.materials.push(maps);
        }
        if let Some(file) = &doc.environment {
            match Environment::decode(&file.data) {
                Ok(env) => result.environment = Some(Arc::new(env)),
                Err(e) => result.warnings.push(format!(
                    "{}: {e}. Original file is retained for saving.",
                    file.filename
                )),
            }
        }
        result
    }
}

pub fn attach_texture(material: &mut Value, key: &str, path: &Path) -> Result<(), String> {
    attach_texture_with_dimensions(material, key, path).map(|_| ())
}

pub(crate) fn attach_texture_with_dimensions(
    material: &mut Value,
    key: &str,
    path: &Path,
) -> Result<[u32; 2], String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let image = decode_image(&data)?;
    let size = [image.width(), image.height()];
    let color = matches!(
        key,
        "base_color" | "specular_color" | "emission_color" | "subsurface_color"
    );
    let rgb = color || key == "subsurface_radius_scale";
    material["inputs"][key] = json!({"value":[1.,1.,1.],"texture":{
        "data":STANDARD.encode(data),"filename":path.file_name().unwrap_or_default().to_string_lossy(),
        "channel":if rgb || matches!(key, "geometry_normal" | "geometry_coat_normal" | "geometry_tangent" | "geometry_coat_tangent") {4}else{0},"colorSpace":if color{"sRGB"}else{"linear"},"scale":[1.,1.],"offset":[0.,0.],"texcoord":0
    }});
    Ok(size)
}

/// Procedural studio lighting stored as a Radiance HDR file for portable projects.
pub fn studio_environment() -> Result<EnvironmentFile, String> {
    let width = 512;
    let height = 256;
    let key = unit([1., 0.7, 0.4]);
    let fill = unit([-0.8, 0.25, -0.4]);
    let pixels: Vec<image::Rgb<f32>> = (0..height)
        .flat_map(|y| {
            (0..width).map(move |x| {
                let d = direction([
                    (x as f32 + 0.5) / width as f32,
                    (y as f32 + 0.5) / height as f32,
                ]);
                let softbox = dot(d, key).max(0.).powf(100.) * 18.;
                let fill = dot(d, fill).max(0.).powf(45.) * 3.;
                image::Rgb(std::array::from_fn(|i| {
                    [0.06, 0.075, 0.1][i] * (0.65 + d[1].max(0.))
                        + softbox * [1., 0.92, 0.8][i]
                        + fill * [0.72, 0.84, 1.][i]
                }))
            })
        })
        .collect();
    let mut data = Vec::new();
    image::codecs::hdr::HdrEncoder::new(&mut data)
        .encode(&pixels, width, height)
        .map_err(|e| e.to_string())?;
    Ok(EnvironmentFile {
        filename: "Environment.hdr".into(),
        data,
    })
}

/// A portable UV diagnostic that exercises the same PNG path as imported textures.
pub fn checker_input() -> Result<Value, String> {
    let image = image::RgbaImage::from_fn(128, 128, |x, y| {
        let color = if ((x / 16) + (y / 16)) % 2 == 0 {
            [218, 165, 103, 255]
        } else {
            [42, 54, 65, 255]
        };
        image::Rgba(color)
    });
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(
        json!({"value":[1.,1.,1.],"texture":{"data":STANDARD.encode(bytes.into_inner()),"filename":"UV Checker.png","channel":4,"colorSpace":"sRGB","scale":[1.,1.],"offset":[0.,0.],"texcoord":0}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn test_image() -> ImageMap {
        ImageMap {
            width: 2,
            height: 2,
            pixels: vec![
                [1., 0., 0., 1.],
                [0., 1., 0., 0.5],
                [0., 0., 1., 1.],
                [1., 1., 1., 1.],
            ],
            compact: None,
        }
    }
    #[test]
    fn bilinear_wrap_and_v_flip() {
        let map = TextureBinding {
            clamp_edges: false,
            premultiplied: false,
            image: Arc::new(test_image()),
            channel: 4,
            scale: [1., 1.],
            offset: [0., 0.],
            texcoord: 0,
        };
        assert_eq!(map.sample([0.25, 0.75], [0.; 2]), [1., 0., 0.]);
        assert_eq!(map.sample([1.25, -0.25], [0.; 2]), [1., 0., 0.]);
        assert_eq!(map.sample([0.5, 0.5], [0.; 2]), [0.5, 0.5, 0.5]);
    }
    #[test]
    fn packed_channel_uv1_transform_and_multiplier() {
        let binding = TextureBinding {
            clamp_edges: false,
            premultiplied: false,
            image: Arc::new(test_image()),
            channel: 3,
            scale: [2., 2.],
            offset: [0.25, 0.25],
            texcoord: 1,
        };
        let mut maps = MaterialMaps::default();
        maps.maps.insert("specular_roughness".into(), binding);
        let m = material("test", [1.; 3], 0., 0.8);
        let sampled = maps.resolve(&m, "specular_roughness", [0.; 3], [0.; 2], [0.25, 0.25]);
        assert!((sampled[0] - 0.4).abs() < 1e-6);
    }
    #[test]
    fn compact_texels_match_the_float_path_exactly() {
        let source = image::RgbaImage::from_fn(16, 16, |x, y| {
            image::Rgba([
                (x * 16 + y) as u8,
                (255 - x * 16) as u8,
                (y * 16) as u8,
                (x * y) as u8,
            ])
        });
        for srgb in [true, false] {
            let float = ImageMap::from_image(DynamicImage::ImageRgba8(source.clone()), srgb, 4096);
            let compact =
                ImageMap::from_texture(DynamicImage::ImageRgba8(source.clone()), srgb, false);
            assert!(compact.compact.is_some() && compact.pixels.is_empty());
            assert_eq!(compact.texel_count(), float.pixels.len());
            assert_eq!(
                compact.texels(0..compact.texel_count()).as_ref(),
                float.pixels.as_slice()
            );
            for uv in [[0.1, 0.7], [0.93, 0.02], [0.5, 0.5]] {
                assert_eq!(compact.sample(uv, true), float.sample(uv, true));
            }
        }
        let gray = DynamicImage::ImageLuma8(image::GrayImage::from_pixel(2, 2, image::Luma([64])));
        assert_eq!(
            ImageMap::from_texture(gray.clone(), false, false).texel(3),
            ImageMap::from_image(gray, false, 4096).pixels[3]
        );
    }
    #[test]
    fn eight_bit_textures_keep_atlas_resolution_and_float_ops_stay_float() {
        let wide = DynamicImage::ImageRgb8(image::RgbImage::new(8192, 4));
        let compact = ImageMap::from_texture(wide.clone(), true, false);
        assert_eq!([compact.width, compact.height], [8192, 4]);
        let float = ImageMap::from_texture(wide, true, true);
        assert!(float.compact.is_none());
        assert_eq!(float.width, FLOAT_TEXTURE_LIMIT as usize);
        let sixteen = DynamicImage::ImageRgb16(image::ImageBuffer::new(8, 8));
        assert!(
            ImageMap::from_texture(sixteen, false, false)
                .compact
                .is_none()
        );
    }
    #[test]
    fn compact_resize_stays_compact_and_matches_float_resize() {
        let source = image::RgbImage::from_fn(64, 32, |x, y| {
            image::Rgb([(x * 4) as u8, (y * 8) as u8, 200])
        });
        let float =
            ImageMap::from_image(DynamicImage::ImageRgb8(source.clone()), true, 4096).resized(0.5);
        let compact =
            ImageMap::from_texture(DynamicImage::ImageRgb8(source), true, false).resized(0.5);
        assert!(compact.compact.is_some());
        assert_eq!([compact.width, compact.height], [float.width, float.height]);
        assert_eq!(compact.texel_count(), float.pixels.len());
        for (i, pixel) in float.pixels.iter().enumerate() {
            for (c, (texel, pixel)) in compact.texel(i).iter().zip(pixel).enumerate() {
                // Re-quantised to the nearest 8-bit code of the same transfer curve.
                assert!((texel - pixel).abs() < 0.01, "{i} {c}");
            }
        }
    }
    #[test]
    fn srgb_conversion_is_linear_and_alpha_untouched() {
        assert!((srgb_to_linear(0.5) - 0.21404114).abs() < 1e-6);
        let image = DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([128, 128, 128, 128]),
        ));
        let map = ImageMap::from_image(image, true, 4096);
        assert!((map.pixels[0][0] - 0.21586).abs() < 1e-4);
        assert!((map.pixels[0][3] - 128. / 255.).abs() < 1e-6);
    }
    #[test]
    fn hdr_decode_keeps_values_above_one() {
        let data = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n\x80\x40\x20\x83";
        let env = Environment::decode(data).unwrap();
        assert!((env.radiance([1., 0., 0.], 0., 0.)[0] - 4.).abs() < 1e-5);
        assert!((env.diffuse([0., 1., 0.], 1.)[0] - 4.).abs() < 1e-5);
    }
    #[test]
    fn shrinking_an_hdri_keeps_its_sun() {
        // The image crate clamps resized float channels to 0..1, which left a
        // 4K HDRI a fifth of its light.
        let mut image = image::Rgb32FImage::from_pixel(4096, 8, image::Rgb([0.1; 3]));
        for (x, y) in [(2000, 3), (2001, 3), (2000, 4), (2001, 4)] {
            image.put_pixel(x, y, image::Rgb([1000.; 3]));
        }
        let map = ImageMap::from_image(DynamicImage::ImageRgb32F(image), false, 2048);
        assert_eq!([map.width, map.height], [2048, 4]);
        let mean = map.pixels.iter().map(|p| p[0]).sum::<f32>() / map.pixels.len() as f32;
        let expected = (0.1 * (4096. * 8. - 4.) + 4000.) / (4096. * 8.);
        assert!(
            (mean - expected).abs() < expected * 0.01,
            "{mean} {expected}"
        );
        assert!(map.pixels.iter().all(|p| p[3] == 1.));
    }
    #[test]
    fn environment_diffuse_lights_toward_a_small_sun() {
        // Sixty-four point samples per direction usually missed a one-texel sun.
        let mut image = image::Rgb32FImage::from_pixel(256, 128, image::Rgb([0.1; 3]));
        let [x, y] = [40, 60];
        image.put_pixel(x, y, image::Rgb([10_000.; 3]));
        let env = Environment::linear(image);
        let sun = direction([(x as f32 + 0.5) / 256., (y as f32 + 0.5) / 128.]);
        let row = |y: usize| (std::f32::consts::PI * y as f32 / 128.).cos();
        let solid_angle = std::f32::consts::TAU / 256. * (row(y as usize) - row(y as usize + 1));
        let expected = 0.1 + 10_000. * solid_angle / std::f32::consts::PI;
        let toward = env.diffuse(sun, 0.)[0];
        assert!(
            (toward - expected).abs() < expected * 0.05,
            "{toward} {expected}"
        );
        let away = env.diffuse(mul(sun, -1.), 0.)[0];
        assert!((away - 0.1).abs() < 0.01, "{away}");
    }
    #[test]
    fn environment_rotation_and_roughness_use_linear_radiance() {
        let base = ImageMap {
            width: 4,
            height: 1,
            pixels: vec![
                [4., 0., 0., 1.],
                [0., 1., 0., 1.],
                [0., 0., 2., 1.],
                [0., 0., 0., 1.],
            ],
            compact: None,
        };
        let env = Environment {
            sampling: crate::environment_sampling::Distribution::new(&base),
            irradiance: base.clone(),
            levels: vec![base.clone(), base.downsample()],
        };
        let a = env.radiance(direction([0.125, 0.5]), 0., 0.);
        let b = env.radiance(direction([0.125, 0.5]), 0., std::f32::consts::PI);
        assert!(a[0] > 3.9 && b[2] > 1.9);
        assert!(env.radiance(direction([0.125, 0.5]), 1., 0.)[0] < a[0]);
    }
    #[test]
    fn tiff_unspecified_extra_sample_does_not_corrupt_rgb_prediction() {
        let image = decode_image(include_bytes!("../tests/fixtures/rgb-padding.tif"))
            .unwrap()
            .to_rgba8();
        assert_eq!(image.dimensions(), (8, 2));
        assert!(image.pixels().all(|p| p.0 == [180, 160, 140, 255]));
        let original = include_bytes!("../tests/fixtures/rgb-padding.tif");
        assert!(tiff_unspecified_sample(original).is_some());
    }
}
