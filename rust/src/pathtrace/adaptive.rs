#[derive(Clone, Copy)]
pub(crate) struct Settings {
    pub threshold: f32,
    pub minimum: u32,
    pub group: usize,
    pub exposure: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            threshold: 0.02,
            minimum: 32,
            group: 2,
            exposure: 0.,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Pixel {
    mean: [f32; 2],
    squared_deviation: [f32; 2],
    pub(super) stopped_at: u32,
}

impl Pixel {
    pub(super) fn record(&mut self, rgba: [f32; 4], count: u32) {
        let [r, g, b, alpha] = rgba.map(|v| if v.is_finite() { v } else { 0. });
        let luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        // Track coverage separately for edges and shadows with little color contrast.
        for (index, value) in [luminance, alpha].into_iter().enumerate() {
            let delta = value - self.mean[index];
            self.mean[index] += delta / count as f32;
            self.squared_deviation[index] += delta * (value - self.mean[index]);
        }
    }

    fn converged(self, samples: u32, settings: Settings, gain: f32) -> bool {
        let count = samples as f32;
        let luminance = self.mean[0];
        let dark = settings.exposure != 0. && luminance * gain < 0.01;
        if dark && samples < settings.minimum.saturating_mul(2) {
            return false;
        }
        let [light_error, coverage_error] = self
            .squared_deviation
            .map(|variance| (variance.max(0.) / (count * (count - 1.))).sqrt());
        let relative = light_error / luminance.abs().max(0.01 / gain);
        relative <= settings.threshold && coverage_error <= settings.threshold
    }
}

pub(super) fn stop_groups(
    stats: &mut [Pixel],
    [width, height]: [usize; 2],
    samples: u32,
    settings: Settings,
) -> bool {
    let minimum = settings.minimum.max(2);
    if samples < minimum || !(samples - minimum).is_multiple_of(4) {
        return false;
    }
    let gain = 2_f32.powf(settings.exposure.clamp(-16., 16.));
    let group = settings.group.clamp(1, 4);
    let mut all_stopped = true;
    for y in (0..height).step_by(group) {
        for x in (0..width).step_by(group) {
            if stats[y * width + x].stopped_at != 0 {
                continue;
            }
            let rows = y..(y + group).min(height);
            let columns = x..(x + group).min(width);
            let indices = || {
                rows.clone()
                    .flat_map(|y| columns.clone().map(move |x| y * width + x))
            };
            if indices().all(|i| stats[i].converged(samples, settings, gain)) {
                for i in indices() {
                    stats[i].stopped_at = samples;
                }
            } else {
                all_stopped = false;
            }
        }
    }
    all_stopped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_wait_for_noisy_neighbors_and_handle_partial_edges() {
        let settings = Settings {
            minimum: 4,
            ..Settings::default()
        };
        let mut stats = [Pixel::default(); 3];
        for sample in 1..=4 {
            for (index, stat) in stats.iter_mut().enumerate() {
                let alpha = if index == 1 && sample % 2 != 0 {
                    0.
                } else {
                    1.
                };
                stat.record([1., 1., 1., alpha], sample);
            }
        }
        assert!(!stop_groups(&mut stats, [3, 1], 3, settings));
        assert!(!stop_groups(&mut stats, [3, 1], 4, settings));
        assert_eq!(stats.map(|stat| stat.stopped_at), [0, 0, 4]);
    }

    #[test]
    fn expected_exposure_extends_the_minimum_for_dark_pixels() {
        let settings = Settings {
            minimum: 4,
            exposure: -2.,
            ..Settings::default()
        };
        let mut stats = [Pixel::default()];
        for sample in 1..=8 {
            stats[0].record([0.02, 0.02, 0.02, 1.], sample);
            if sample == 4 {
                assert!(!stop_groups(&mut stats, [1, 1], sample, settings));
            }
        }
        assert!(stop_groups(&mut stats, [1, 1], 8, settings));
        assert_eq!(stats[0].stopped_at, 8);
    }
}
