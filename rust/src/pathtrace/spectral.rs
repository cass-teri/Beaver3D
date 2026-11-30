//! Single-wavelength Monte Carlo transport for RGB-authored scenes.
use crate::document::{V3, dot};
use crate::viewport::Spectrum;
use std::sync::LazyLock;

// CIE 1931 2° observer and standard illuminant D65 sampled every 10 nm,
// starting at 380 nm. D65 is scaled to 1 at 560 nm.
// The adapted numeric OBSERVER table is CC BY-SA 4.0, attributed to CIE.
// See rust/licenses/CIE-Data.txt; surrounding original code is MIT licensed.
// https://cie.co.at/datatable/cie-1931-colour-matching-functions-2-degree-observer
// https://cie.co.at/datatable/cie-standard-illuminant-d65
// Keep the digits CIE publishes, although f32 rounds some of them.
#[allow(clippy::excessive_precision)]
const OBSERVER: [[f32; 4]; 41] = [
    [0.001368, 0.000039, 0.006450, 0.49976],
    [0.004243, 0.000120, 0.020050, 0.54648],
    [0.014310, 0.000396, 0.067850, 0.82755],
    [0.043510, 0.001210, 0.207400, 0.91486],
    [0.134380, 0.004000, 0.645600, 0.93432],
    [0.283900, 0.011600, 1.385600, 0.86682],
    [0.348280, 0.023000, 1.747060, 1.04865],
    [0.336200, 0.038000, 1.772110, 1.17008],
    [0.290800, 0.060000, 1.669200, 1.17812],
    [0.195360, 0.090980, 1.287640, 1.14861],
    [0.095640, 0.139020, 0.812950, 1.15923],
    [0.032010, 0.208020, 0.465180, 1.08811],
    [0.004900, 0.323000, 0.272000, 1.09354],
    [0.009300, 0.503000, 0.158200, 1.07802],
    [0.063270, 0.710000, 0.078250, 1.04790],
    [0.165500, 0.862000, 0.042160, 1.07689],
    [0.290400, 0.954000, 0.020300, 1.04405],
    [0.433450, 0.994950, 0.008750, 1.04046],
    [0.594500, 0.995000, 0.003900, 1.00000],
    [0.762100, 0.952000, 0.002100, 0.96334],
    [0.916300, 0.870000, 0.001650, 0.95788],
    [1.026300, 0.757000, 0.001100, 0.88686],
    [1.062200, 0.631000, 0.000800, 0.90006],
    [1.002600, 0.503000, 0.000340, 0.89599],
    [0.854450, 0.381000, 0.000190, 0.87699],
    [0.642400, 0.265000, 0.000050, 0.83289],
    [0.447900, 0.175000, 0.000020, 0.83699],
    [0.283500, 0.107000, 0., 0.80027],
    [0.164900, 0.061000, 0., 0.80215],
    [0.087400, 0.032000, 0., 0.82278],
    [0.046770, 0.017000, 0., 0.78284],
    [0.022700, 0.008210, 0., 0.69721],
    [0.011359, 0.004102, 0., 0.71609],
    [0.005790, 0.002091, 0., 0.74349],
    [0.002899, 0.001047, 0., 0.61604],
    [0.001440, 0.000520, 0., 0.69886],
    [0.000690, 0.000249, 0., 0.75511],
    [0.000332, 0.000120, 0., 0.63592],
    [0.000166, 0.000060, 0., 0.46418],
    [0.000083, 0.000030, 0., 0.66805],
    [0.000042, 0.000015, 0., 0.63383],
];

fn observer(u: f32) -> [f32; 4] {
    let position = u * (OBSERVER.len() - 1) as f32;
    let index = (position as usize).min(OBSERVER.len() - 2);
    let t = position - index as f32;
    std::array::from_fn(|i| OBSERVER[index][i] * (1. - t) + OBSERVER[index + 1][i] * t)
}

fn linear_rgb(xyz: V3) -> V3 {
    [
        dot(xyz, [3.2404542, -1.5371385, -0.4985314]),
        dot(xyz, [-0.969266, 1.8760108, 0.041556]),
        dot(xyz, [0.0556434, -0.2040259, 1.0572252]),
    ]
}

// Integrate the piecewise-linear observer times the piecewise-linear D65
// exactly using Simpson's rule. Normalize both presets to the same luminance.
static NORMALIZATION: LazyLock<(V3, f32)> = LazyLock::new(|| {
    let intervals = (OBSERVER.len() - 1) as f32;
    let mut xyz = [0.; 3];
    let mut flat_y = 0.;
    for (i, pair) in OBSERVER.windows(2).enumerate() {
        let midpoint = observer((i as f32 + 0.5) / intervals);
        for (channel, value) in xyz.iter_mut().enumerate() {
            *value += (pair[0][channel] * pair[0][3]
                + 4. * midpoint[channel] * midpoint[3]
                + pair[1][channel] * pair[1][3])
                / (6. * intervals);
        }
        flat_y += (pair[0][1] + pair[1][1]) / (2. * intervals);
    }
    (linear_rgb(xyz), xyz[1] / flat_y)
});

#[derive(Clone, Copy)]
pub(super) struct Sample {
    pub nm: f32,
    weights: V3,
    white: f32,
    response: V3,
}
impl Sample {
    pub fn new(mode: Spectrum, u: f32) -> Self {
        let nm = 380. + 400. * u;
        let [x, y, z, d65] = observer(u);
        let (white_rgb, flat_y_scale) = *NORMALIZATION;
        let red = ((nm - 560.) / 50.).clamp(0., 1.);
        let blue = ((510. - nm) / 50.).clamp(0., 1.);
        let rgb = linear_rgb([x, y, z]);
        Self {
            nm,
            // A bounded RGB-to-spectrum approximation with a flat neutral
            // reflectance. Authored RGB alone cannot identify a unique spectrum.
            weights: [red, 1. - red - blue, blue],
            white: if mode == Spectrum::D65 {
                d65
            } else {
                flat_y_scale
            },
            response: std::array::from_fn(|i| rgb[i] / white_rgb[i]),
        }
    }

    pub fn material(self, rgb: V3) -> V3 {
        [dot(rgb, self.weights); 3]
    }

    pub fn light(self, rgb: V3) -> V3 {
        [dot(rgb, self.weights) * self.white; 3]
    }

    pub fn film(self, value: V3) -> V3 {
        self.response.map(|v| v * value[0])
    }

    pub fn ior_offset(self) -> f32 {
        // Cauchy dispersion normalized to the Fraunhofer F–C difference.
        let inverse_square = |nm: f32| nm.recip().powi(2);
        (inverse_square(self.nm) - inverse_square(587.56))
            / (inverse_square(486.13) - inverse_square(656.27))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispersion_increases_ior_at_shorter_wavelengths() {
        let blue = Sample::new(Spectrum::D65, (486.13 - 380.) / 400.);
        let red = Sample::new(Spectrum::D65, (656.27 - 380.) / 400.);
        assert!((blue.ior_offset() - red.ior_offset() - 1.).abs() < 1e-5);
    }

    #[test]
    fn white_presets_have_equal_luminance_and_d65_is_neutral() {
        let integrate = |mode| {
            let mut rgb = [0.; 3];
            for i in 0..1024 {
                let sample = Sample::new(mode, (i as f32 + 0.5) / 1024.);
                let response = sample.film(sample.light([1.; 3]));
                for (value, contribution) in rgb.iter_mut().zip(response) {
                    *value += contribution / 1024.;
                }
                assert!((sample.material([0.5; 3])[0] - 0.5).abs() < 1e-6);
            }
            rgb
        };
        let d65 = integrate(Spectrum::D65);
        let flat = integrate(Spectrum::Flat);
        assert!(d65.iter().all(|v| (v - 1.).abs() < 0.001));
        assert!((dot(flat, [0.2126, 0.7152, 0.0722]) - 1.).abs() < 0.001);
        assert!(flat[0] > flat[1]);
    }
}
