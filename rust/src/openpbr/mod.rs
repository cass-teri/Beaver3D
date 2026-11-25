//! OpenPBR 1.1.2 material integration. CPU and GPU use the pinned Adobe BSDF source.
//! The 1.1.2 patch preserves the 1.1.1 model; Adobe's thin-wall SSS already applies
//! subsurface color once. Length inputs default to centimeters, independently of USD stage units.
use crate::document::{V3, dot, input};
use crate::pathtrace::bsdf::{Rng, Scatter, frame, surface_tangent};
include!(concat!(env!("OUT_DIR"), "/openpbr_luts.rs"));

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub(crate) struct Inputs {
    pub p: [[f32; 4]; 21],
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{material, set_input, unit};
    fn inputs(m: &serde_json::Value) -> Inputs {
        Inputs::from_material(
            m,
            |_| [1.; 3],
            [0., 0., 1.],
            [1., 0., 0.],
            [0., 0., 1.],
            [1., 0., 0.],
            100.,
        )
    }

    #[test]
    fn openpbr_metal_specular_weight_and_edge_tint_are_respected() {
        let mut m = material("metal", [0.7, 0.5, 0.2], 1., 0.3);
        set_input(&mut m, "specular_weight", [0.; 3]);
        let n = [0., 0., 1.];
        let wo = unit([0.98, 0., 0.15]);
        let wi = unit([-0.98, 0., 0.15]);
        let black = inputs(&m).eval(n, wo, wi, 0.).0;
        assert!(
            black.iter().all(|v| v.abs() < 1e-6),
            "zero specular weight must suppress a metal: {black:?}"
        );
        set_input(&mut m, "specular_weight", [1.; 3]);
        let white = inputs(&m).eval(n, wo, wi, 0.).0;
        set_input(&mut m, "specular_color", [0.1, 0.9, 0.2]);
        let tint = inputs(&m).eval(n, wo, wi, 0.).0;
        assert!(
            tint[0] < white[0] * 0.5 && tint[1] > white[1] * 0.7,
            "metal edge tint: {white:?} -> {tint:?}"
        );
    }

    #[test]
    fn openpbr_white_furnace_preserves_rough_diffuse_and_metal_energy() {
        let n = [0., 0., 1.];
        for metal in [0., 1.] {
            let mut m = material("furnace", [1.; 3], metal, 0.8);
            set_input(&mut m, "base_diffuse_roughness", [1.; 3]);
            let a = inputs(&m);
            let mut energy = [0.; 3];
            const COUNT: usize = 4096;
            for index in 0..COUNT {
                let z = (index as f32 + 0.5) / COUNT as f32;
                let phi = index as f32 * 2.3999631;
                let r = (1. - z * z).sqrt();
                let wi = [r * phi.cos(), r * phi.sin(), z];
                let f = a.eval(n, n, wi, 0.).0;
                for i in 0..3 {
                    energy[i] += f[i] * z * std::f32::consts::TAU / COUNT as f32;
                }
            }
            assert!(
                energy.iter().all(|v| (*v - 1.).abs() < 0.04),
                "metal={metal}, energy={energy:?}"
            );
        }
    }

    #[test]
    fn openpbr_thin_wall_subsurface_color_is_applied_once() {
        let mut m = material("leaf", [0.; 3], 0., 0.3);
        set_input(&mut m, "geometry_thin_walled", [1.; 3]);
        set_input(&mut m, "subsurface_weight", [1.; 3]);
        set_input(&mut m, "specular_weight", [0.; 3]);
        set_input(&mut m, "subsurface_color", [0.5; 3]);
        let n = [0., 0., 1.];
        let back = [0., 0., -1.];
        let half = inputs(&m).eval(n, n, back, 0.).0;
        set_input(&mut m, "subsurface_color", [0.25; 3]);
        let quarter = inputs(&m).eval(n, n, back, 0.).0;
        assert!(
            half[0] > 0. && (quarter[0] / half[0] - 0.5).abs() < 1e-4,
            "thin-wall albedo: {half:?} {quarter:?}"
        );
    }

    #[test]
    fn openpbr_lengths_use_centimeters_and_explicit_unit_metadata() {
        let mut m = material("glass", [1.; 3], 0., 0.);
        set_input(&mut m, "transmission_weight", [1.; 3]);
        set_input(&mut m, "transmission_depth", [10.; 3]);
        set_input(&mut m, "transmission_color", [0.5; 3]);
        let n = [0., 0., 1.];
        let a = inputs(&m).properties(n);
        assert!((a.absorption[0] - std::f32::consts::LN_2 * 10.).abs() < 0.001);
        set_input(&mut m, "transmission_depth", [0.1; 3]);
        m["inputs"]["transmission_depth"]["unit"] = serde_json::json!("meter");
        let b = inputs(&m).properties(n);
        assert!((a.absorption[0] - b.absorption[0]).abs() < 1e-5);
        assert_eq!(inputs(&m).p[10][2], 1.6);
    }

    #[test]
    fn openpbr_smooth_glass_keeps_authored_zero_roughness() {
        let mut m = material("glass", [1.; 3], 0., 0.);
        set_input(&mut m, "transmission_weight", [1.; 3]);
        let a = inputs(&m);
        let mut rng = Rng::new(0, 0);
        let sample = a.sample([0., 0., 1.], 0., &mut rng).unwrap();
        assert_eq!(a.p[1][2], 0.);
        // Adobe uses a tiny microfacet width rather than a delta lobe.
        assert!(sample.direction[0].abs() < 0.005 && sample.direction[1].abs() < 0.005);
    }
}

pub(crate) struct Properties {
    pub absorption: V3,
    pub scattering: V3,
    pub anisotropy: f32,
    pub emission: V3,
}

unsafe extern "C" {
    fn beaver_openpbr_native_eval(values: *const f32, direction: *const f32, result: *mut f32);
    fn beaver_openpbr_native_sample(
        values: *const f32,
        randoms: *const f32,
        result: *mut f32,
        flags: *mut u32,
    );
    fn beaver_openpbr_native_properties(values: *const f32, result: *mut f32);
    fn beaver_openpbr_native_translucent_shadow(
        values: *const f32,
        cos_theta: f32,
        result: *mut f32,
    );
}

pub(crate) fn four(v: V3, w: f32) -> [f32; 4] {
    [v[0], v[1], v[2], w]
}

pub(crate) fn length_cm(material: &serde_json::Value, key: &str, value: f32) -> f32 {
    let scale = match material["inputs"][key]["unit"]
        .as_str()
        .unwrap_or("centimeter")
    {
        "meter" | "meters" | "m" => 100.,
        "millimeter" | "millimeters" | "mm" => 0.1,
        "micrometer" | "micrometers" | "um" => 0.0001,
        "inch" | "inches" => 2.54,
        "foot" | "feet" => 30.48,
        _ => 1.,
    };
    value * scale
}

impl Inputs {
    pub(crate) fn from_material(
        material: &serde_json::Value,
        sample: impl Fn(&str) -> V3,
        normal: V3,
        tangent: V3,
        coat_normal: V3,
        coat_tangent: V3,
        centimeters_per_unit: f32,
    ) -> Self {
        let value = |key: &str, default: V3| {
            let v = input(material, key, default);
            let map = sample(key);
            std::array::from_fn(|i| v[i] * map[i])
        };
        let scalar = |key: &str, default: f32| value(key, [default; 3])[0];
        let tangent = surface_tangent(
            normal,
            if dot(tangent, tangent) > 1e-20 {
                tangent
            } else {
                frame(normal).0
            },
        );
        let coat_tangent = surface_tangent(
            coat_normal,
            if dot(coat_tangent, coat_tangent) > 1e-20 {
                coat_tangent
            } else {
                frame(coat_normal).0
            },
        );
        Self {
            p: [
                four(value("base_color", [0.8; 3]), scalar("base_weight", 1.)),
                [
                    scalar("base_metalness", 0.),
                    scalar("base_diffuse_roughness", 0.),
                    scalar("specular_roughness", 0.3),
                    scalar("specular_roughness_anisotropy", 0.),
                ],
                four(
                    value("specular_color", [1.; 3]),
                    scalar("specular_weight", 1.),
                ),
                [
                    scalar("specular_ior", 1.5),
                    scalar("transmission_weight", 0.),
                    scalar("geometry_thin_walled", 0.),
                    scalar("geometry_opacity", 1.),
                ],
                four(
                    value("transmission_color", [1.; 3]),
                    length_cm(
                        material,
                        "transmission_depth",
                        scalar("transmission_depth", 0.),
                    ),
                ),
                four(
                    value("transmission_scatter", [0.; 3]),
                    scalar("transmission_scatter_anisotropy", 0.),
                ),
                four(
                    value("subsurface_color", [0.8; 3]),
                    scalar("subsurface_weight", 0.),
                ),
                four(
                    value("subsurface_radius_scale", [1., 0.5, 0.25]),
                    length_cm(
                        material,
                        "subsurface_radius",
                        scalar("subsurface_radius", 1.),
                    ),
                ),
                [
                    scalar("subsurface_scatter_anisotropy", 0.),
                    scalar("transmission_dispersion_scale", 0.),
                    scalar("transmission_dispersion_abbe_number", 20.),
                    0.,
                ],
                four(value("coat_color", [1.; 3]), scalar("coat_weight", 0.)),
                [
                    scalar("coat_roughness", 0.),
                    scalar("coat_roughness_anisotropy", 0.),
                    scalar("coat_ior", 1.6),
                    scalar("coat_darkening", 1.),
                ],
                four(value("fuzz_color", [1.; 3]), scalar("fuzz_weight", 0.)),
                [
                    scalar("fuzz_roughness", 0.5),
                    scalar("thin_film_weight", 0.),
                    scalar("thin_film_thickness", 0.5),
                    scalar("thin_film_ior", 1.4),
                ],
                four(
                    value("emission_color", [1.; 3]),
                    scalar("emission_luminance", 0.),
                ),
                four(normal, 1.),
                four(tangent, centimeters_per_unit),
                four(coat_normal, 1.),
                four(coat_tangent, 0.),
                [1., 1., 1., 1.],
                [normal[0], normal[1], normal[2], 0.],
                [620., 540., 450., 0.],
            ],
        }
    }

    pub(crate) fn context(&mut self, throughput: V3, exterior_ior: f32, wavelength: Option<f32>) {
        self.p[18] = four(throughput, exterior_ior);
        if let Some(nm) = wavelength {
            self.p[20] = [nm, nm, nm, 0.];
        }
    }

    fn viewed(mut self, wo: V3, component: f32) -> Self {
        self.p[19] = four(wo, component);
        self
    }

    pub(crate) fn eval(self, n: V3, wo: V3, wi: V3, component: f32) -> (V3, f32) {
        let a = self.viewed(wo, component);
        let mut result = [0.; 4];
        // SAFETY: C ABI consumes 84 input floats, 3 direction floats, and writes 4 output floats.
        unsafe {
            beaver_openpbr_native_eval(a.p.as_ptr().cast(), wi.as_ptr(), result.as_mut_ptr());
        }
        let cosine = dot(n, wi).abs();
        if cosine <= 1e-20 {
            return ([0.; 3], result[3]);
        }
        (
            [result[0] / cosine, result[1] / cosine, result[2] / cosine],
            result[3],
        )
    }

    pub(crate) fn sample(self, wo: V3, component: f32, rng: &mut Rng) -> Option<Scatter> {
        let a = self.viewed(wo, component);
        let randoms = [rng.next(), rng.next(), rng.next()];
        let mut result = [0.; 7];
        let mut flags = 0;
        // SAFETY: input/output arrays match the fixed C ABI; no pointers are retained.
        unsafe {
            beaver_openpbr_native_sample(
                a.p.as_ptr().cast(),
                randoms.as_ptr(),
                result.as_mut_ptr(),
                &mut flags,
            );
        }
        if flags == 0
            || !result.iter().all(|v| v.is_finite())
            || !result[3..6].iter().any(|v| *v > 0.)
        {
            return None;
        }
        let delta = flags & 16 != 0;
        Some(Scatter {
            direction: [result[0], result[1], result[2]],
            weight: [result[3], result[4], result[5]],
            pdf: if delta { 0. } else { result[6] },
            delta,
            transmitted: flags & 2 != 0,
            glossy: flags & (8 | 16) != 0,
        })
    }

    /// Adobe's straight-through shadow transmission: the colour weight and the
    /// probability that a shadow ray passes this surface. `cos_theta` is the
    /// cosine between the outward normal and the direction back to the origin.
    pub(crate) fn translucent_shadow(self, cos_theta: f32) -> (V3, f32) {
        let mut result = [0.; 4];
        // SAFETY: the native wrapper reads 84 input floats and writes 4 floats.
        unsafe {
            beaver_openpbr_native_translucent_shadow(
                self.p.as_ptr().cast(),
                cos_theta,
                result.as_mut_ptr(),
            );
        }
        if !result.iter().all(|v| v.is_finite()) || result[3] <= 0. {
            return ([0.; 3], 0.);
        }
        (
            [result[0].max(0.), result[1].max(0.), result[2].max(0.)],
            result[3].clamp(0., 1.),
        )
    }

    pub(crate) fn properties(self, wo: V3) -> Properties {
        let a = self.viewed(wo, 0.);
        let mut result = [0.; 10];
        // SAFETY: the native wrapper writes exactly 10 initialized floats.
        unsafe {
            beaver_openpbr_native_properties(a.p.as_ptr().cast(), result.as_mut_ptr());
        }
        Properties {
            absorption: [result[0], result[1], result[2]],
            scattering: [result[3], result[4], result[5]],
            anisotropy: result[6],
            emission: [result[7], result[8], result[9]],
        }
    }
}
