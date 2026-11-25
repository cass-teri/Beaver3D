//! Digitally shifted 2D Sobol samples for progressive pixel coverage.

fn hash(mut value: u32) -> u32 {
    value = (value ^ (value >> 16)).wrapping_mul(0x7feb352d);
    value = (value ^ (value >> 15)).wrapping_mul(0x846ca68b);
    value ^ (value >> 16)
}

// Keep the sequence and per-pixel shifts in sync with gpu/trace.wgsl.
pub(super) fn pixel_jitter(pixel: usize, sample: u32, frame_seed: u32) -> [f32; 2] {
    let x = sample.reverse_bits();
    // Multiply by the binary Pascal matrix to apply the second Sobol
    // dimension's direction numbers (0x80000000, 0xc0000000, 0xa0000000…).
    let mut y = x;
    y ^= (y & 0x55555555) << 1;
    y ^= (y & 0x33333333) << 2;
    y ^= (y & 0x0f0f0f0f) << 4;
    y ^= (y & 0x00ff00ff) << 8;
    y ^= y << 16;
    let seed = pixel as u32 ^ frame_seed.wrapping_mul(0x9e3779b9);
    [x ^ hash(seed ^ 0xa511e9b3), y ^ hash(seed ^ 0x63d83595)]
        .map(|bits| ((bits >> 9) as f32 + 0.5) / 8_388_608.)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pathtrace::bsdf::Rng;

    #[test]
    fn progressive_prefixes_stratify_coverage_in_two_dimensions() {
        for frame_seed in [0, 123_456] {
            for pixel in [0, 421, 16_777_215] {
                for side in [2usize, 4, 8, 16, 32] {
                    let mut occupied = vec![false; side * side];
                    for index in 0..side * side {
                        let [x, y] = pixel_jitter(pixel, index as u32, frame_seed)
                            .map(|axis| (axis * side as f32) as usize);
                        assert!(!std::mem::replace(&mut occupied[y * side + x], true));
                    }
                    assert!(occupied.into_iter().all(|cell| cell));
                }
            }
        }
        assert_ne!(pixel_jitter(31, 0, 0), pixel_jitter(32, 0, 0));
        assert_ne!(pixel_jitter(31, 0, 0), pixel_jitter(31, 0, 1));
    }

    #[test]
    fn low_sample_diagonal_coverage_has_less_error_than_random_jitter() {
        let samples = 16;
        for threshold in [0.4, 0.8, 1.2, 1.6] {
            let exact = if threshold < 1. {
                threshold * threshold / 2.
            } else {
                1. - (2. - threshold) * (2. - threshold) / 2.
            };
            let mut error = [0.; 2];
            for pixel in 0..1024 {
                let mut count = [0; 2];
                for sample in 0..samples {
                    let mut rng = Rng::new(pixel, sample);
                    let offsets = [pixel_jitter(pixel, sample, 0), [rng.next(), rng.next()]];
                    for (count, [x, y]) in count.iter_mut().zip(offsets) {
                        *count += u32::from(x + y < threshold);
                    }
                }
                for (error, count) in error.iter_mut().zip(count) {
                    *error += (count as f32 / samples as f32 - exact).powi(2);
                }
            }
            assert!(error[0] < error[1] * 0.75, "{threshold}: {error:?}");
        }
    }
}
