//! Conservative guided à-trous reconstruction of linear radiance. Raw samples
//! are immutable. The robust 3x3 prepass plus three 5x5 passes use a 15-pixel halo.
//! Related method: https://doi.org/10.2312/EGGH/HPG10/067-075
use crate::{
    document::*,
    pathtrace::{Film, TraceScene},
    viewport::{Camera, RenderOptions},
};
use eframe::egui::{Color32, ColorImage};
use std::sync::atomic::{AtomicBool, Ordering};
pub const HALO: usize = 15;
pub const TILE: usize = 512;
pub(crate) const EMISSIVE: u32 = 1 << 31;
pub const TRANSMISSIVE: u32 = 1 << 30;
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub enabled: bool,
    pub strength: f32,
    pub start: u32,
    pub interval: u32,
    pub passes: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            strength: 0.5,
            start: 0,
            interval: 0,
            passes: false,
        }
    }
}
impl Settings {
    #[cfg(test)]
    pub fn off() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }
    pub fn active(self) -> bool {
        self.enabled && self.strength.is_finite() && self.strength > 0.
    }
    pub fn update_between(self, previous: u32, sample: u32, final_pass: bool) -> bool {
        if !self.active() || sample < self.start {
            return false;
        }
        if final_pass {
            return true;
        }
        let start = if self.start == 0 { 4 } else { self.start };
        if sample < start {
            return false;
        }
        if previous < start {
            return true;
        }
        match (sample - start).checked_div(self.interval) {
            Some(step) => step > (previous - start) / self.interval,
            None => (previous + 1).next_power_of_two() <= sample,
        }
    }
}
#[derive(Clone, Copy)]
pub struct Guide {
    pub normal: V3,
    pub geometric: V3,
    pub depth: f32,
    pub albedo: V3,
    pub roughness: f32,
    pub tag: u32,
}
impl Guide {
    pub fn background() -> Self {
        Self {
            normal: [0.; 3],
            geometric: [0.; 3],
            depth: 0.,
            albedo: [0.; 3],
            roughness: 0.,
            tag: 0,
        }
    }
    pub fn surface(normal: V3, depth: f32, albedo: V3, material: usize, emissive: bool) -> Self {
        Self {
            normal,
            geometric: normal,
            depth,
            albedo,
            roughness: 0.,
            tag: (material as u32 + 1) | if emissive { EMISSIVE } else { 0 },
        }
    }
    fn filterable(self) -> bool {
        self.tag != 0 && self.tag & EMISSIVE == 0
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}
impl Rect {
    pub fn full(size: [usize; 2]) -> Self {
        Self {
            x: 0,
            y: 0,
            width: size[0],
            height: size[1],
        }
    }
    pub fn size(self) -> [usize; 2] {
        [self.width, self.height]
    }
    pub fn contains(self, x: usize, y: usize) -> bool {
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }

    pub fn aligned(self, size: [usize; 2], group: usize) -> Self {
        let x = self.x / group * group;
        let y = self.y / group * group;
        let right = ((self.x + self.width).div_ceil(group) * group).min(size[0]);
        let bottom = ((self.y + self.height).div_ceil(group) * group).min(size[1]);
        Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }

    pub fn rows(self, stride: usize) -> impl Iterator<Item = std::ops::Range<usize>> {
        (self.y..self.y + self.height).map(move |y| {
            let start = y * stride + self.x;
            start..start + self.width
        })
    }

    pub fn crop<T: Copy>(self, size: [usize; 2], pixels: Vec<T>) -> Vec<T> {
        if self == Self::full(size) {
            pixels
        } else {
            self.rows(size[0])
                .flat_map(|row| pixels[row].iter().copied())
                .collect()
        }
    }

    pub fn crop_image(self, image: ColorImage) -> ColorImage {
        if self == Self::full(image.size) {
            image
        } else {
            ColorImage::new(self.size(), self.crop(image.size, image.pixels))
        }
    }

    pub fn expanded(self, size: [usize; 2], halo: usize) -> Self {
        let x = self.x.saturating_sub(halo);
        let y = self.y.saturating_sub(halo);
        Self {
            x,
            y,
            width: (self.x + self.width + halo).min(size[0]) - x,
            height: (self.y + self.height + halo).min(size[1]) - y,
        }
    }
}
pub struct RenderImages {
    pub raw: ColorImage,
    pub filtered: Option<ColorImage>,
}
impl RenderImages {
    pub fn raw(image: ColorImage) -> Self {
        Self {
            raw: image,
            filtered: None,
        }
    }
}
fn luminance(v: [f32; 4]) -> f32 {
    v[0] * 0.2126 + v[1] * 0.7152 + v[2] * 0.0722
}
fn guide_weight(a: Guide, b: Guide, step: usize) -> f32 {
    if a.tag != b.tag || !b.filterable() {
        return 0.;
    }
    let normal = dot(a.normal, b.normal).clamp(0., 1.).powi(128);
    let depth = (a.depth - b.depth).abs() / (0.005 * a.depth.abs() * step as f32).max(1e-4);
    let color = sub(a.albedo, b.albedo);
    let surface = 32. * (dot(color, color).sqrt() + (a.roughness - b.roughness).abs());
    normal * (-depth - surface).exp()
}
pub(crate) fn signal([r, g, b]: V3) -> V3 {
    [luminance([r, g, b, 0.]), r - g, b - g]
}

#[derive(Clone, Copy, Default)]
struct Estimate {
    color: V3,
    variance: V3,
}

fn range_weight(center: V3, neighbor: V3, a: V3, b: V3) -> f32 {
    // Compare the contrast against the variance of the difference. A relative
    // floor avoids freezing low-amplitude noise when the variance is undersampled.
    let floor = 1e-5 + 0.01 * center[0].max(neighbor[0]).max(0.);
    let floor = floor * floor;
    let mut similarity: f32 = 1.;
    for c in 0..3 {
        let noise = 4. * (a[c] + b[c]);
        let delta = center[c] - neighbor[c];
        let difference = delta * delta;
        if difference > noise {
            similarity = similarity.min((noise + floor) / (difference + floor));
        }
    }
    similarity * similarity
}

fn clean_shadow_chroma(
    estimate: Estimate,
    index: usize,
    [width, height]: [usize; 2],
    source: &[Estimate],
    guides: &[Guide],
    eligible: &[bool],
) -> V3 {
    let feature = signal(estimate.color);
    let luma = feature[0];
    let chroma_variance = estimate.variance[1].max(estimate.variance[2]);
    if luma <= 0. || luma >= 0.16 || chroma_variance < (0.04 * luma).powi(2) {
        return estimate.color;
    }
    let x = index % width;
    let y = index / width;
    let mut anchor = guides[index];
    anchor.normal = anchor.geometric;
    let mut color = [0.; 3];
    let mut total = 0.;
    // Use the firefly-suppressed input here. Its two-pixel neighborhood
    // fits inside the halo already needed by the three wavelet passes.
    for qy in y.saturating_sub(2)..=(y + 2).min(height - 1) {
        for qx in x.saturating_sub(2)..=(x + 2).min(width - 1) {
            let q = qy * width + qx;
            if q == index || !eligible[q] {
                continue;
            }
            let neighbor = source[q];
            let other_luma = signal(neighbor.color)[0];
            if other_luma < luma * 0.5 || other_luma > luma * 2. {
                continue;
            }
            let mut guide = guides[q];
            guide.normal = guide.geometric;
            let geometry = guide_weight(anchor, guide, 2);
            if geometry < 1e-6 {
                continue;
            }
            // Match luminance before comparing or blending the color.
            let scale = luma / other_luma;
            let matched = mul(neighbor.color, scale);
            let variance = mul(neighbor.variance, scale * scale);
            let range = range_weight(feature, signal(matched), estimate.variance, variance);
            let distance = (x.abs_diff(qx) + y.abs_diff(qy)) as f32;
            let weight = geometry * range / (1. + distance);
            color = add(color, mul(matched, weight));
            total += weight;
        }
    }
    if total < 0.05 {
        return estimate.color;
    }
    let mix = 1. - luma / 0.16;
    add(
        estimate.color,
        mul(sub(mul(color, total.recip()), estimate.color), mix),
    )
}

fn filter_beauty(
    film: &Film,
    guides: &[Guide],
    strength: f32,
    cancel: &AtomicBool,
) -> Option<Vec<[f32; 4]>> {
    let raw = film.accumulation();
    let [width, height] = film.size;
    assert_eq!(raw.len(), guides.len());
    let mut eligible = Vec::with_capacity(raw.len());
    let mut current = Vec::with_capacity(raw.len());
    for (index, pixel) in raw.iter().enumerate() {
        if index % 1024 == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        let count = film.sample_count(index);
        eligible.push(guides[index].filterable() && pixel.beauty[3] >= count * 0.999);
        let mean = std::array::from_fn(|c| (pixel.beauty[c] - pixel.transmission[c]) / count);
        let feature = signal(mean);
        let variance = if count > 1. {
            std::array::from_fn(|c| {
                (pixel.base_moments[c] / count - feature[c] * feature[c]).max(0.) / (count - 1.)
            })
        } else {
            [(0.03 + 0.18 * feature[0].max(0.)).powi(2); 3]
        };
        current.push(Estimate {
            color: std::array::from_fn(|c| {
                let base = pixel.beauty[c] - pixel.transmission[c];
                let base = if pixel.transmission[3] > 0. {
                    base.max(0.)
                } else {
                    base
                };
                base / pixel.beauty[3].max(1e-20)
            }),
            variance,
        });
    }

    // Suppress isolated fireflies only where repeated camera samples disagree.
    let mut robust = current.clone();
    for (index, estimate) in robust.iter_mut().enumerate() {
        if index % 1024 == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        let luma = signal(estimate.color)[0];
        if !eligible[index] || luma <= 0. || estimate.variance[0] < (0.2 * luma).powi(2) {
            continue;
        }
        let x = index % width;
        let y = index / width;
        let mut samples = [0.; 9];
        let mut len = 0;
        for qy in y.saturating_sub(1)..=(y + 1).min(height - 1) {
            for qx in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                let q = qy * width + qx;
                if eligible[q] && guide_weight(guides[index], guides[q], 1) > 0.5 {
                    samples[len] = signal(current[q].color)[0];
                    len += 1;
                }
            }
        }
        if len >= 5 {
            let samples = &mut samples[..len];
            samples.sort_unstable_by(f32::total_cmp);
            let median = samples[len / 2];
            for sample in samples.iter_mut() {
                *sample = (*sample - median).abs();
            }
            samples.sort_unstable_by(f32::total_cmp);
            let threshold = if guides[index].tag & TRANSMISSIVE != 0 {
                16.
            } else {
                8.
            };
            let limit = median + threshold * samples[len / 2].max(median * 0.05).max(1e-4);
            if luma > limit {
                let scale = limit.max(0.) / luma;
                estimate.color = mul(estimate.color, scale);
                estimate.variance = mul(estimate.variance, scale * scale);
            }
        }
    }
    current.copy_from_slice(&robust);

    let mut next = vec![Estimate::default(); raw.len()];
    let workers =
        std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1).clamp(1, 8));
    let chunk = raw.len().div_ceil(workers).max(1);
    for step in [1, 2, 4] {
        let complete = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for (part, destination) in next.chunks_mut(chunk).enumerate() {
                let input = &current;
                let eligible = &eligible;
                let robust = &robust;
                handles.push(scope.spawn(move || {
                    let kernel = [1., 4., 6., 4., 1.];
                    for (offset, output) in destination.iter_mut().enumerate() {
                        if offset % 16 == 0 && cancel.load(Ordering::Relaxed) {
                            return false;
                        }
                        let index = part * chunk + offset;
                        let center = input[index];
                        *output = center;
                        let guide = guides[index];
                        if !eligible[index] || (guide.tag & TRANSMISSIVE != 0 && step > 2) {
                            continue;
                        }
                        let x = index % width;
                        let y = index / width;
                        let feature = signal(center.color);
                        let mut color_delta = [0.; 3];
                        let mut variance = [0.; 3];
                        let mut total = 0.;
                        for (ky, wy) in kernel.iter().enumerate() {
                            let qy = y as isize + (ky as isize - 2) * step as isize;
                            if !(0..height as isize).contains(&qy) {
                                continue;
                            }
                            for (kx, wx) in kernel.iter().enumerate() {
                                let qx = x as isize + (kx as isize - 2) * step as isize;
                                if !(0..width as isize).contains(&qx) {
                                    continue;
                                }
                                let q = qy as usize * width + qx as usize;
                                if !eligible[q] {
                                    continue;
                                }
                                let geometry = guide_weight(guide, guides[q], step);
                                if geometry < 1e-8 {
                                    continue;
                                }
                                let neighbor = input[q];
                                let range = range_weight(
                                    feature,
                                    signal(neighbor.color),
                                    center.variance,
                                    neighbor.variance,
                                );
                                let weight = wx * wy * geometry * range;
                                for c in 0..3 {
                                    color_delta[c] +=
                                        (neighbor.color[c] - center.color[c]) * weight;
                                    variance[c] += neighbor.variance[c] * weight * weight;
                                }
                                total += weight;
                            }
                        }
                        if total > 0. {
                            output.color = add(center.color, mul(color_delta, total.recip()));
                            // The estimates become correlated after spatial filtering.
                            output.variance = std::array::from_fn(|c| {
                                (variance[c] / (total * total)).max(center.variance[c] * 0.25)
                            });
                        }
                        if step == 4 {
                            output.color = clean_shadow_chroma(
                                *output, index, film.size, robust, guides, eligible,
                            );
                        }
                    }
                    true
                }));
            }
            handles
                .into_iter()
                .all(|handle| handle.join().unwrap_or(false))
        });
        if !complete || cancel.load(Ordering::Relaxed) {
            return None;
        }
        std::mem::swap(&mut current, &mut next);
    }

    let mix = 1. - (1. - strength).powi(2);
    let mut pixels = Vec::with_capacity(raw.len());
    for (i, estimate) in current.iter().enumerate() {
        if i % 1024 == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        let pixel = raw[i];
        let mut value = pixel.beauty;
        if eligible[i] {
            for (c, output) in value[..3].iter_mut().enumerate() {
                let base = robust[i].color[c];
                let filtered = base + (estimate.color[c] - base) * mix;
                *output = filtered * pixel.beauty[3] + pixel.transmission[c];
            }
        }
        pixels.push(value);
    }
    Some(pixels)
}
// The same surface can have noisy refraction and a sharp, stable reflection.
// Guide the transmission signal with geometry and its measured sampling error.
fn transmission_weight(a: Guide, b: Guide, step: usize) -> f32 {
    if a.tag != b.tag || !b.filterable() {
        return 0.;
    }
    let glass = a.tag & TRANSMISSIVE != 0;
    let normal = dot(a.geometric, b.geometric).clamp(0., 1.).powi(24);
    let depth_scale = if glass { 0.02 } else { 0.01 };
    let depth =
        (-(a.depth - b.depth).abs() / (depth_scale * a.depth.abs() * step as f32).max(1e-4)).exp();
    let albedo = if glass {
        1.
    } else {
        let difference = sub(a.albedo, b.albedo);
        (-16. * dot(difference, difference).sqrt()).exp()
    };
    normal * depth * albedo
}

fn filter_transmission(
    film: &Film,
    guides: &[Guide],
    cancel: &AtomicBool,
) -> Option<Vec<[f32; 4]>> {
    let raw = film.accumulation();
    let eligible = |index: usize| {
        guides[index].filterable() && raw[index].beauty[3] >= film.sample_count(index) * 0.999
    };
    let mut current: Vec<[f32; 4]> = raw
        .iter()
        .enumerate()
        .map(|(index, pixel)| {
            let count = film.sample_count(index);
            let mut value = pixel.transmission.map(|v| v / count);
            let mean2 = luminance(value).powi(2);
            // Variance of the mean, including camera samples with no transmission.
            value[3] = if count > 1. {
                (value[3] - mean2).max(0.) / (count - 1.)
            } else {
                mean2
            };
            value
        })
        .collect();
    let mut next = current.clone();
    let workers =
        std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1).clamp(1, 8));
    let chunk = raw.len().div_ceil(workers).max(1);
    let [width, height] = film.size;
    // Support reaches 14 pixels, within the shared 15-pixel tile halo.
    for step in [1, 2, 4] {
        let complete = std::thread::scope(|scope| {
            let mut handles = vec![];
            for (part, destination) in next.chunks_mut(chunk).enumerate() {
                let input = &current;
                handles.push(scope.spawn(move || {
                    let kernel = [1., 4., 6., 4., 1.];
                    for (offset, output) in destination.iter_mut().enumerate() {
                        if offset % 16 == 0 && cancel.load(Ordering::Relaxed) {
                            return false;
                        }
                        let index = part * chunk + offset;
                        let center = input[index];
                        let center_luma = luminance(center);
                        *output = center;
                        if !eligible(index) {
                            continue;
                        }
                        let x = index % width;
                        let y = index / width;
                        let mut radiance = [0.; 3];
                        let mut variance = 0.;
                        let mut total = 0.;
                        for (ky, wy) in kernel.iter().enumerate() {
                            let qy = y as isize + (ky as isize - 2) * step as isize;
                            if !(0..height as isize).contains(&qy) {
                                continue;
                            }
                            for (kx, wx) in kernel.iter().enumerate() {
                                let qx = x as isize + (kx as isize - 2) * step as isize;
                                if !(0..width as isize).contains(&qx) {
                                    continue;
                                }
                                let q = qy as usize * width + qx as usize;
                                if !eligible(q) {
                                    continue;
                                }
                                let geometry = transmission_weight(guides[index], guides[q], step);
                                if geometry < 1e-6 {
                                    continue;
                                }
                                let neighbor = input[q];
                                let neighbor_luma = luminance(neighbor);
                                let uncertainty = (center[3] + neighbor[3]).sqrt();
                                let contrast = ((center_luma - neighbor_luma).abs()
                                    - 2. * uncertainty)
                                    .max(0.);
                                let scale =
                                    uncertainty + 0.08 * center_luma.max(neighbor_luma) + 1e-5;
                                let range = (-contrast / scale).exp();
                                let weight = wx * wy * geometry * range;
                                for c in 0..3 {
                                    radiance[c] += weight * neighbor[c];
                                }
                                variance += weight * weight * neighbor[3];
                                total += weight;
                            }
                        }
                        if total > 0. {
                            for c in 0..3 {
                                output[c] = radiance[c] / total;
                            }
                            // Neighboring estimates become correlated after the first pass.
                            output[3] = (variance / (total * total)).max(center[3] * 0.25);
                        }
                    }
                    true
                }));
            }
            handles.into_iter().all(|h| h.join().unwrap_or(false))
        });
        if !complete || cancel.load(Ordering::Relaxed) {
            return None;
        }
        std::mem::swap(&mut current, &mut next);
    }
    Some(current)
}

pub(crate) fn reconstruct_pixels(
    film: &Film,
    guides: &[Guide],
    settings: Settings,
    cancel: &AtomicBool,
) -> Option<Vec<[f32; 4]>> {
    let raw = film.accumulation();
    if !settings.active() {
        return (!cancel.load(Ordering::Relaxed)).then(|| raw.iter().map(|p| p.beauty).collect());
    }
    let strength = settings.strength.clamp(0., 1.);
    let mut pixels = filter_beauty(film, guides, strength, cancel)?;
    let has_transmission = raw.iter().any(|pixel| pixel.transmission[3] > 0.);
    if has_transmission {
        let transmission = filter_transmission(film, guides, cancel)?;
        let strength = 1. - (1. - strength).powi(3);
        for (index, (value, filtered)) in pixels.iter_mut().zip(transmission).enumerate() {
            if index % 1024 == 0 && cancel.load(Ordering::Relaxed) {
                return None;
            }
            let pixel = raw[index];
            let count = film.sample_count(index);
            if !guides[index].filterable() || pixel.beauty[3] < count * 0.999 {
                *value = pixel.beauty;
                continue;
            }
            for c in 0..3 {
                value[c] += strength * (count * filtered[c] - pixel.transmission[c]);
            }
        }
    }
    Some(pixels)
}
pub fn reconstruct(
    film: &Film,
    guides: &[Guide],
    options: &RenderOptions,
    settings: Settings,
    cancel: &AtomicBool,
) -> Option<ColorImage> {
    if !settings.active() {
        return (!cancel.load(Ordering::Relaxed)).then(|| film.image(options));
    }
    let pixels = reconstruct_pixels(film, guides, settings, cancel)?;
    Some(film.image_from(film.size, pixels.into_iter().enumerate(), options))
}

pub fn copy_core(destination: &mut ColorImage, tile: &ColorImage, rendered: Rect, core: Rect) {
    assert_eq!(tile.size, rendered.size());
    for row in 0..core.height {
        let src = (core.y - rendered.y + row) * rendered.width + core.x - rendered.x;
        let dst = (core.y + row) * destination.size[0] + core.x;
        destination.pixels[dst..dst + core.width]
            .copy_from_slice(&tile.pixels[src..src + core.width]);
    }
}
/// CPU exports are reconstructed in overlapping tiles to bound auxiliary memory.
#[allow(clippy::too_many_arguments)]
pub fn export_image(
    film: &Film,
    scene: &TraceScene,
    camera: &Camera,
    options: &RenderOptions,
    settings: Settings,
    region: Rect,
    mut linear: Option<&mut [[f32; 4]]>,
    cancel: &AtomicBool,
) -> Option<ColorImage> {
    let mut settings = settings;
    settings.enabled = settings.update_between(0, film.samples, true);
    let finish = options.style_finish();
    let style_halo = finish.halo(film.size);
    let image_halo = style_halo + options.post_process.halo(film.size);
    if !settings.active() && image_halo == 0 {
        return (!cancel.load(Ordering::Relaxed)).then(|| film.image(options));
    }
    let halo = image_halo + if settings.active() { HALO } else { 0 };
    let mut image = ColorImage::filled(film.size, Color32::TRANSPARENT);
    let right = region.x + region.width;
    let bottom = region.y + region.height;
    for y in (region.y..bottom).step_by(TILE) {
        for x in (region.x..right).step_by(TILE) {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let core = Rect {
                x,
                y,
                width: (right - x).min(TILE),
                height: (bottom - y).min(TILE),
            };
            let rect = core.expanded(film.size, halo);
            let tile = film.tile(rect);
            let guides = if settings.active() || style_halo > 0 {
                Some(scene.guide_tile(camera, options, film.size, rect, cancel)?)
            } else {
                None
            };
            let filtered = if settings.active() {
                let pixels =
                    reconstruct_pixels(&tile, guides.as_deref().unwrap(), settings, cancel)?;
                if let Some(linear) = linear.as_deref_mut() {
                    for (row, destination) in core.rows(film.size[0]).enumerate() {
                        let start = (core.y - rect.y + row) * rect.width + core.x - rect.x;
                        for (index, dst) in (start..start + core.width).zip(destination) {
                            linear[dst] = tile.linear_from(index, pixels[index], options);
                        }
                    }
                }
                tile.image_from(tile.size, pixels.into_iter().enumerate(), options)
            } else {
                tile.image(options)
            };
            let filtered = crate::style_finish::from_guides(
                filtered,
                finish,
                film.size,
                rect,
                guides.as_deref(),
                cancel,
            )?;
            copy_core(&mut image, &filtered, rect, core);
        }
    }
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pathtrace::FilmPixel;

    fn measured_pixel(beauty: [f32; 4], samples: u32, standard_error: V3) -> FilmPixel {
        let count = samples as f32;
        let mean = signal(std::array::from_fn(|c| beauty[c] / count));
        let mut pixel = FilmPixel {
            beauty,
            ..FilmPixel::default()
        };
        for c in 0..3 {
            pixel.base_moments[c] =
                count * (mean[c].powi(2) + (count - 1.) * standard_error[c].powi(2));
        }
        pixel
    }

    fn filter(
        size: [usize; 2],
        raw: &[[f32; 4]],
        samples: u32,
        guides: &[Guide],
        settings: Settings,
        cancel: &AtomicBool,
    ) -> Option<Vec<[f32; 4]>> {
        let pixels = raw
            .iter()
            .map(|&beauty| {
                let scale = luminance(beauty) / samples as f32;
                measured_pixel(beauty, samples, mul([0.2, 0.6, 0.35], scale))
            })
            .collect();
        reconstruct_pixels(
            &Film::from_accumulation(size, samples, pixels),
            guides,
            settings,
            cancel,
        )
    }

    #[test]
    fn transmission_filter_recovers_sparse_green_light_within_surface_boundaries() {
        let size = [48, 24];
        let mut raw = Vec::new();
        let mut guides = Vec::new();
        let tint = [0.08, 1., 0.15];
        let samples = 16;
        for y in 0..size[1] {
            for x in 0..size[0] {
                let on_glass = x < 16;
                let receiver = (16..40).contains(&x);
                // A rare path is the only estimate of transmission in this pixel.
                let weight = if (on_glass || receiver) && (x + y * 3) % 5 == 0 {
                    5. * samples as f32
                } else {
                    0.
                };
                let [r, g, b] = mul(tint, weight);
                raw.push(crate::pathtrace::FilmPixel {
                    beauty: [r, g, b, samples as f32],
                    transmission: [r, g, b, dot([r, g, b], [0.2126, 0.7152, 0.0722]).powi(2)],
                    ..FilmPixel::default()
                });
                let mut guide = Guide::surface(
                    if on_glass && x % 2 == 0 {
                        [1., 0., 0.]
                    } else {
                        [0., 0., 1.]
                    },
                    2.,
                    [0.5; 3],
                    if on_glass {
                        0
                    } else if receiver {
                        1
                    } else {
                        2
                    },
                    false,
                );
                guide.geometric = [0., 0., 1.];
                if on_glass {
                    guide.tag |= TRANSMISSIVE;
                }
                guides.push(guide);
            }
        }
        let cancel = AtomicBool::new(false);
        let film = Film::from_accumulation(size, samples, raw);
        let filtered = filter_transmission(&film, &guides, &cancel).unwrap();
        for columns in [3..13, 20..36] {
            let light: Vec<_> = (4..20)
                .flat_map(|y| columns.clone().map(move |x| y * size[0] + x))
                .map(|i| filtered[i][1])
                .collect();
            let mean = light.iter().sum::<f32>() / light.len() as f32;
            let mse = light.iter().map(|v| (v - 1.).powi(2)).sum::<f32>() / light.len() as f32;
            assert!((mean - 1.).abs() < 0.1, "Transmission lost energy: {mean}");
            assert!(mse < 0.05, "Residual transmission variance: {mse}");
        }
        assert!(
            filtered
                .chunks_exact(size[0])
                .all(|row| row[40..].iter().all(|v| v[1] == 0.))
        );
    }

    fn image(size: [usize; 2], samples: u32) -> (Vec<[f32; 4]>, Vec<Guide>) {
        let raw = (0..size[0] * size[1])
            .map(|i| {
                let noise = std::array::from_fn::<_, 3, _>(|c| {
                    let v = (i as u32)
                        .wrapping_mul(747796405)
                        .wrapping_add(c as u32 * 28913 + 1103515245);
                    ((v ^ (v >> 13)).wrapping_mul(277803737) >> 9) as f32 / 8388608. - 0.5
                });
                [
                    (1. + noise[0] * 0.6) * samples as f32,
                    (0.5 + noise[1] * 0.3) * samples as f32,
                    (0.25 + noise[2] * 0.15) * samples as f32,
                    samples as f32,
                ]
            })
            .collect();
        let guides = vec![Guide::surface([0., 0., 1.], 2., [0.5; 3], 0, false); size[0] * size[1]];
        (raw, guides)
    }
    #[test]
    fn reduces_noise_without_mutating_accumulation() {
        let size = [64, 48];
        let (raw, guides) = image(size, 8);
        let original = raw.clone();
        let filtered = filter(
            size,
            &raw,
            8,
            &guides,
            Settings {
                strength: 1.,
                ..Default::default()
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        let mse = |pixels: &[[f32; 4]]| {
            pixels
                .iter()
                .map(|p| {
                    ((p[0] / 8. - 1.).powi(2)
                        + (p[1] / 8. - 0.5).powi(2)
                        + (p[2] / 8. - 0.25).powi(2))
                        / 3.
                })
                .sum::<f32>()
                / pixels.len() as f32
        };
        assert!(
            mse(&filtered) < mse(&raw) * 0.25,
            "raw {} filtered {}",
            mse(&raw),
            mse(&filtered)
        );
        assert_eq!(raw, original);
    }
    #[test]
    fn retains_fine_low_contrast_texture_with_noise() {
        let size = [32, 32];
        let (noise, _) = image(size, 8);
        let mut raw = Vec::new();
        let mut guides = Vec::new();
        for i in 0..noise.len() {
            let level = if (i % 32 + i / 32) % 2 == 0 {
                0.45
            } else {
                0.55
            };
            let jitter = (noise[i][0] / 8. - 1.) * 0.04;
            raw.push([(level + jitter) * 8.; 4]);
            raw[i][3] = 8.;
            guides.push(Guide::surface([0., 0., 1.], 2., [level; 3], 0, false));
        }
        let output = filter(
            size,
            &raw,
            8,
            &guides,
            Settings {
                strength: 1.,
                ..Default::default()
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        let mut low = 0.;
        let mut high = 0.;
        for (i, p) in output.iter().enumerate() {
            if (i % 32 + i / 32) % 2 == 0 {
                low += p[0] / 8.;
            } else {
                high += p[0] / 8.;
            }
        }
        assert!(
            (high - low) / 512. > 0.09,
            "Single-pixel texture must retain at least 90% contrast"
        );
    }
    #[test]
    fn separates_shadow_color_noise_from_fine_lighting_detail() {
        let size = [48, 48];
        let samples = 64;
        let (noise, guides) = image(size, samples);
        let count = samples as f32;
        let mut truth = Vec::new();
        let mut pixels = Vec::new();
        for (i, jitter) in noise.iter().enumerate() {
            let level = if i % 2 == 0 { 0.010 } else { 0.0104 };
            let tint = if i / size[0] < 24 { 0.003 } else { -0.003 };
            let color = [level + tint, level - tint * (0.2126 / 0.7152), level];
            truth.push(color);
            let speckle = (jitter[0] / count - 1.) * 0.006;
            let value = [
                color[0] + speckle,
                color[1] - speckle * (0.2126 / 0.7152),
                color[2],
            ];
            pixels.push(measured_pixel(
                [value[0] * count, value[1] * count, value[2] * count, count],
                samples,
                [0.000025, 0.0014, 0.0004],
            ));
        }
        let film = Film::from_accumulation(size, samples, pixels);
        let filtered =
            reconstruct_pixels(&film, &guides, Settings::default(), &AtomicBool::new(false))
                .unwrap();
        let mut noisy_error = 0.;
        let mut filtered_error = 0.;
        let mut luminance_error: f32 = 0.;
        for ((pixel, value), expected) in film.accumulation().iter().zip(filtered).zip(truth) {
            noisy_error += (pixel.beauty[0] / count - expected[0]).powi(2);
            filtered_error += (value[0] / count - expected[0]).powi(2);
            luminance_error =
                luminance_error.max((luminance(value) / count - signal(expected)[0]).abs());
        }
        assert!(
            filtered_error / noisy_error < 0.18,
            "Residual color error: {}",
            filtered_error / noisy_error
        );
        assert!(
            luminance_error < 0.00002,
            "Peak luminance error: {luminance_error}"
        );
    }

    #[test]
    fn cleans_shadow_speckle_across_a_shading_normal_discontinuity() {
        let size = [32, 32];
        let samples = 128;
        let count = samples as f32;
        let isolated = 16 * size[0] + 16;
        let stable = 4 * size[0] + 4;
        let mut guides =
            vec![Guide::surface([0., 0., 1.], 2., [0.5; 3], 0, false); size[0] * size[1]];
        // A normal map changes shading normals without changing the receiver's geometry.
        guides[isolated].normal = [1., 0., 0.];
        guides[stable].normal = [1., 0., 0.];
        let pixels = (0..guides.len())
            .map(|i| {
                let luma = if i % 2 == 0 { 0.010 } else { 0.0104 };
                let tint = if i == isolated || i == stable {
                    0.002
                } else {
                    0.
                };
                measured_pixel(
                    [
                        (luma + tint) * count,
                        (luma - tint * (0.2126 / 0.7152)) * count,
                        luma * count,
                        count,
                    ],
                    samples,
                    if i == isolated {
                        [0., 0.0015, 0.0004]
                    } else {
                        [0.; 3]
                    },
                )
            })
            .collect();
        let film = Film::from_accumulation(size, samples, pixels);
        let filtered =
            reconstruct_pixels(&film, &guides, Settings::default(), &AtomicBool::new(false))
                .unwrap();
        let red_error = (filtered[isolated][0] / count - 0.010).abs();
        assert!(red_error < 0.00075, "Residual shadow speckle: {red_error}");
        assert!((filtered[stable][0] / count - 0.012).abs() < 1e-7);
        let luma_error = (luminance(filtered[isolated]) / count - 0.010).abs();
        assert!(
            luma_error < 1e-7,
            "Shadow luminance changed by {luma_error}"
        );
    }

    #[test]
    fn off_and_zero_strength_are_bit_exact() {
        let (raw, guides) = image([16, 16], 8);
        let cancel = AtomicBool::new(false);
        for settings in [
            Settings::off(),
            Settings {
                enabled: true,
                strength: 0.,
                ..Default::default()
            },
        ] {
            assert_eq!(
                filter([16, 16], &raw, 8, &guides, settings, &cancel).unwrap(),
                raw
            );
        }
    }
    #[test]
    fn alpha_background_partial_coverage_and_emitters_are_preserved() {
        let (mut raw, mut guides) = image([16, 16], 8);
        raw[1] = [0.; 4];
        guides[1] = Guide::background();
        raw[2] = [2., 1., 0.5, 4.];
        raw[3] = [80., 40., 20., 8.];
        guides[3] = Guide::surface([0., 0., 1.], 2., [1.; 3], 0, true);
        let result = filter(
            [16, 16],
            &raw,
            8,
            &guides,
            Settings::default(),
            &AtomicBool::new(false),
        )
        .unwrap();
        for i in [1, 2, 3] {
            assert_eq!(result[i], raw[i]);
        }
        for (a, b) in raw.iter().zip(&result) {
            assert_eq!(a[3], b[3]);
        }
    }
    #[test]
    fn constant_fields_and_tiny_images_remain_constant() {
        for size in [[1, 1], [1, 17], [19, 1], [17, 13]] {
            let raw = vec![[8., 4., 2., 8.]; size[0] * size[1]];
            let guides = vec![Guide::surface([0., 0., 1.], 2., [0.5; 3], 0, false); raw.len()];
            let result = filter(
                size,
                &raw,
                8,
                &guides,
                Settings {
                    strength: 1.,
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(result, raw);
        }
    }
    #[test]
    fn respects_each_guide_discontinuity() {
        let size = [32, 16];
        for mode in 0..5 {
            let mut raw = vec![[0.2, 0.2, 0.2, 8.]; size[0] * size[1]];
            let mut guides = vec![Guide::surface([0., 0., 1.], 2., [0.5; 3], 0, false); raw.len()];
            for y in 0..size[1] {
                for x in 16..size[0] {
                    let i = y * size[0] + x;
                    raw[i] = [8., 8., 8., 8.];
                    match mode {
                        0 => guides[i].tag = 2,
                        1 => guides[i].normal = [1., 0., 0.],
                        2 => guides[i].depth = 20.,
                        3 => guides[i].albedo = [0., 1., 0.],
                        _ => guides[i].roughness = 0.4,
                    }
                }
            }
            let output = filter(
                size,
                &raw,
                8,
                &guides,
                Settings {
                    strength: 1.,
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
            for i in 0..raw.len() {
                assert!(
                    (output[i][0] - raw[i][0]).abs() < 0.002,
                    "guide {mode}, pixel {i}: {}",
                    output[i][0]
                );
            }
        }
    }
    #[test]
    fn halo_tiles_match_full_frame_without_seams() {
        let size = [65, 49];
        let (mut raw, guides) = image(size, 8);
        for pixel in &mut raw {
            for channel in &mut pixel[..3] {
                *channel *= 0.02;
            }
        }
        let settings = Settings::default();
        let cancel = AtomicBool::new(false);
        let expected = filter(size, &raw, 8, &guides, settings, &cancel).unwrap();
        let mut tiled = vec![[0.; 4]; raw.len()];
        for y in (0..size[1]).step_by(16) {
            for x in (0..size[0]).step_by(16) {
                let core = Rect {
                    x,
                    y,
                    width: (size[0] - x).min(16),
                    height: (size[1] - y).min(16),
                };
                let r = core.expanded(size, HALO);
                let mut input = vec![];
                let mut g = vec![];
                for row in 0..r.height {
                    let start = (r.y + row) * size[0] + r.x;
                    input.extend_from_slice(&raw[start..start + r.width]);
                    g.extend_from_slice(&guides[start..start + r.width]);
                }
                let tile = filter(r.size(), &input, 8, &g, settings, &cancel).unwrap();
                for row in 0..core.height {
                    let src = (core.y - r.y + row) * r.width + core.x - r.x;
                    let dst = (core.y + row) * size[0] + core.x;
                    tiled[dst..dst + core.width].copy_from_slice(&tile[src..src + core.width]);
                }
            }
        }
        assert_eq!(tiled, expected);
    }
    #[test]
    fn cancellation_and_progress_schedule() {
        let (raw, guides) = image([16, 16], 8);
        assert!(
            filter(
                [16, 16],
                &raw,
                8,
                &guides,
                Settings::default(),
                &AtomicBool::new(true)
            )
            .is_none()
        );
        let settings = Settings::default();
        assert!(settings.update_between(3, 4, false));
        assert!(settings.update_between(7, 8, false));
        assert!(!settings.update_between(11, 12, false));
        assert!(settings.update_between(11, 12, true));
        let scheduled = Settings {
            start: 6,
            interval: 4,
            ..settings
        };
        assert!(!scheduled.update_between(0, 5, true));
        assert!(scheduled.update_between(4, 7, false));
        assert!(!scheduled.update_between(7, 9, false));
        assert!(scheduled.update_between(9, 12, false));
        assert!(scheduled.update_between(12, 13, true));
    }
    #[test]
    fn reconstruction_suppresses_fireflies_without_changing_raw_or_bypass() {
        let size = [16, 16];
        let mut raw = vec![[64., 64., 64., 64.]; 256];
        raw[8 * 16 + 8] = [64000., 64000., 64000., 64.];
        let stable = 4 * 16 + 4;
        let firefly = 8 * 16 + 8;
        raw[stable] = raw[firefly];
        let pixels: Vec<_> = raw
            .iter()
            .enumerate()
            .map(|(i, &value)| {
                let error = if i == firefly { [999.; 3] } else { [0.; 3] };
                measured_pixel(value, 64, error)
            })
            .collect();
        let film = Film::from_accumulation(size, 64, pixels.clone());
        let guides = vec![Guide::surface([0., 0., 1.], 1., [1.; 3], 0, false); 256];
        let cancel = AtomicBool::new(false);
        let result = reconstruct_pixels(&film, &guides, Settings::default(), &cancel).unwrap();
        assert!(result[firefly][0] < 64. * 3.);
        assert!(result[stable][0] > raw[stable][0] * 0.99);
        assert_eq!(film.accumulation(), &pixels);
        assert_eq!(
            reconstruct_pixels(
                &film,
                &guides,
                Settings {
                    strength: 0.,
                    ..Settings::default()
                },
                &cancel
            )
            .unwrap(),
            raw
        );
        for (a, b) in result.iter().zip(&raw) {
            assert_eq!(a[3], b[3]);
        }
    }
}
