//! Pieces shared by the OBJ and FBX importers: polygon triangulation, smoothing,
//! texture lookup beside the source file, and the OpenPBR inputs they produce.
use crate::document::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{DynamicImage, GenericImageView, ImageFormat};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

/// Polygons with more corners than this are fanned instead of ear-clipped.
const MAX_EAR_CLIP: usize = 512;

/// Area-weighted polygon normal (twice the area for planar polygons).
pub(crate) fn polygon_normal(points: &[V3]) -> V3 {
    let Some(&origin) = points.first() else {
        return [0.; 3];
    };
    let mut sum = [0.; 3];
    for i in 1..points.len().saturating_sub(1) {
        sum = add(
            sum,
            cross(sub(points[i], origin), sub(points[i + 1], origin)),
        );
    }
    sum
}

/// Splits a polygon into triangles that keep its winding. Concave polygons are
/// ear-clipped in the plane of their normal; degenerate or self-intersecting
/// ones fall back to a fan so no face disappears.
pub(crate) fn triangulate(points: &[V3], out: &mut Vec<[usize; 3]>) {
    let n = points.len();
    if n < 3 {
        return;
    }
    if n == 3 {
        out.push([0, 1, 2]);
        return;
    }
    let normal = polygon_normal(points);
    if n == 4 {
        let first = cross(sub(points[1], points[0]), sub(points[2], points[0]));
        let second = cross(sub(points[2], points[0]), sub(points[3], points[0]));
        if dot(first, normal) >= 0. && dot(second, normal) >= 0. {
            out.extend([[0, 1, 2], [0, 2, 3]]);
        } else {
            out.extend([[1, 2, 3], [1, 3, 0]]);
        }
        return;
    }
    let fan = |out: &mut Vec<[usize; 3]>, corners: &[usize]| {
        for k in 1..corners.len() - 1 {
            out.push([corners[0], corners[k], corners[k + 1]]);
        }
    };
    let axis = (0..3)
        .max_by(|&a, &b| normal[a].abs().total_cmp(&normal[b].abs()))
        .unwrap();
    if normal[axis] == 0. || n > MAX_EAR_CLIP {
        fan(out, &(0..n).collect::<Vec<_>>());
        return;
    }
    let (i, j) = ((axis + 1) % 3, (axis + 2) % 3);
    let flat: Vec<[f64; 2]> = points
        .iter()
        .map(|p| {
            if normal[axis] > 0. {
                [p[i] as f64, p[j] as f64]
            } else {
                [p[j] as f64, p[i] as f64]
            }
        })
        .collect();
    let area = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| {
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    };
    let mut remaining: Vec<usize> = (0..n).collect();
    let mut start = 0;
    while remaining.len() > 3 {
        let m = remaining.len();
        let ear = (0..m).map(|step| (start + step) % m).find(|&k| {
            let (a, b, c) = (
                remaining[(k + m - 1) % m],
                remaining[k],
                remaining[(k + 1) % m],
            );
            let (pa, pb, pc) = (flat[a], flat[b], flat[c]);
            area(pa, pb, pc) > 0.
                && !remaining.iter().any(|&p| {
                    // Points on the ear's boundary block it too, unless they
                    // duplicate one of its corners.
                    let q = flat[p];
                    q != pa
                        && q != pb
                        && q != pc
                        && area(pa, pb, q) >= 0.
                        && area(pb, pc, q) >= 0.
                        && area(pc, pa, q) >= 0.
                })
        });
        let Some(k) = ear else {
            fan(out, &remaining);
            return;
        };
        out.push([
            remaining[(k + m - 1) % m],
            remaining[k],
            remaining[(k + 1) % m],
        ]);
        remaining.remove(k);
        start = k % remaining.len();
    }
    out.push([remaining[0], remaining[1], remaining[2]]);
}

/// One polygon corner as read from a file. `vertex` identifies the shared
/// position for smoothing when the file has no normals.
#[derive(Clone, Copy)]
pub(crate) struct Corner {
    pub position: V3,
    pub normal: Option<V3>,
    pub uv: [f32; 2],
    pub uv1: Option<[f32; 2]>,
    pub color: Option<u32>,
    pub vertex: usize,
}

/// Collects triangles and fills in missing normals: flat for smoothing group 0,
/// otherwise averaged over polygons sharing the vertex in the same group.
#[derive(Default)]
pub(crate) struct MeshBuilder {
    pub triangles: Vec<Triangle>,
    pending: Vec<(usize, usize, (usize, u32))>,
    sums: HashMap<(usize, u32), V3>,
    points: Vec<V3>,
    corners: Vec<[usize; 3]>,
    pub degenerate: usize,
}

impl MeshBuilder {
    pub fn polygon(&mut self, corners: &[Corner], material: usize, smoothing: u32) {
        self.points.clear();
        self.points.extend(corners.iter().map(|c| c.position));
        self.corners.clear();
        triangulate(&self.points, &mut self.corners);
        let face = polygon_normal(&self.points);
        let mut smoothed = false;
        for &indices in &self.corners {
            let c = indices.map(|i| corners[i]);
            let positions = c.map(|c| c.position);
            let geometric = cross(
                sub(positions[1], positions[0]),
                sub(positions[2], positions[0]),
            );
            if dot(geometric, geometric) == 0. || !geometric.iter().all(|v| v.is_finite()) {
                self.degenerate += 1;
                continue;
            }
            let flat = unit(geometric);
            let index = self.triangles.len();
            let normals = std::array::from_fn(|k| match c[k].normal {
                Some(n) if dot(n, n) > 1e-12 && n.iter().all(|v| v.is_finite()) => unit(n),
                None if smoothing != 0 => {
                    self.pending.push((index, k, (c[k].vertex, smoothing)));
                    smoothed = true;
                    flat
                }
                _ => flat,
            });
            let colors = c
                .iter()
                .any(|c| c.color.is_some())
                .then(|| c.map(|c| c.color.unwrap_or(0xffffff)));
            self.triangles.push(Triangle {
                positions,
                normals,
                uv: c.map(|c| c.uv),
                uv1: c
                    .iter()
                    .any(|c| c.uv1.is_some())
                    .then(|| c.map(|c| c.uv1.unwrap_or_default())),
                colors,
                material,
            });
        }
        if smoothed {
            for corner in corners.iter().filter(|c| c.normal.is_none()) {
                let sum = self
                    .sums
                    .entry((corner.vertex, smoothing))
                    .or_insert([0.; 3]);
                *sum = add(*sum, face);
            }
        }
    }

    pub fn finish(mut self) -> (Vec<Triangle>, usize) {
        for (triangle, corner, key) in self.pending {
            let sum = self.sums[&key];
            if dot(sum, sum) > 0. {
                self.triangles[triangle].normals[corner] = unit(sum);
            }
        }
        (self.triangles, self.degenerate)
    }
}

/// OpenPBR roughness for a Phong specular exponent: the matching Beckmann
/// width is sqrt(2 / (n + 2)), and roughness is its square root.
pub(crate) fn phong_roughness(exponent: f64) -> f64 {
    (2. / (exponent.max(0.) + 2.)).powf(0.25)
}

/// A uniform material input.
pub(crate) fn constant(value: f32) -> Value {
    json!({"value": [value, value, value]})
}

/// Packs a 0–1 display RGB color into the sRGB-encoded vertex color form.
pub(crate) fn pack_color(rgb: [f32; 3]) -> u32 {
    let [r, g, b] = rgb.map(|v| (v.clamp(0., 1.) * 255.).round() as u32);
    (r << 16) | (g << 8) | b
}

/// Convert linear color layers to the shared triangle format's sRGB bytes.
pub(crate) fn pack_linear_color(rgb: [f32; 3]) -> u32 {
    pack_color(rgb.map(|v| {
        let v = if v.is_finite() { v.clamp(0., 1.) } else { 0. };
        if v <= 0.0031308 {
            v * 12.92
        } else {
            1.055 * v.powf(1. / 2.4) - 0.055
        }
    }))
}

/// FBX does not consistently tag color-layer encoding. Blender defaults to
/// exporting sRGB; explicit layer metadata takes precedence over that default.
pub(crate) fn pack_fbx_color(rgb: [f32; 3], color_space: Option<&str>, blender: bool) -> u32 {
    let srgb = color_space.map_or(blender, |space| space.eq_ignore_ascii_case("srgb"));
    if srgb {
        pack_color(rgb)
    } else {
        pack_linear_color(rgb)
    }
}

pub(crate) const COLOR_INPUTS: &[&str] = &[
    "base_color",
    "specular_color",
    "emission_color",
    "subsurface_color",
    "transmission_color",
    "coat_color",
    "fuzz_color",
];

/// An image found for a material map, embedded in a form the renderer decodes.
pub(crate) struct Image {
    pub filename: String,
    encoded: String,
    bytes: Vec<u8>,
    linear_source: bool,
    summary: OnceLock<Option<Summary>>,
}

#[derive(Clone, Copy)]
struct Summary {
    has_alpha: bool,
    normal_like: bool,
    grayscale: bool,
}

impl Image {
    /// Bake tangent-space detail on import so raster, CPU and GPU paths all
    /// consume exactly the same normal map. Height is measured in UV units.
    pub fn surface_input(
        &self,
        height: bool,
        strength: f32,
        map: &MapPlacement,
    ) -> Result<Value, String> {
        if !strength.is_finite() {
            return Err("The surface map strength is not finite".into());
        }
        if !height && strength == 1. {
            return Ok(self.input("geometry_normal", [1.; 3], 4, map));
        }
        let source = crate::assets::decode_image(&self.bytes)?.to_rgb32f();
        let (width, height_px) = source.dimensions();
        if width == 0 || height_px == 0 {
            return Err("Empty surface map".into());
        }
        let height_at = |x: u32, y: u32| {
            let p = source.get_pixel(x, y).0;
            let value = p[0] * 0.2126 + p[1] * 0.7152 + p[2] * 0.0722;
            if value.is_finite() { value } else { 0. }
        };
        let mut output = image::RgbImage::new(width, height_px);
        for (x, y, pixel) in output.enumerate_pixels_mut() {
            let n = if height {
                let left = (x + width - 1) % width;
                let right = (x + 1) % width;
                let above = (y + height_px - 1) % height_px;
                let below = (y + 1) % height_px;
                // Image Y increases down, while texture V increases up.
                let du = (height_at(right, y) - height_at(left, y)) * width as f32 * 0.5;
                let dv = (height_at(x, above) - height_at(x, below)) * height_px as f32 * 0.5;
                [
                    -du * strength * map.scale[0],
                    -dv * strength * map.scale[1],
                    1.,
                ]
            } else {
                let p = source.get_pixel(x, y).0;
                [
                    (p[0] * 2. - 1.) * strength,
                    (p[1] * 2. - 1.) * strength,
                    p[2] * 2. - 1.,
                ]
            };
            let n = if dot(n, n) > 1e-20 && n.iter().all(|v| v.is_finite()) {
                unit(n)
            } else {
                [0., 0., 1.]
            };
            *pixel = image::Rgb(n.map(|v| ((v * 0.5 + 0.5).clamp(0., 1.) * 255.).round() as u8));
        }
        let mut encoded = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(output)
            .write_to(&mut encoded, ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        let mut input = self.input("geometry_normal", [1.; 3], 4, map);
        input["texture"]["data"] = json!(STANDARD.encode(encoded.into_inner()));
        input["texture"]["filename"] = json!(format!("{}.normal.png", self.filename));
        input["texture"]["sourceStrength"] = json!(strength);
        input["texture"]["sourceMap"] = json!(if height { "height" } else { "normal" });
        Ok(input)
    }

    fn summary(&self) -> Option<Summary> {
        *self.summary.get_or_init(|| {
            let image = crate::assets::decode_image(&self.bytes).ok()?;
            Some(summarize(&image))
        })
    }
    /// True when the image has a non-opaque alpha channel.
    pub fn has_alpha(&self) -> bool {
        self.summary().is_some_and(|s| s.has_alpha)
    }
    /// True for tangent-space normal maps (bluish, centered red/green);
    /// false for grayscale height maps.
    pub fn looks_like_normal_map(&self) -> bool {
        self.summary().is_some_and(|s| s.normal_like)
    }
    pub fn is_grayscale(&self) -> bool {
        self.summary().is_some_and(|s| s.grayscale)
    }

    /// The material input for this image. Color maps decode sRGB unless the
    /// file itself is linear (EXR/HDR); the multiplier is `value`.
    pub fn input(&self, key: &str, value: V3, channel: usize, map: &MapPlacement) -> Value {
        let srgb = COLOR_INPUTS.contains(&key) && !self.linear_source;
        json!({"value": value, "texture": {
            "data": self.encoded,
            "filename": self.filename,
            "channel": channel,
            "colorSpace": if srgb { "sRGB" } else { "linear" },
            "scale": map.scale,
            "offset": map.offset,
            "texcoord": map.texcoord,
        }})
    }
}

fn summarize(image: &DynamicImage) -> Summary {
    let (width, height) = image.dimensions();
    let step = ((width as u64 * height as u64 / 65536) as f64)
        .sqrt()
        .max(1.) as u32;
    let (mut count, mut sum, mut gray, mut translucent) = (0f64, [0f64; 3], true, false);
    let has_alpha = image.color().has_alpha();
    for y in (0..height).step_by(step as usize) {
        for x in (0..width).step_by(step as usize) {
            let [r, g, b, a] = image.get_pixel(x, y).0;
            gray &= r.abs_diff(g) < 4 && g.abs_diff(b) < 4;
            translucent |= has_alpha && a < 250;
            for (total, v) in sum.iter_mut().zip([r, g, b]) {
                *total += v as f64 / 255.;
            }
            count += 1.;
        }
    }
    let mean = sum.map(|v| v / count.max(1.));
    Summary {
        has_alpha: translucent,
        grayscale: gray,
        normal_like: !gray
            && mean[2] > 0.7
            && (0.3..0.7).contains(&mean[0])
            && (0.3..0.7).contains(&mean[1]),
    }
}

/// UV placement for a map, following the importer's `uv * scale + offset`.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct MapPlacement {
    pub scale: [f32; 2],
    pub offset: [f32; 2],
    pub texcoord: usize,
}

/// Add height-map surface gradients to an authored tangent normal. Both maps
/// must share UV placement; their image resolutions may differ.
pub(crate) fn combine_surface_inputs(mut normal: Value, height: Value) -> Result<Value, String> {
    let decode = |input: &Value| -> Result<image::Rgb32FImage, String> {
        let bytes = STANDARD
            .decode(
                input["texture"]["data"]
                    .as_str()
                    .ok_or("Missing normal image")?,
            )
            .map_err(|e| e.to_string())?;
        Ok(crate::assets::decode_image(&bytes)?.to_rgb32f())
    };
    let normal_image = decode(&normal)?;
    let height_image = decode(&height)?;
    let width = normal_image.width().max(height_image.width());
    let height_px = normal_image.height().max(height_image.height());
    let resize = |image: image::Rgb32FImage| {
        if image.dimensions() == (width, height_px) {
            image
        } else {
            image::imageops::resize(
                &image,
                width,
                height_px,
                image::imageops::FilterType::Triangle,
            )
        }
    };
    let normal_image = resize(normal_image);
    let height_image = resize(height_image);
    let output = image::RgbImage::from_fn(width, height_px, |x, y| {
        let a = normal_image.get_pixel(x, y).0.map(|v| v * 2. - 1.);
        let b = height_image.get_pixel(x, y).0.map(|v| v * 2. - 1.);
        let n = unit([
            a[0] * b[2] + b[0] * a[2],
            a[1] * b[2] + b[1] * a[2],
            a[2] * b[2],
        ]);
        image::Rgb(n.map(|v| ((v * 0.5 + 0.5).clamp(0., 1.) * 255.).round() as u8))
    });
    let mut encoded = std::io::Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(output)
        .write_to(&mut encoded, ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    normal["texture"]["data"] = json!(STANDARD.encode(encoded.into_inner()));
    normal["texture"]["filename"] = json!("combined-normal-bump.png");
    normal["texture"]["sourceBumpStrength"] = height["texture"]["sourceStrength"].clone();
    Ok(normal)
}

impl Default for MapPlacement {
    fn default() -> Self {
        Self {
            scale: [1.; 2],
            offset: [0.; 2],
            texcoord: 0,
        }
    }
}

const NATIVE_FORMATS: [ImageFormat; 5] = [
    ImageFormat::Png,
    ImageFormat::Jpeg,
    ImageFormat::Tiff,
    ImageFormat::Hdr,
    ImageFormat::OpenExr,
];

/// Converts images the renderer does not otherwise store (TGA, BMP, DDS)
/// to PNG, so projects keep only formats every Beaver3D build reads.
fn portable(bytes: Vec<u8>, filename: &str) -> Result<(Vec<u8>, String, bool), String> {
    let guessed = image::guess_format(&bytes).ok();
    if let Some(format) = guessed.filter(|f| NATIVE_FORMATS.contains(f)) {
        let linear = matches!(format, ImageFormat::Hdr | ImageFormat::OpenExr);
        return Ok((bytes, filename.to_owned(), linear));
    }
    let format = guessed
        .or_else(|| ImageFormat::from_path(filename).ok())
        .filter(|f| {
            matches!(
                f,
                ImageFormat::Tga | ImageFormat::Bmp | ImageFormat::Dds | ImageFormat::Gif
            )
        })
        .ok_or_else(|| format!("{filename}: unsupported image format"))?;
    let image = image::load_from_memory_with_format(&bytes, format)
        .map_err(|error| format!("{filename}: {error}"))?;
    let mut png = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut png, ImageFormat::Png)
        .map_err(|error| format!("{filename}: {error}"))?;
    let stem = Path::new(filename)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    Ok((png.into_inner(), format!("{stem}.png"), false))
}

/// Finds map files referenced by a model, which are often authored on another
/// machine: absolute paths, backslashes and differing case are all tolerated.
pub(crate) struct TextureLibrary {
    roots: Vec<PathBuf>,
    index: Option<HashMap<String, PathBuf>>,
    images: HashMap<String, Option<Result<Arc<Image>, String>>>,
    missing: BTreeSet<String>,
}

const INDEXED_FILES: usize = 20_000;
const INDEXED_DIRECTORIES: usize = 64;

impl TextureLibrary {
    /// `roots` in priority order, usually the folder of the material file and of the model.
    pub fn new(roots: Vec<PathBuf>) -> Self {
        let mut unique = Vec::new();
        for root in roots {
            if !unique.contains(&root) {
                unique.push(root);
            }
        }
        Self {
            roots: unique,
            index: None,
            images: HashMap::new(),
            missing: BTreeSet::new(),
        }
    }

    fn index(&mut self) -> &HashMap<String, PathBuf> {
        self.index.get_or_insert_with(|| {
            let mut index = HashMap::new();
            let mut directories = Vec::new();
            for root in &self.roots {
                directories.push(root.clone());
                if let Ok(entries) = std::fs::read_dir(root) {
                    directories.extend(
                        entries
                            .flatten()
                            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                            .map(|e| e.path())
                            .take(INDEXED_DIRECTORIES),
                    );
                }
            }
            for directory in directories {
                let Ok(entries) = std::fs::read_dir(&directory) else {
                    continue;
                };
                for entry in entries.flatten().take(INDEXED_FILES) {
                    if entry.file_type().is_ok_and(|t| t.is_file()) {
                        index
                            .entry(entry.file_name().to_string_lossy().to_lowercase())
                            .or_insert_with(|| entry.path());
                    }
                }
            }
            index
        })
    }

    pub fn find(&mut self, reference: &str) -> Option<PathBuf> {
        let reference = reference.trim().trim_matches('"');
        if reference.is_empty() {
            return None;
        }
        let native = if std::path::MAIN_SEPARATOR == '/' {
            reference.replace('\\', "/")
        } else {
            reference.to_owned()
        };
        let path = Path::new(&native);
        if path.is_absolute() && path.is_file() {
            return Some(path.to_owned());
        }
        for root in &self.roots {
            let candidate = root.join(path);
            if path.is_relative() && candidate.is_file() {
                return Some(candidate);
            }
        }
        let name = reference.rsplit(['/', '\\']).next()?.to_lowercase();
        self.index().get(&name).cloned()
    }

    /// Reads a map by the path written in the model file. Files that cannot
    /// be found give `None` and are listed together by [`Self::report`].
    pub fn load(&mut self, reference: &str) -> Option<Result<Arc<Image>, String>> {
        let key = format!("file:{reference}");
        if let Some(result) = self.images.get(&key) {
            return result.clone();
        }
        let name = reference
            .trim()
            .trim_matches('"')
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(reference)
            .to_owned();
        let result = match self.find(reference) {
            None => {
                self.missing.insert(name);
                None
            }
            Some(path) => {
                let name = path
                    .file_name()
                    .map_or(name, |n| n.to_string_lossy().into_owned());
                Some(
                    std::fs::read(&path)
                        .map_err(|error| format!("{name}: {error}"))
                        .and_then(|bytes| Self::prepare(bytes, &name)),
                )
            }
        };
        self.images.insert(key, result.clone());
        result
    }

    /// Adds one warning naming every texture that could not be found.
    pub fn report(&self, warnings: &mut Warnings) {
        if self.missing.is_empty() {
            return;
        }
        let shown: Vec<&str> = self.missing.iter().take(8).map(String::as_str).collect();
        let more = self.missing.len() - shown.len();
        warnings.add(format!(
            "Missing texture files (place them beside the model or in a subfolder): {}{}",
            shown.join(", "),
            if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            }
        ));
    }

    /// Wraps image bytes stored inside the model file.
    pub fn embedded(
        &mut self,
        key: &str,
        filename: &str,
        bytes: Vec<u8>,
    ) -> Result<Arc<Image>, String> {
        let key = format!("embedded:{key}");
        if let Some(Some(result)) = self.images.get(&key) {
            return result.clone();
        }
        let result = Self::prepare(bytes, filename);
        self.images.insert(key, Some(result.clone()));
        result
    }

    fn prepare(bytes: Vec<u8>, filename: &str) -> Result<Arc<Image>, String> {
        let (bytes, filename, linear_source) = portable(bytes, filename)?;
        Ok(Arc::new(Image {
            encoded: STANDARD.encode(&bytes),
            filename,
            bytes,
            linear_source,
            summary: OnceLock::new(),
        }))
    }
}

/// Text of an OBJ or MTL file: UTF-8, or UTF-16 with a byte order mark.
pub(crate) fn decode_text(bytes: &[u8]) -> String {
    let utf16 = |big: bool| {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| {
                if big {
                    u16::from_be_bytes(c)
                } else {
                    u16::from_le_bytes(c)
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xfe, 0xff, ..] => utf16(true),
        [0xff, 0xfe, ..] => utf16(false),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Deduplicated importer diagnostics, in first-seen order.
#[derive(Default)]
pub(crate) struct Warnings {
    seen: BTreeSet<String>,
    list: Vec<String>,
}

impl Warnings {
    pub fn add(&mut self, warning: impl Into<String>) {
        let warning = warning.into();
        if self.seen.insert(warning.clone()) {
            self.list.push(warning);
        }
    }
    pub fn into_vec(self) -> Vec<String> {
        self.list
    }
}

/// The renderer reads an authored `geometry_normal` without a map as a fixed
/// world normal, so imported materials only set it together with a map.
pub(crate) fn attach_normal_map(
    material: &mut Value,
    image: &Image,
    map: &MapPlacement,
    source: &str,
    warnings: &mut Warnings,
) {
    if image.looks_like_normal_map() {
        material["inputs"]["geometry_normal"] = image.input("geometry_normal", [1.; 3], 4, map);
    } else {
        warnings.add(format!(
            "{}: {source} looks like a height (bump) map; only normal maps are supported, so it was skipped",
            image.filename
        ));
    }
}

/// Builds the imported document; every importer ends here.
pub(crate) fn document(
    name: String,
    materials: Vec<Value>,
    triangles: Vec<Triangle>,
    format: &str,
) -> Result<Document, String> {
    if triangles.is_empty() {
        return Err(format!("The {format} file contains no polygon faces."));
    }
    let document = Document {
        format_version: 1,
        name,
        materials,
        triangles,
        framing_bounds: None,
        appended_models: Vec::new(),
        environment: None,
        usd: None,
        animations: Vec::new(),
        turntable: None,
        usd_source: None,
        rebuilt: Vec::new(),
    };
    document.validate()?;
    Ok(document)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(points: &[V3], triangles: &[[usize; 3]]) -> f32 {
        triangles
            .iter()
            .map(|t| {
                let n = cross(
                    sub(points[t[1]], points[t[0]]),
                    sub(points[t[2]], points[t[0]]),
                );
                dot(n, [0., 0., 1.]) * 0.5
            })
            .sum()
    }

    #[test]
    fn concave_polygons_are_ear_clipped_without_overlap() {
        // An L-shape: fan triangulation from corner 0 would cover the notch.
        let points = [
            [0., 0., 0.],
            [2., 0., 0.],
            [2., 1., 0.],
            [1., 1., 0.],
            [1., 2., 0.],
            [0., 2., 0.],
        ];
        let mut triangles = Vec::new();
        triangulate(&points, &mut triangles);
        assert_eq!(triangles.len(), 4);
        assert!((area(&points, &triangles) - 3.).abs() < 1e-5);
        for t in &triangles {
            let n = cross(
                sub(points[t[1]], points[t[0]]),
                sub(points[t[2]], points[t[0]]),
            );
            assert!(n[2] > 0., "winding must follow the polygon: {triangles:?}");
        }
        // A concave quad ("dart") needs the other diagonal.
        let dart = [[0., 0., 0.], [2., 1., 0.], [0., 2., 0.], [0.5, 1., 0.]];
        triangles.clear();
        triangulate(&dart, &mut triangles);
        assert!((area(&dart, &triangles) - 1.5).abs() < 1e-5);
        assert!(
            triangles.iter().all(|t| {
                cross(sub(dart[t[1]], dart[t[0]]), sub(dart[t[2]], dart[t[0]]))[2] > 0.
            })
        );
    }

    #[test]
    fn clockwise_polygons_keep_their_winding() {
        let points = [
            [0., 0., 0.],
            [0., 2., 0.],
            [1., 2., 0.],
            [1., 1., 0.],
            [2., 1., 0.],
            [2., 0., 0.],
        ];
        let mut triangles = Vec::new();
        triangulate(&points, &mut triangles);
        assert!((area(&points, &triangles) + 3.).abs() < 1e-5);
    }

    #[test]
    fn smoothing_groups_average_only_within_a_group() {
        let corner = |position: V3, vertex| Corner {
            position,
            normal: None,
            uv: [0.; 2],
            uv1: None,
            color: None,
            vertex,
        };
        let shared = [corner([0., 0., 0.], 0), corner([1., 0., 0.], 1)];
        let floor = [
            shared[0],
            shared[1],
            corner([1., 0., -1.], 2),
            corner([0., 0., -1.], 3),
        ];
        let wall = [
            shared[0],
            shared[1],
            corner([1., 1., 0.], 4),
            corner([0., 1., 0.], 5),
        ];
        let mut smooth = MeshBuilder::default();
        smooth.polygon(&floor, 0, 1);
        smooth.polygon(&wall, 0, 1);
        let (triangles, _) = smooth.finish();
        let n = triangles[0].normals[0];
        assert!((n[1] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5);
        assert!((n[2] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5);

        let mut hard = MeshBuilder::default();
        hard.polygon(&floor, 0, 1);
        hard.polygon(&wall, 0, 2);
        let (triangles, _) = hard.finish();
        assert_eq!(triangles[0].normals[0], [0., 1., 0.]);
    }

    #[test]
    fn non_native_images_are_stored_as_png() {
        let image = image::RgbaImage::from_pixel(4, 2, image::Rgba([128, 128, 255, 255]));
        let mut tga = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(image)
            .write_to(&mut tga, ImageFormat::Tga)
            .unwrap();
        let mut library = TextureLibrary::new(vec![]);
        let image = library
            .embedded("normal", "Normal.tga", tga.into_inner())
            .unwrap();
        assert_eq!(image.filename, "Normal.png");
        assert!(image.looks_like_normal_map());
        assert!(!image.has_alpha());
        assert!(
            library
                .embedded("bad", "Notes.txt", b"hello".to_vec())
                .is_err()
        );
    }

    #[test]
    fn texture_lookup_tolerates_foreign_paths_and_case() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join("Textures")).unwrap();
        std::fs::write(temp.path().join("Textures").join("Wood_Albedo.PNG"), b"x").unwrap();
        let mut library = TextureLibrary::new(vec![temp.path().to_owned()]);
        let found = library.find(r"C:\Users\artist\project\maps\wood_albedo.png");
        assert_eq!(
            found,
            Some(temp.path().join("Textures").join("Wood_Albedo.PNG"))
        );
        assert_eq!(
            library.find("Textures/Wood_Albedo.PNG"),
            Some(temp.path().join("Textures/Wood_Albedo.PNG"))
        );
        assert!(library.find("missing.png").is_none());
        assert!(library.load("maps/missing.png").is_none());
        assert!(library.load("Textures/Wood_Albedo.PNG").unwrap().is_err());
        let mut warnings = Warnings::default();
        library.report(&mut warnings);
        assert_eq!(warnings.into_vec().len(), 1);
    }
}
