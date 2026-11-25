//! Per-pixel population sampling with Metropolis mutations in primary sample space.
use super::{
    FilmPixel, V3,
    bsdf::{PRIMARY_STREAMS, Rng},
};

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(crate) struct Settings {
    pub exploration: u32,
    pub direct_importance: f32,
    pub max_rejects: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            exploration: 2,
            direct_importance: 0.5,
            max_rejects: 4,
        }
    }
}

pub(super) fn sample(
    settings: Settings,
    signed_color: bool,
    rng: &mut Rng,
    mut trace: impl FnMut(&mut Rng) -> (FilmPixel, V3),
) -> FilmPixel {
    let mut evaluate = |streams| {
        let (mut value, direct) = trace(&mut Rng::primary(streams));
        for channel in value.beauty.iter_mut().chain(&mut value.transmission) {
            *channel = if channel.is_finite() {
                if signed_color {
                    *channel
                } else {
                    channel.max(0.)
                }
            } else {
                0.
            };
        }
        let score = value.beauty[..3]
            .iter()
            .zip(direct)
            .zip([0.2126, 0.7152, 0.0722])
            .map(|((&total, direct), weight)| {
                let total = f64::from(total.max(0.));
                let direct = if direct.is_finite() {
                    f64::from(direct).clamp(0., total)
                } else {
                    0.
                };
                weight * (total - (1. - f64::from(settings.direct_importance)) * direct)
            })
            .sum::<f64>()
            + 0.05; // Give black paths a nonzero target density.
        Candidate {
            streams,
            value,
            score,
        }
    };

    // Two independent paths estimate the target's normalization. Resample one
    // by importance before applying symmetric mutations with Metropolis acceptance.
    let first = evaluate(std::array::from_fn(|_| rng.next_bits()));
    let second = evaluate(std::array::from_fn(|_| rng.next_bits()));
    // Keep RGB and alpha consistent at silhouettes and shadow edges.
    let coverage = first.value.beauty[3];
    if coverage != second.value.beauty[3] {
        return FilmPixel {
            beauty: std::array::from_fn(|i| {
                first.value.beauty[i] * 0.5 + second.value.beauty[i] * 0.5
            }),
            transmission: std::array::from_fn(|i| {
                first.value.transmission[i] * 0.5 + second.value.transmission[i] * 0.5
            }),
            ..FilmPixel::default()
        };
    }
    let sum = first.score + second.score;
    let normalization = sum * 0.5;
    let mut current = if f64::from(rng.next()) * sum < first.score {
        first
    } else {
        second
    };

    let mut rejects = 0;
    for _ in 0..settings.exploration {
        // Refresh one interleaved stream, retaining the other primary samples.
        let mut streams = current.streams;
        let lane = rng.next_bits() as usize & (PRIMARY_STREAMS - 1);
        streams[lane] = rng.next_bits();
        let proposal = evaluate(streams);
        let acceptance = f64::from(rng.next()) * current.score;
        if proposal.value.beauty[3] == coverage && acceptance < proposal.score {
            current = proposal;
            rejects = 0;
        } else {
            rejects += 1;
            if rejects >= settings.max_rejects {
                break;
            }
        }
    }

    let scale = normalization / current.score;
    for channel in current.value.beauty[..3]
        .iter_mut()
        .chain(&mut current.value.transmission)
    {
        *channel = (f64::from(*channel) * scale).min(f64::from(f32::MAX)) as f32;
    }
    current.value
}

struct Candidate {
    streams: [u64; PRIMARY_STREAMS],
    value: FilmPixel,
    score: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn importance_changes_preserve_mean_radiance_without_early_stopping() {
        for direct_importance in [0., 1.] {
            let settings = Settings {
                direct_importance,
                exploration: 4,
                max_rejects: 4,
            };
            let mut sum = 0.;
            for i in 0..30_000 {
                let pixel = sample(settings, false, &mut Rng::new(i, 0), |rng| {
                    let direct = if rng.next() < 0.5 { 1.5 } else { 0. };
                    let indirect = if rng.next() < 0.25 { 1. } else { 0. };
                    (
                        FilmPixel {
                            beauty: [direct + indirect, 0., 0., 1.],
                            transmission: [indirect, 0., 0., indirect],
                            ..FilmPixel::default()
                        },
                        [direct, 0., 0.],
                    )
                });
                assert_eq!(pixel.beauty[3], 1.);
                sum += f64::from(pixel.beauty[0]);
            }
            assert!((sum / 30_000. - 1.).abs() < 0.025, "{sum}");
        }
    }

    #[test]
    fn max_rejects_ends_exploration_and_coverage_stays_bounded() {
        let settings = Settings {
            exploration: 8,
            max_rejects: 2,
            ..Settings::default()
        };
        let mut evaluations = 0;
        let value = sample(settings, false, &mut Rng::new(0, 0), |_| {
            evaluations += 1;
            (
                FilmPixel {
                    beauty: if evaluations <= 2 {
                        [1., 0., 0., 1.]
                    } else {
                        [0.; 4]
                    },
                    ..FilmPixel::default()
                },
                [0.; 3],
            )
        });
        assert_eq!(evaluations, 4);
        assert_eq!(value.beauty, [1., 0., 0., 1.]);
    }
}
