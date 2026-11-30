use crate::document::V3;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use std::{path::Path, sync::Arc};

const DISPLAY_SIZE: usize = 65;
const DISPLAY_ZERO: f32 = 18.;
const MAX_CUBE_SIZE: usize = 128;
pub(crate) const MAX_LUT_BYTES: u64 = 32 * 1024 * 1024;

fn lerp(a: V3, b: V3, t: f32) -> V3 {
    std::array::from_fn(|channel| a[channel] + (b[channel] - a[channel]) * t)
}

fn coordinate(value: f32, size: usize) -> (usize, f32) {
    // Invalid radiance can appear in imported HDR images.
    let value = if value.is_nan() { 0. } else { value };
    let position = value.clamp(0., 1.) * (size - 1) as f32;
    let low = (position as usize).min(size - 2);
    (low, position - low as f32)
}

fn trilinear(values: &[V3], size: usize, rgb: V3) -> V3 {
    let [(r, fr), (g, fg), (b, fb)] = rgb.map(|value| coordinate(value, size));
    let layer = |blue| {
        let row = |green: usize| {
            let offset = (blue * size + green) * size + r;
            lerp(values[offset], values[offset + 1], fr)
        };
        lerp(row(g), row(g + 1), fg)
    };
    lerp(layer(b), layer(b + 1), fb)
}

pub(crate) struct DisplayTable(Vec<V3>);
impl DisplayTable {
    fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != DISPLAY_SIZE.pow(3) * 6 {
            return None;
        }
        let values: Vec<V3> = bytes
            .as_chunks::<6>()
            .0
            .iter()
            .map(|rgb| {
                std::array::from_fn(|channel| {
                    let offset = channel * 2;
                    half::f16::from_le_bytes([rgb[offset], rgb[offset + 1]]).to_f32()
                })
            })
            .collect();
        values
            .iter()
            .flatten()
            .all(|value| value.is_finite())
            .then_some(Self(values))
    }

    pub(crate) fn apply(&self, rgb: V3) -> V3 {
        let min_log = -17_f32.log2();
        let max_log = 1025_f32.log2();
        let shaped = rgb.map(|value| {
            let log = ((1. + value.abs() * 16.).log2()).copysign(value);
            let last = (DISPLAY_SIZE - 1) as f32;
            let index = if log < 0. {
                DISPLAY_ZERO * (1. - log / min_log)
            } else {
                DISPLAY_ZERO + (last - DISPLAY_ZERO) * log / max_log
            };
            index / last
        });
        trilinear(&self.0, DISPLAY_SIZE, shaped)
    }
}

pub(crate) struct Lut {
    size: usize,
    three_dimensional: bool,
    min: V3,
    max: V3,
    values: Vec<V3>,
}

impl Lut {
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(bytes).map_err(|_| "Expected a UTF-8 .cube file")?;
        let text = text.trim_start_matches('\u{feff}');
        let mut shape = None;
        let mut min = [0.; 3];
        let mut max = [1.; 3];
        let mut values = Vec::new();
        for (line_index, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap().trim();
            if line.is_empty() {
                continue;
            }
            let mut fields = line.split_whitespace();
            let first = fields.next().unwrap();
            let error = |message| format!("LUT line {}: {message}", line_index + 1);
            match first {
                "TITLE" => {}
                "LUT_1D_SIZE" | "LUT_3D_SIZE" => {
                    if shape.is_some() {
                        return Err(error("Specify one 1D or 3D table per .cube file"));
                    }
                    let is_3d = first == "LUT_3D_SIZE";
                    let limit = if is_3d { MAX_CUBE_SIZE } else { 65536 };
                    let size = fields
                        .next()
                        .and_then(|field| field.parse::<usize>().ok())
                        .filter(|size| (2..=limit).contains(size) && fields.next().is_none())
                        .ok_or_else(|| error("Invalid or unsupported table size"))?;
                    shape = Some((size, is_3d));
                }
                "DOMAIN_MIN" | "DOMAIN_MAX" => {
                    let triple = parse_rgb(fields).ok_or_else(|| error("Invalid domain"))?;
                    if first == "DOMAIN_MIN" {
                        min = triple;
                    } else {
                        max = triple;
                    }
                }
                "LUT_1D_INPUT_RANGE" | "LUT_3D_INPUT_RANGE" => {
                    let low = fields.next().and_then(parse_number);
                    let high = fields.next().and_then(parse_number);
                    let (Some(low), Some(high), None) = (low, high, fields.next()) else {
                        return Err(error("Invalid input range"));
                    };
                    min = [low; 3];
                    max = [high; 3];
                }
                _ => {
                    let Some((size, is_3d)) = shape else {
                        return Err(error("Expected a table size before RGB samples"));
                    };
                    if values.len() == size.pow(if is_3d { 3 } else { 1 }) {
                        return Err(error("Too many RGB samples"));
                    }
                    let triple = parse_rgb(std::iter::once(first).chain(fields))
                        .ok_or_else(|| error("Expected three finite RGB values"))?;
                    values.push(triple);
                }
            }
        }
        let (size, three_dimensional) = shape.ok_or("Missing LUT_1D_SIZE or LUT_3D_SIZE")?;
        if values.len() != size.pow(if three_dimensional { 3 } else { 1 }) {
            return Err("LUT sample count does not match the declared size".into());
        }
        if (0..3).any(|channel| {
            let range = max[channel] - min[channel];
            !range.is_finite() || range <= 0.
        }) {
            return Err("Every LUT domain maximum must exceed its minimum".into());
        }
        Ok(Self {
            size,
            three_dimensional,
            min,
            max,
            values,
        })
    }

    pub(crate) fn apply(&self, rgb: V3) -> V3 {
        let normalized =
            std::array::from_fn(|i| (rgb[i] - self.min[i]) / (self.max[i] - self.min[i]));
        if self.three_dimensional {
            trilinear(&self.values, self.size, normalized)
        } else {
            std::array::from_fn(|i| {
                let (low, t) = coordinate(normalized[i], self.size);
                self.values[low][i] + (self.values[low + 1][i] - self.values[low][i]) * t
            })
        }
    }
}

fn parse_number(field: &str) -> Option<f32> {
    field.parse::<f32>().ok().filter(|value| value.is_finite())
}

fn parse_rgb<'a>(mut fields: impl Iterator<Item = &'a str>) -> Option<V3> {
    let rgb = [
        parse_number(fields.next()?)?,
        parse_number(fields.next()?)?,
        parse_number(fields.next()?)?,
    ];
    fields.next().is_none().then_some(rgb)
}

pub(crate) fn bake_display(
    path: Option<&Path>,
    display: &str,
    view: &str,
    input: &str,
) -> Result<Value, String> {
    let result = crate::process::background_command(crate::usd::python()?)
        .args(["-I", "-B", "-c", include_str!("../tools/bake_display.py")])
        .arg(path.unwrap_or_else(|| Path::new("")))
        .args([display, view, input])
        .output()
        .map_err(|error| error.to_string())?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).trim().to_owned());
    }
    serde_json::from_slice(&result.stdout).map_err(|error| error.to_string())
}

// Cache decoded project settings across frames. Running render jobs retain immutable snapshots.
#[derive(Default)]
pub(crate) struct Cache {
    display: Cached<DisplayTable>,
    lut: Cached<Lut>,
}

struct Cached<T> {
    data: String,
    value: Option<Arc<T>>,
}

impl<T> Default for Cached<T> {
    fn default() -> Self {
        Self {
            data: String::new(),
            value: None,
        }
    }
}

impl<T> Cached<T> {
    fn get(
        &mut self,
        entry: &Value,
        limit: usize,
        decode: impl FnOnce(&[u8]) -> Option<T>,
    ) -> Option<Arc<T>> {
        let data = entry["data"].as_str().unwrap_or_default();
        if self.data != data {
            self.value = None;
            self.data.clear();
            if data.len() <= limit.div_ceil(3) * 4 {
                self.data.push_str(data);
                self.value = STANDARD
                    .decode(data)
                    .ok()
                    .and_then(|bytes| decode(&bytes))
                    .map(Arc::new);
            }
        }
        self.value.clone()
    }
}

impl Cache {
    pub(crate) fn display(&mut self, entry: &Value) -> Option<Arc<DisplayTable>> {
        self.display
            .get(entry, DISPLAY_SIZE.pow(3) * 6, DisplayTable::decode)
    }

    pub(crate) fn lut(&mut self, entry: &Value) -> Option<Arc<Lut>> {
        self.lut.get(entry, MAX_LUT_BYTES as usize, |bytes| {
            Lut::parse(bytes).ok()
        })
    }
}

pub(crate) fn grade(lut: &Lut, strength: f32, rgb: V3) -> V3 {
    if strength == 0. {
        rgb
    } else {
        lerp(rgb, lut.apply(rgb), strength)
    }
}

pub(crate) fn load_lut(path: &Path) -> Result<Value, String> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_LUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_LUT_BYTES {
        return Err("LUT exceeds 32 MiB".into());
    }
    Lut::parse(&bytes)?;
    Ok(serde_json::json!({
        "name": path.file_name().unwrap_or_default().to_string_lossy(),
        "data": STANDARD.encode(bytes),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_lut_interpolates_domains_and_channels() {
        let lut = Lut::parse(
            b"TITLE \"Grade\"\nLUT_1D_SIZE 2\nDOMAIN_MIN -1 0 0\nDOMAIN_MAX 1 2 1\n0 1 0\n1 0 0.5\n",
        )
        .unwrap();
        assert_eq!(lut.apply([0., 0.5, 2.]), [0.5, 0.75, 0.5]);
        assert_eq!(grade(&lut, 0.5, [0., 0.5, 1.]), [0.25, 0.625, 0.75]);

        let lut =
            Lut::parse(b"LUT_3D_SIZE 2\n0 0 0\n0 0 1\n1 0 0\n1 0 1\n0 1 0\n0 1 1\n1 1 0\n1 1 1\n")
                .unwrap();
        assert_eq!(lut.apply([0.25, 0.5, 0.75]), [0.5, 0.75, 0.25]);
        assert!(Lut::parse(b"LUT_3D_SIZE 2\n0 0 0\n").is_err());
        assert!(Lut::parse(b"LUT_1D_SIZE 2\n0 0 0\n1 inf 1\n").is_err());
    }

    #[test]
    fn baked_display_shaper_hits_zero_and_hdr_endpoints() {
        let edge = DISPLAY_SIZE - 1;
        let values = (0..DISPLAY_SIZE.pow(3))
            .map(|index| {
                [
                    (index % DISPLAY_SIZE) as f32 / edge as f32,
                    ((index / DISPLAY_SIZE) % DISPLAY_SIZE) as f32 / edge as f32,
                    (index / DISPLAY_SIZE.pow(2)) as f32 / edge as f32,
                ]
            })
            .collect();
        let display = DisplayTable(values);
        assert_eq!(
            display.apply([0., 64., -1.]),
            [DISPLAY_ZERO / edge as f32, 1., 0.]
        );
        assert_eq!(
            display.apply([0., f32::INFINITY, -2.]),
            display.apply([0., 64., -1.])
        );
    }
}
