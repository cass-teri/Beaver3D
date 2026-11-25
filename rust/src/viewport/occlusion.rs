use crate::document::{V3, dot};

/// A short-range horizon estimate from the navigation depth buffer, in
/// normalized scene units. Only ambient diffuse lighting uses this result.
pub(super) struct ScreenOcclusion<'a> {
    pub depth: &'a [f32],
    pub size: [usize; 2],
    pub scale: f32,
    pub ortho_distance: Option<f32>,
}

impl ScreenOcclusion<'_> {
    pub fn amount(&self, x: usize, y: usize, normal: V3) -> f32 {
        const RADIUS: f32 = 0.16;
        const DIRECTIONS: [[isize; 2]; 8] = [
            [1, 0],
            [1, 1],
            [0, 1],
            [-1, 1],
            [-1, 0],
            [-1, -1],
            [0, -1],
            [1, -1],
        ];
        let [width, height] = self.size;
        let depth = self.depth[y * width + x];
        let pixel_size = self.ortho_distance.unwrap_or(depth) / self.scale;
        let projected_radius = RADIUS / pixel_size;
        let near = (projected_radius * 0.25).clamp(2., 8.);
        let far = (projected_radius * 0.65).clamp(4., 24.);
        let screen = [
            (x as f32 + 0.5 - width as f32 * 0.5) / self.scale,
            (height as f32 * 0.5 - y as f32 - 0.5) / self.scale,
        ];
        let mut occlusion = 0.;
        for [dx, dy] in DIRECTIONS {
            let diagonal_scale = if dx != 0 && dy != 0 {
                std::f32::consts::FRAC_1_SQRT_2
            } else {
                1.
            };
            let mut horizon = 0_f32;
            for radius in [near, far] {
                let step = (radius * diagonal_scale).round() as isize;
                let [sx, sy] = [x as isize + dx * step, y as isize + dy * step];
                if sx < 0 || sy < 0 || sx as usize >= width || sy as usize >= height {
                    continue;
                }
                let sample_depth = self.depth[sy as usize * width + sx as usize];
                let dz = depth - sample_depth;
                // Reject the background and surfaces beyond the contact radius
                // before reconstructing their view-space separation.
                if dz.abs() >= RADIUS || !sample_depth.is_finite() {
                    continue;
                }
                let (sample_size, perspective_shift) = if self.ortho_distance.is_some() {
                    (pixel_size, 0.)
                } else {
                    (sample_depth / self.scale, -dz)
                };
                let delta = [
                    (dx * step) as f32 * sample_size + screen[0] * perspective_shift,
                    -(dy * step) as f32 * sample_size + screen[1] * perspective_shift,
                    dz,
                ];
                let distance_squared = dot(delta, delta);
                if !(1e-8..RADIUS * RADIUS).contains(&distance_squared) {
                    continue;
                }
                let normal_distance = dot(normal, delta);
                if normal_distance <= 0. {
                    continue;
                }
                let elevation = normal_distance / distance_squared.sqrt();
                let falloff = 1. - distance_squared / (RADIUS * RADIUS);
                horizon = horizon.max((elevation - 0.08).max(0.) * falloff);
            }
            occlusion += horizon;
        }
        occlusion / DIRECTIONS.len() as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_occlusion_rejects_distant_surfaces_and_background() {
        let size = [32, 24];
        let mut depth = vec![1.; size[0] * size[1]];
        let amount = |depth: &[f32], ortho_distance| {
            ScreenOcclusion {
                depth,
                size,
                scale: 100.,
                ortho_distance,
            }
            .amount(14, 12, [0., 0., 1.])
        };
        for neighbor in [0.94, 0.5, f32::INFINITY] {
            for row in depth.chunks_exact_mut(size[0]) {
                row[16..].fill(neighbor);
            }
            for ortho in [None, Some(1.)] {
                if neighbor == 0.94 {
                    assert!(amount(&depth, ortho) > 0.15);
                } else {
                    assert_eq!(amount(&depth, ortho), 0.);
                }
            }
        }
    }

    #[test]
    fn a_sloped_plane_does_not_occlude_itself() {
        let size = [32, 24];
        let scale = 100.;
        let normal = [0.6, 0., 0.8];
        let depth: Vec<_> = (0..size[0] * size[1])
            .map(|index| {
                let screen_x = ((index % size[0]) as f32 + 0.5 - size[0] as f32 * 0.5) / scale;
                normal[2] / (normal[2] - normal[0] * screen_x)
            })
            .collect();
        let occlusion = ScreenOcclusion {
            depth: &depth,
            size,
            scale,
            ortho_distance: None,
        };
        assert_eq!(occlusion.amount(18, 15, normal), 0.);
    }
}
