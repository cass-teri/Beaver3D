use crate::document::V3;

#[derive(Clone, Copy, Default, serde::Deserialize, serde::Serialize)]
pub(crate) struct Settings {
    pub bloom: f32,
    pub glare: f32,
    pub chromatic_aberration: f32,
}

impl Settings {
    pub(crate) fn halo(self, size: [usize; 2]) -> usize {
        let edge = size[0].max(size[1]) as f32;
        let glow = if self.bloom > 0. || self.glare > 0. {
            Self::radius(size)
        } else {
            0.
        };
        (glow + self.chromatic_aberration * edge * 0.005).ceil() as usize
    }

    fn radius(size: [usize; 2]) -> f32 {
        (size[0].max(size[1]) as f32 * 0.025).clamp(4., 48.)
    }

    pub(crate) fn highlight_taps(self, frame: [usize; 2]) -> Vec<[f32; 3]> {
        let mut taps = Vec::new();
        let radius = Self::radius(frame);
        if self.bloom > 0. {
            for ring in [0.18, 0.42, 0.73, 1.] {
                for ray in 0..8 {
                    let angle = ray as f32 * std::f32::consts::TAU / 8. + ring;
                    let (sin, cos) = angle.sin_cos();
                    taps.push([
                        radius * ring * cos,
                        radius * ring * sin,
                        self.bloom * (1.2 - ring) / 24.,
                    ]);
                }
            }
        }
        if self.glare > 0. {
            for step in 1..=12 {
                let distance = step as f32 / 12.;
                let delta = radius * distance;
                let weight = self.glare * (1.1 - distance) / 48.;
                for [dx, dy] in [[delta, 0.], [0., delta], [-delta, 0.], [0., -delta]] {
                    taps.push([dx, dy, weight]);
                }
            }
        }
        taps
    }

    pub(crate) fn apply(
        self,
        size: [usize; 2],
        frame: [usize; 2],
        offset: [usize; 2],
        pixels: &[[f32; 4]],
        index: usize,
        taps: &[[f32; 3]],
    ) -> V3 {
        let [width, height] = size;
        let x = (index % width + offset[0]) as f32;
        let y = (index / width + offset[1]) as f32;
        let sample = |dx: f32, dy: f32| {
            let x = (x + dx).clamp(offset[0] as f32, (offset[0] + width - 1) as f32);
            let y = (y + dy).clamp(offset[1] as f32, (offset[1] + height - 1) as f32);
            let left = x as usize - offset[0];
            let top = y as usize - offset[1];
            let right = (left + 1).min(width - 1);
            let bottom = (top + 1).min(height - 1);
            let fx = x.fract();
            let fy = y.fract();
            std::array::from_fn::<_, 3, _>(|c| {
                let a =
                    pixels[top * width + left][c] * (1. - fx) + pixels[top * width + right][c] * fx;
                let b = pixels[bottom * width + left][c] * (1. - fx)
                    + pixels[bottom * width + right][c] * fx;
                a * (1. - fy) + b * fy
            })
        };
        let mut rgb = std::array::from_fn(|c| pixels[index][c]);
        if self.chromatic_aberration > 0. {
            let amount = self.chromatic_aberration * 0.01;
            let dx = (x + 0.5 - frame[0] as f32 * 0.5) * amount;
            let dy = (y + 0.5 - frame[1] as f32 * 0.5) * amount;
            rgb[0] = sample(dx, dy)[0];
            rgb[2] = sample(-dx, -dy)[2];
        }
        for &[dx, dy, weight] in taps {
            let source = sample(dx, dy);
            let peak = source.into_iter().fold(1., f32::max);
            let contribution = weight * (1. - 1. / peak);
            for c in 0..3 {
                rgb[c] += source[c] * contribution;
            }
        }
        rgb
    }
}
