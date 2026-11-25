//! Solid-angle-correct lat-long importance sampling with a uniform support floor.
use crate::{assets::ImageMap, document::*};
use std::f32::consts::{PI, TAU};
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Cell {
    pub cdf: f32,
    pub pdf: f32,
}
pub struct Distribution {
    pub cells: Vec<Cell>,
    pub width: usize,
    pub height: usize,
}
impl Distribution {
    pub fn new(image: &ImageMap) -> Self {
        let factor = (256. / image.width.max(image.height) as f64).min(1.);
        let width = (image.width as f64 * factor).round().max(1.) as usize;
        let height = (image.height as f64 * factor).round().max(1.) as usize;
        let mut weights = vec![0_f64; width * height];
        let mut areas = Vec::with_capacity(height);
        let mut total = 0_f64;
        for y in 0..height {
            areas.push(
                std::f64::consts::TAU / width as f64
                    * ((std::f64::consts::PI * y as f64 / height as f64).cos()
                        - (std::f64::consts::PI * (y + 1) as f64 / height as f64).cos()),
            );
        }
        // Integrate every source texel, so a sub-grid sun still contributes power.
        for y in 0..image.height {
            let area = std::f64::consts::TAU / image.width as f64
                * ((std::f64::consts::PI * y as f64 / image.height as f64).cos()
                    - (std::f64::consts::PI * (y + 1) as f64 / image.height as f64).cos());
            for x in 0..image.width {
                let p = image.pixels[y * image.width + x];
                let weight = (p[0] as f64 * 0.2126 + p[1] as f64 * 0.7152 + p[2] as f64 * 0.0722)
                    .max(0.)
                    * area;
                weights[(y * height / image.height) * width + x * width / image.width] += weight;
                total += weight;
            }
        }
        let mut cumulative = 0.;
        let cells = weights
            .iter()
            .enumerate()
            .map(|(i, weight)| {
                let area = areas[i / width];
                let uniform = area / (4. * std::f64::consts::PI);
                let probability = if total > 0. {
                    0.95 * weight / total + 0.05 * uniform
                } else {
                    uniform
                };
                cumulative += probability;
                Cell {
                    cdf: cumulative as f32,
                    pdf: (probability / area) as f32,
                }
            })
            .collect::<Vec<_>>();
        let mut result = Self {
            cells,
            width,
            height,
        };
        if let Some(last) = result.cells.last_mut() {
            last.cdf = 1.;
        }
        result
    }
    pub fn sample(&self, u: f32, v: f32, w: f32, rotation: f32) -> (V3, f32) {
        let index = self
            .cells
            .partition_point(|cell| cell.cdf <= u)
            .min(self.cells.len() - 1);
        let x = index % self.width;
        let y = index / self.width;
        let top = (PI * y as f32 / self.height as f32).cos();
        let bottom = (PI * (y + 1) as f32 / self.height as f32).cos();
        let cosine = top + (bottom - top) * w;
        let sine = (1. - cosine * cosine).max(0.).sqrt();
        let phi = ((x as f32 + v) / self.width as f32 - 0.5) * TAU - rotation;
        (
            [sine * phi.cos(), cosine, sine * phi.sin()],
            self.cells[index].pdf,
        )
    }
    pub fn pdf(&self, d: V3, rotation: f32) -> f32 {
        let d = unit(d);
        let u = ((d[2].atan2(d[0]) + rotation) / TAU + 0.5).rem_euclid(1.);
        let v = d[1].clamp(-1., 1.).acos() / PI;
        let x = (u * self.width as f32) as usize;
        let y = ((v * self.height as f32) as usize).min(self.height - 1);
        self.cells[y * self.width + x.min(self.width - 1)].pdf
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bright_environment_sampling_reduces_variance_without_changing_energy() {
        let mut image = ImageMap {
            width: 64,
            height: 32,
            pixels: vec![[1.; 4]; 64 * 32],
            compact: None,
        };
        image.pixels[8 * 64 + 16] = [10000.; 4];
        let distribution = Distribution::new(&image);
        let a = PI * 8. / 32.;
        let b = PI * 9. / 32.;
        let reference = PI + 9999. * TAU / 64. * 0.5 * (b.sin().powi(2) - a.sin().powi(2));
        let radiance = |direction: V3| {
            let u = (direction[2].atan2(direction[0]) / TAU + 0.5).rem_euclid(1.);
            let v = direction[1].clamp(-1., 1.).acos() / PI;
            let x = ((u * 64.) as usize).min(63);
            let y = ((v * 32.) as usize).min(31);
            image.pixels[y * 64 + x][0]
        };
        let mut state = 1234_u32;
        let mut random = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 8) as f32 / 16777216.
        };
        let mut mse_importance = 0.;
        let mut mse_cosine = 0.;
        let mut mean = 0.;
        for _ in 0..128 {
            let mut importance = 0.;
            let mut cosine = 0.;
            for _ in 0..64 {
                let (direction, pdf) = distribution.sample(random(), random(), random(), 0.);
                importance += radiance(direction) * direction[1].max(0.) / pdf / 64.;
                let u = random();
                let phi = TAU * random();
                let direction = [u.sqrt() * phi.cos(), (1. - u).sqrt(), u.sqrt() * phi.sin()];
                cosine += radiance(direction) * PI / 64.;
            }
            mse_importance += (importance - reference).powi(2);
            mse_cosine += (cosine - reference).powi(2);
            mean += importance / 128.;
        }
        assert!(
            mse_importance < mse_cosine * 0.05,
            "Importance MSE {mse_importance}, cosine MSE {mse_cosine}"
        );
        assert!(
            (mean - reference).abs() / reference < 0.1,
            "mean {mean}, reference {reference}"
        );
    }
    #[test]
    fn pdf_integrates_and_sampling_respects_rotation_and_bright_pixels() {
        let mut image = ImageMap {
            width: 8,
            height: 4,
            pixels: vec![[1.; 4]; 32],
            compact: None,
        };
        image.pixels[10] = [1000.; 4];
        let d = Distribution::new(&image);
        let mut sum = 0.;
        for y in 0..4 {
            let area = TAU / 8. * ((PI * y as f32 / 4.).cos() - (PI * (y + 1) as f32 / 4.).cos());
            for x in 0..8 {
                sum += d.cells[y * 8 + x].pdf * area;
            }
        }
        assert!((sum - 1.).abs() < 1e-5);
        assert!(d.cells[10].pdf > d.cells[9].pdf * 100.);
        for rotation in [0., 1., -2.] {
            for u in [0.1, 0.4, 0.8, 0.99] {
                let (direction, pdf) = d.sample(u, 0.3, 0.6, rotation);
                assert!((d.pdf(direction, rotation) - pdf).abs() < 1e-5);
                assert!((dot(direction, direction) - 1.).abs() < 1e-5);
            }
        }
    }
}
