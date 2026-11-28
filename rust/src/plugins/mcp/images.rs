//! Render images for MCP clients: encoding, exposure statistics and
//! comparison with a reference image.

use base64::{Engine, engine::general_purpose::STANDARD};
use eframe::egui::ColorImage;
use image::{DynamicImage, RgbImage, RgbaImage, imageops::FilterType};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Format {
    Jpeg,
    Png,
}

impl Format {
    pub(super) fn parse(value: &Value) -> Result<Self, String> {
        match value.as_str() {
            None | Some("jpeg" | "jpg") => Ok(Self::Jpeg),
            Some("png") => Ok(Self::Png),
            Some(other) => Err(format!("Unknown image format {other}; use jpeg or png.")),
        }
    }
}

pub(super) const DEFAULT_MAX_EDGE: u32 = 1024;
const MIN_MAX_EDGE: u32 = 128;
const MAX_MAX_EDGE: u32 = 2048;

pub(super) fn max_edge(value: &Value) -> u32 {
    value
        .as_u64()
        .map_or(DEFAULT_MAX_EDGE, |edge| edge as u32)
        .clamp(MIN_MAX_EDGE, MAX_MAX_EDGE)
}

/// The image as straight-alpha RGBA.
pub(super) fn rgba(image: &ColorImage) -> RgbaImage {
    let [width, height] = image.size;
    let mut out = RgbaImage::new(width as u32, height as u32);
    for (pixel, color) in out.pixels_mut().zip(&image.pixels) {
        pixel.0 = color.to_srgba_unmultiplied();
    }
    out
}

fn fit(image: &RgbaImage, max_edge: u32) -> RgbaImage {
    let (width, height) = image.dimensions();
    let longest = width.max(height);
    if longest <= max_edge {
        return image.clone();
    }
    let scale = max_edge as f32 / longest as f32;
    image::imageops::resize(
        image,
        ((width as f32 * scale).round() as u32).max(1),
        ((height as f32 * scale).round() as u32).max(1),
        FilterType::Triangle,
    )
}

/// An MCP image content block, scaled to fit `max_edge`.
pub(super) fn content(image: &RgbaImage, max_edge: u32, format: Format) -> Result<Value, String> {
    let image = fit(image, max_edge);
    let mut bytes = Vec::new();
    let mime = match format {
        Format::Jpeg => {
            // JPEG has no alpha: flatten transparent renders onto mid grey.
            let rgb = RgbImage::from_fn(image.width(), image.height(), |x, y| {
                let [r, g, b, a] = image.get_pixel(x, y).0;
                let over = |c: u8| ((c as u32 * a as u32 + 128 * (255 - a as u32)) / 255) as u8;
                image::Rgb([over(r), over(g), over(b)])
            });
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90)
                .encode_image(&DynamicImage::ImageRgb8(rgb))
                .map_err(|e| e.to_string())?;
            "image/jpeg"
        }
        Format::Png => {
            DynamicImage::ImageRgba8(image)
                .write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )
                .map_err(|e| e.to_string())?;
            "image/png"
        }
    };
    Ok(json!({"type": "image", "data": STANDARD.encode(bytes), "mimeType": mime}))
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Relative luminance of a display-referred pixel, decoded to linear.
fn luminance(pixel: [u8; 4]) -> f32 {
    let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(|c| srgb_to_linear(c as f32 / 255.));
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// Exposure statistics of a display-referred image.
#[derive(Debug)]
pub(super) struct Stats {
    pub(super) mean_rgb: [f32; 3],
    pub(super) mean_luminance: f32,
    /// Linear luminance percentiles: 1st, 50th, 90th and 99th.
    pub(super) luminance: [f32; 4],
    /// Share of pixels with a channel at 254 or more.
    pub(super) clipped: f32,
    /// Share of pixels darker than 1% luminance.
    pub(super) crushed: f32,
    pub(super) transparent: f32,
}

pub(super) fn stats(image: &RgbaImage) -> Stats {
    let count = (image.width() * image.height()).max(1) as f32;
    let mut sums = [0_f64; 3];
    let mut clipped = 0_u32;
    let mut crushed = 0_u32;
    let mut transparent = 0_u32;
    let mut levels = Vec::with_capacity((image.width() * image.height()) as usize);
    for pixel in image.pixels() {
        let p = pixel.0;
        for (sum, c) in sums.iter_mut().zip(p) {
            *sum += c as f64;
        }
        if p[..3].iter().any(|&c| c >= 254) {
            clipped += 1;
        }
        let y = luminance(p);
        if y < 0.01 {
            crushed += 1;
        }
        if p[3] < 255 {
            transparent += 1;
        }
        levels.push(y);
    }
    levels.sort_unstable_by(f32::total_cmp);
    let percentile = |p: f32| {
        levels
            .get(((levels.len().max(1) - 1) as f32 * p).round() as usize)
            .copied()
            .unwrap_or(0.)
    };
    Stats {
        mean_rgb: sums.map(|sum| (sum / count as f64 / 255.) as f32),
        mean_luminance: levels.iter().sum::<f32>() / count,
        luminance: [
            percentile(0.01),
            percentile(0.5),
            percentile(0.9),
            percentile(0.99),
        ],
        clipped: clipped as f32 / count,
        crushed: crushed as f32 / count,
        transparent: transparent as f32 / count,
    }
}

impl Stats {
    pub(super) fn describe(&self) -> String {
        let [r, g, b] = self.mean_rgb;
        let [low, mid, high, top] = self.luminance;
        let mut text = format!(
            "Display RGB mean {r:.3} {g:.3} {b:.3} · linear luminance mean {:.4}, p1/p50/p90/p99 {low:.4} / {mid:.4} / {high:.4} / {top:.4} · clipped {:.1}% · near black {:.1}%",
            self.mean_luminance,
            self.clipped * 100.,
            self.crushed * 100.,
        );
        if self.transparent > 0. {
            text.push_str(&format!(" · transparent {:.1}%", self.transparent * 100.));
        }
        text
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Fit {
    /// Crop the reference's centre to the render's aspect ratio.
    Cover,
    Stretch,
}

impl Fit {
    pub(super) fn parse(value: &Value) -> Result<Self, String> {
        match value.as_str() {
            None | Some("cover") => Ok(Self::Cover),
            Some("stretch") => Ok(Self::Stretch),
            Some(other) => Err(format!("Unknown fit {other}; use cover or stretch.")),
        }
    }
}

pub(super) fn load_reference(path: &Path) -> Result<RgbaImage, String> {
    let image = image::ImageReader::open(path)
        .map_err(|e| format!("Could not open {}: {e}", path.display()))?
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    // HDR and EXR references arrive linear; show them like an sRGB display.
    let image = match image {
        DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_) => {
            let linear = image.to_rgba32f();
            RgbaImage::from_fn(linear.width(), linear.height(), |x, y| {
                let [r, g, b, a] = linear.get_pixel(x, y).0;
                let encode = |c: f32| {
                    let c = c.clamp(0., 1.);
                    let c = if c <= 0.0031308 {
                        c * 12.92
                    } else {
                        1.055 * c.powf(1. / 2.4) - 0.055
                    };
                    (c * 255.).round() as u8
                };
                image::Rgba([
                    encode(r),
                    encode(g),
                    encode(b),
                    (a.clamp(0., 1.) * 255.) as u8,
                ])
            })
        }
        other => other.to_rgba8(),
    };
    Ok(image)
}

/// Resize (and for `Cover`, centre-crop) the reference to `size`.
fn align(reference: &RgbaImage, size: (u32, u32), fit: Fit) -> RgbaImage {
    let (width, height) = size;
    let source = match fit {
        Fit::Stretch => reference.clone(),
        Fit::Cover => {
            let (rw, rh) = reference.dimensions();
            let target = width as f64 / height as f64;
            let (cw, ch) = if rw as f64 / rh as f64 > target {
                (((rh as f64 * target).round() as u32).clamp(1, rw), rh)
            } else {
                (rw, ((rw as f64 / target).round() as u32).clamp(1, rh))
            };
            image::imageops::crop_imm(reference, (rw - cw) / 2, (rh - ch) / 2, cw, ch).to_image()
        }
    };
    image::imageops::resize(&source, width, height, FilterType::Triangle)
}

pub(super) struct Comparison {
    pub(super) text: String,
    pub(super) side_by_side: RgbaImage,
    pub(super) difference: RgbaImage,
    pub(super) mean_error: f32,
}

/// Compare a render with a reference at most `edge` pixels on its long side.
pub(super) fn compare(
    render: &RgbaImage,
    reference: &RgbaImage,
    fit: Fit,
    edge: u32,
) -> Comparison {
    let render = self::fit(render, edge);
    let (width, height) = render.dimensions();
    let reference = align(reference, (width, height), fit);
    let mut channel_error = [0_f64; 3];
    let mut difference = RgbaImage::new(width, height);
    for ((a, b), out) in render
        .pixels()
        .zip(reference.pixels())
        .zip(difference.pixels_mut())
    {
        let mut total = 0_f32;
        for ((error, x), y) in channel_error.iter_mut().zip(a.0).zip(b.0) {
            let d = (x as f32 - y as f32).abs();
            *error += d as f64;
            total += d;
        }
        // Heat map: black (match) → orange → white, 4× amplified.
        let t = (total / 3. * 4. / 255.).clamp(0., 1.);
        let ramp = |lo: f32, hi: f32| ((t - lo) / (hi - lo)).clamp(0., 1.);
        out.0 = [
            (ramp(0., 0.4) * 255.) as u8,
            (ramp(0.2, 0.8) * 200.) as u8,
            (ramp(0.6, 1.) * 255.) as u8,
            255,
        ];
    }
    let count = (width * height).max(1) as f64;
    let channel_error = channel_error.map(|e| (e / count) as f32);
    let mean_error = channel_error.iter().sum::<f32>() / 3.;
    let ours = stats(&render);
    let theirs = stats(&reference);
    let stops = |a: f32, b: f32| (b.max(1e-5) / a.max(1e-5)).log2();
    let exposure = stops(ours.luminance[1], theirs.luminance[1]);
    let bright = stops(ours.luminance[2], theirs.luminance[2]);
    let mean = stops(ours.mean_luminance, theirs.mean_luminance);
    let warmth = |s: &Stats| s.mean_rgb[0] - s.mean_rgb[2];
    let text = format!(
        "Compared at {width}×{height}. Mean absolute error {mean_error:.1}/255 (R {:.1}, G {:.1}, B {:.1}).\n\
         Exposure: the reference is {exposure:+.2} stops from the render at the median ({}), {bright:+.2} at the 90th percentile, {mean:+.2} in mean luminance.\n\
         Render: {}\nReference: {}\n\
         Warmth (mean R − B, display): render {:+.3}, reference {:+.3}.",
        channel_error[0],
        channel_error[1],
        channel_error[2],
        if exposure.abs() < 0.1 {
            "matched"
        } else if exposure > 0. {
            "the render is darker"
        } else {
            "the render is brighter"
        },
        ours.describe(),
        theirs.describe(),
        warmth(&ours),
        warmth(&theirs),
    );
    let mut side_by_side =
        RgbaImage::from_pixel(width * 2 + 8, height, image::Rgba([0, 0, 0, 255]));
    image::imageops::overlay(&mut side_by_side, &render, 0, 0);
    image::imageops::overlay(&mut side_by_side, &reference, (width + 8) as i64, 0);
    Comparison {
        text,
        side_by_side,
        difference,
        mean_error,
    }
}

/// Mean absolute error only, for the summary after each render.
pub(super) fn mean_error(render: &RgbaImage, reference: &RgbaImage, fit: Fit) -> f32 {
    compare(render, reference, fit, 512).mean_error
}

#[cfg(test)]
pub(super) fn solid(size: [usize; 2], color: eframe::egui::Color32) -> ColorImage {
    ColorImage::new(size, vec![color; size[0] * size[1]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Color32;

    #[test]
    fn content_is_scaled_and_encoded() {
        let image = rgba(&solid([1600, 800], Color32::from_rgb(200, 100, 50)));
        for (format, mime) in [(Format::Jpeg, "image/jpeg"), (Format::Png, "image/png")] {
            let block = content(&image, 400, format).unwrap();
            assert_eq!(block["mimeType"], mime);
            let bytes = STANDARD.decode(block["data"].as_str().unwrap()).unwrap();
            let decoded = image::load_from_memory(&bytes).unwrap();
            assert_eq!((decoded.width(), decoded.height()), (400, 200));
        }
        assert_eq!(max_edge(&json!(10)), MIN_MAX_EDGE);
        assert_eq!(max_edge(&Value::Null), DEFAULT_MAX_EDGE);
    }

    #[test]
    fn stats_report_clipping_and_black() {
        let mut image = solid([10, 10], Color32::BLACK);
        for pixel in &mut image.pixels[..25] {
            *pixel = Color32::WHITE;
        }
        let stats = stats(&rgba(&image));
        assert!((stats.clipped - 0.25).abs() < 1e-6);
        assert!((stats.crushed - 0.75).abs() < 1e-6);
        assert!((stats.luminance[3] - 1.).abs() < 1e-4);
        assert!((stats.mean_luminance - 0.25).abs() < 1e-4);
        assert!(stats.describe().contains("clipped 25.0%"));
    }

    #[test]
    fn comparison_measures_error_and_exposure() {
        let grey = |v| rgba(&solid([64, 32], Color32::from_gray(v)));
        let same = compare(&grey(120), &grey(120), Fit::Stretch, 512);
        assert_eq!(same.mean_error, 0.);
        assert!(same.text.contains("matched"));
        // sRGB 128 is about one stop above sRGB 94 in linear light.
        let darker = compare(&grey(94), &grey(128), Fit::Cover, 512);
        assert!((darker.mean_error - 34.).abs() < 0.5);
        assert!(
            darker.text.contains("the render is darker"),
            "{}",
            darker.text
        );
        assert_eq!(darker.side_by_side.dimensions(), (64 * 2 + 8, 32));
        assert_eq!(darker.difference.dimensions(), (64, 32));
    }

    #[test]
    fn cover_crops_the_reference_centre() {
        // A wide reference: red outer thirds, green centre.
        let reference = RgbaImage::from_fn(300, 100, |x, _| {
            if (100..200).contains(&x) {
                image::Rgba([0, 255, 0, 255])
            } else {
                image::Rgba([255, 0, 0, 255])
            }
        });
        let aligned = align(&reference, (50, 50), Fit::Cover);
        assert_eq!(aligned.get_pixel(25, 25).0, [0, 255, 0, 255]);
        let stretched = align(&reference, (50, 50), Fit::Stretch);
        assert_eq!(stretched.get_pixel(2, 25).0[0], 255);
    }
}
