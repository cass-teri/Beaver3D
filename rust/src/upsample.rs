//! Gradient-conditioned 2× super-resolution filters fitted by tools/train_upsampler.py.
use crate::denoise::Rect;
use std::sync::atomic::{AtomicBool, Ordering};

// Written by tools/train_upsampler.py, which prints more digits than f32 keeps.
#[allow(clippy::excessive_precision)]
const FILTERS: [[f32; 9]; 20] = include!("upsample_filters.in");

fn orientation(patch: &[[f32; 4]; 9]) -> usize {
    let luminance = |[r, g, b, _]: [f32; 4]| 0.299 * r + 0.587 * g + 0.114 * b;
    let dx: f32 = luminance(patch[5]) - luminance(patch[3]);
    let dy: f32 = luminance(patch[7]) - luminance(patch[1]);
    let (x, y) = (dx.abs(), dy.abs());
    if x.max(y) < 0.015 {
        0
    } else if x > y * 2. {
        1
    } else if y > x * 2. {
        2
    } else if dx * dy > 0. {
        3
    } else {
        4
    }
}

pub(crate) fn resize<T: Send>(
    source: [usize; 2],
    region: Rect,
    input: impl Fn(usize) -> [f32; 4] + Sync,
    output: impl Fn([f32; 4]) -> T + Sync,
    cancel: &AtomicBool,
) -> Option<Vec<T>> {
    let [width, height] = source;
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    let rows_per_worker = region.height.div_ceil(workers);
    std::thread::scope(|scope| {
        let mut jobs = Vec::new();
        for first in (region.y..region.y + region.height).step_by(rows_per_worker) {
            let input = &input;
            let output = &output;
            jobs.push(scope.spawn(move || {
                let last = (first + rows_per_worker).min(region.y + region.height);
                let mut pixels = Vec::with_capacity((last - first) * region.width);
                for y in first..last {
                    if cancel.load(Ordering::Relaxed) {
                        return None;
                    }
                    for x in region.x..region.x + region.width {
                        let cx = (x / 2) as isize;
                        let cy = (y / 2) as isize;
                        let patch: [[f32; 4]; 9] = std::array::from_fn(|i| {
                            let px =
                                (cx + (i % 3) as isize - 1).clamp(0, width as isize - 1) as usize;
                            let py =
                                (cy + (i / 3) as isize - 1).clamp(0, height as isize - 1) as usize;
                            input(py * width + px)
                        });
                        let phase = (y % 2) * 2 + x % 2;
                        let weights = FILTERS[orientation(&patch) * 4 + phase];
                        let dx = if x % 2 == 0 { 3 } else { 5 };
                        let dy = if y % 2 == 0 { 1 } else { 7 };
                        let diagonal = dx + dy - 4;
                        let alpha = patch[4][3] * 0.5625
                            + (patch[dx][3] + patch[dy][3]) * 0.1875
                            + patch[diagonal][3] * 0.0625;
                        let value = std::array::from_fn(|c| {
                            if c == 3 {
                                return alpha;
                            }
                            let mut sum = 0.;
                            let mut low = f32::INFINITY;
                            let mut high = f32::NEG_INFINITY;
                            for (sample, weight) in patch.iter().zip(weights) {
                                sum += sample[c] * weight;
                                low = low.min(sample[c]);
                                high = high.max(sample[c]);
                            }
                            sum.clamp(low, high)
                        });
                        pixels.push(output(value));
                    }
                }
                Some(pixels)
            }));
        }
        let mut pixels = Vec::with_capacity(region.width * region.height);
        for job in jobs {
            pixels.extend(job.join().ok()??);
        }
        Some(pixels)
    })
}
