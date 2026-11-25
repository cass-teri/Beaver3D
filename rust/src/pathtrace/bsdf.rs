//! OpenPBR reference dispatch and the simple diffuse/legacy BSDF used for
//! explicit surface overrides. Physical materials dispatch through `reference`.
//! Legacy sampling/PDF conventions follow
//! https://pbr-book.org/4ed/Reflection_Models/Roughness_Using_Microfacet_Theory
use super::fuzz_lut;
use crate::document::*;
use std::f32::consts::{PI, TAU};
pub fn product(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] * b[i])
}
pub fn frame(n: V3) -> (V3, V3) {
    let t = unit(cross(
        if n[2].abs() < 0.99 {
            [0., 0., 1.]
        } else {
            [0., 1., 0.]
        },
        n,
    ));
    (t, cross(n, t))
}
fn local(n: V3, v: V3) -> V3 {
    let (t, b) = frame(n);
    add(add(mul(t, v[0]), mul(b, v[1])), mul(n, v[2]))
}
pub(crate) fn surface_tangent(n: V3, tangent: V3) -> V3 {
    let projected = sub(tangent, mul(n, dot(tangent, n)));
    if dot(projected, projected) > 1e-24 {
        unit(projected)
    } else {
        frame(n).0
    }
}

pub(crate) fn anisotropic_alpha(alpha: f32, anisotropy: f32) -> [f32; 2] {
    let aspect = 1. - anisotropy;
    let x = alpha * (2. / (1. + aspect * aspect)).sqrt();
    [x.max(1e-6), (x * aspect).max(1e-6)]
}

struct Ggx {
    n: V3,
    t: V3,
    b: V3,
    alpha: [f32; 2],
}
impl Ggx {
    fn new(n: V3, tangent: V3, rough: f32, anisotropy: f32) -> Self {
        let t = if anisotropy > 0. {
            surface_tangent(n, tangent)
        } else {
            frame(n).0
        };
        let alpha = anisotropic_alpha(rough * rough, anisotropy);
        Self {
            n,
            t,
            b: cross(n, t),
            alpha,
        }
    }

    fn project(&self, v: V3) -> V3 {
        [dot(v, self.t), dot(v, self.b), dot(v, self.n)]
    }

    fn distribution(&self, h: V3) -> f32 {
        let [x, y, z] = self.project(h);
        let [ax, ay] = self.alpha;
        let d = (x / ax).powi(2) + (y / ay).powi(2) + z * z;
        1. / (PI * ax * ay * d * d).max(1e-20)
    }

    fn masking(&self, v: V3) -> f32 {
        let [x, y, z] = self.project(v);
        let [ax, ay] = self.alpha;
        let cos = z.abs();
        2. * cos / (cos + ((x * ax).powi(2) + (y * ay).powi(2) + z * z).sqrt()).max(1e-10)
    }

    /// Sample the GGX distribution of normals visible from `wo` (stretched hemisphere).
    /// Unlike sampling the full NDF, every returned normal faces the outgoing ray.
    fn visible_normal(&self, wo: V3, u: f32, v: f32) -> V3 {
        let [x, y, z] = self.project(wo);
        let [ax, ay] = self.alpha;
        let view = unit([ax * x, ay * y, z]);
        let lensq = view[0] * view[0] + view[1] * view[1];
        let t1 = if lensq > 1e-12 {
            mul([-view[1], view[0], 0.], 1. / lensq.sqrt())
        } else {
            [1., 0., 0.]
        };
        let t2 = cross(view, t1);
        let x = u.sqrt() * (TAU * v).cos();
        let blend = 0.5 * (1. + view[2]);
        let y = (1. - blend) * (1. - x * x).max(0.).sqrt() + blend * u.sqrt() * (TAU * v).sin();
        let h = add(
            add(mul(t1, x), mul(t2, y)),
            mul(view, (1. - x * x - y * y).max(0.).sqrt()),
        );
        let h = unit([ax * h[0], ay * h[1], h[2].max(0.)]);
        add(add(mul(self.t, h[0]), mul(self.b, h[1])), mul(self.n, h[2]))
    }
}
pub(super) fn phase_direction(forward: V3, g: f32, sample: f32, azimuth: f32) -> V3 {
    let cosine = if g.abs() < 1e-4 {
        2. * sample - 1.
    } else {
        ((1. + g * g - ((1. - g * g) / (1. - g + 2. * g * sample)).powi(2)) / (2. * g))
            .clamp(-1., 1.)
    };
    let radial = (1. - cosine * cosine).sqrt();
    let (tangent, bitangent) = frame(forward);
    add(
        mul(forward, cosine),
        add(
            mul(tangent, radial * azimuth.cos()),
            mul(bitangent, radial * azimuth.sin()),
        ),
    )
}

pub fn cosine(n: V3, u: f32, v: f32) -> V3 {
    local(
        n,
        [
            u.sqrt() * (TAU * v).cos(),
            u.sqrt() * (TAU * v).sin(),
            (1. - u).sqrt(),
        ],
    )
}
pub fn mis(a: f32, b: f32) -> f32 {
    let scale = a.max(b).max(1e-30);
    let a = a / scale;
    let b = b / scale;
    a * a / (a * a + b * b).max(1e-30)
}
#[derive(Clone, Copy)]
pub struct Bsdf {
    pub base: V3,
    pub diffuse_weight: f32,
    pub diffuse_roughness: f32,
    pub film: V3,
    pub film_ior: f32,
    pub wavelength_nm: Option<f32>,
    pub metal: f32,
    pub rough: f32,
    pub anisotropy: f32,
    pub tangent: V3,
    pub specular: V3,
    pub grazing: V3,
}
impl Bsdf {
    fn f0(&self) -> V3 {
        std::array::from_fn(|i| self.specular[i] * (1. - self.metal) + self.base[i] * self.metal)
    }
    fn probability(&self) -> f32 {
        if self.metal >= 0.999 {
            1.
        } else {
            0.25 + self.metal * 0.5
        }
    }
    fn ggx(&self, n: V3, rough: f32) -> Ggx {
        Ggx::new(n, self.tangent, rough, self.anisotropy)
    }
    fn reflectance(&self, cosine: f32) -> V3 {
        let base = self.f0();
        let edge = self
            .grazing
            .map(|value| value * (1. - self.metal) + self.metal);
        let fresnel =
            std::array::from_fn(|i| base[i] + (edge[i] - base[i]) * (1. - cosine).powi(5));
        self.with_film(fresnel, cosine, self.film_ior)
    }

    fn with_film(&self, fresnel: V3, cosine: f32, substrate: f32) -> V3 {
        let [weight, thickness, ior] = self.film;
        if weight <= 0. || thickness <= 0. {
            return fresnel;
        }
        // Two-interface film interference at representative RGB wavelengths.
        let ct = (1. - (1. - cosine * cosine) / (ior * ior)).max(0.).sqrt();
        let a = fresnel_amplitude(cosine, ior);
        let b = fresnel_amplitude(ct, substrate / ior);
        let dielectric = fresnel_amplitude(cosine, substrate).powi(2);
        std::array::from_fn(|i| {
            let wavelength = self
                .wavelength_nm
                .map_or([0.650, 0.550, 0.450][i], |nm| nm * 0.001);
            let phase = 4. * PI * ior * thickness * ct / wavelength;
            let ab = 2. * a * b * phase.cos();
            let coated = ((a * a + b * b + ab) / (1. + a * a * b * b + ab).max(1e-6)).clamp(0., 1.);
            (fresnel[i] + weight * (coated - dielectric)).clamp(0., 1.)
        })
    }
    fn diffuse_factor(&self, n: V3, wo: V3, wi: V3) -> f32 {
        if self.diffuse_roughness <= 0. {
            return 1.;
        }
        let nv = dot(n, wo).max(0.);
        let nl = dot(n, wi).max(0.);
        let variance = (self.diffuse_roughness * PI * 0.5).powi(2);
        let a = 1. - 0.5 * variance / (variance + 0.33);
        let b = 0.45 * variance / (variance + 0.09);
        a + b * (dot(wo, wi) - nv * nl).max(0.) / nv.max(nl).max(1e-6)
    }
    pub fn eval(&self, n: V3, wo: V3, wi: V3) -> (V3, f32) {
        let nv = dot(n, wo);
        let nl = dot(n, wi);
        if nv <= 0. || nl <= 0. {
            return ([0.; 3], 0.);
        }
        let h = unit(add(wo, wi));
        let vh = dot(wo, h).clamp(0., 1.);
        let fresnel = self.reflectance(vh);
        let diffuse = self.diffuse_factor(n, wo, wi);
        let ggx = self.ggx(n, self.rough);
        let d = ggx.distribution(h);
        let mask_view = ggx.masking(wo);
        let spec = d * mask_view * ggx.masking(wi) / (4. * nv * nl).max(1e-10);
        let f = std::array::from_fn(|i| {
            self.base[i] * self.diffuse_weight * (1. - self.metal) * (1. - fresnel[i]) * diffuse
                / PI
                + fresnel[i] * spec
        });
        let p = self.probability();
        let pdf = (1. - p) * nl / PI + p * d * mask_view / (4. * nv).max(1e-10);
        (f, pdf)
    }
    pub fn sample(&self, n: V3, wo: V3, rng: &mut Rng) -> Option<(V3, V3, f32, bool)> {
        let choose = rng.next();
        let u = rng.next();
        let v = rng.next();
        let glossy = choose < self.probability();
        let wi = if glossy {
            let h = self.ggx(n, self.rough).visible_normal(wo, u, v);
            if dot(wo, h) <= 0. {
                return None;
            }
            sub(mul(h, 2. * dot(wo, h)), wo)
        } else {
            cosine(n, u, v)
        };
        let (f, pdf) = self.eval(n, wo, wi);
        if pdf <= 0. || dot(n, wi) <= 0. {
            return None;
        }
        Some((wi, mul(f, dot(n, wi) / pdf), pdf, glossy))
    }
}
pub(super) const PRIMARY_STREAMS: usize = 8;

#[derive(Clone)]
pub struct Rng {
    streams: [u64; PRIMARY_STREAMS],
    lane: usize,
    lanes: usize,
}
impl Rng {
    pub fn new(pixel: usize, sample: u32) -> Self {
        Self::for_frame(pixel, sample, 0)
    }
    pub(super) fn for_frame(pixel: usize, sample: u32, frame_seed: u32) -> Self {
        let mut streams = [0; PRIMARY_STREAMS];
        streams[0] = (pixel as u64).wrapping_mul(0xd6e8feb86659fd93)
            ^ (sample as u64).wrapping_mul(0xa0761d6478bd642f)
            ^ (frame_seed as u64).wrapping_mul(0x9e3779b97f4a7c15)
            ^ 0xe7037ed1a0b428db;
        Self {
            streams,
            lane: 0,
            lanes: 1,
        }
    }
    pub(super) fn primary(streams: [u64; PRIMARY_STREAMS]) -> Self {
        Self {
            streams,
            lane: 0,
            lanes: PRIMARY_STREAMS,
        }
    }
    pub(super) fn next_bits(&mut self) -> u64 {
        let stream = &mut self.streams[self.lane];
        self.lane = (self.lane + 1) & (self.lanes - 1);
        *stream = stream.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = *stream;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    pub fn next(&mut self) -> f32 {
        ((self.next_bits() >> 41) as f32 + 0.5) / 8388608.
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn visible_normals_face_grazing_views_and_bound_metal_weights() {
        let n = [0., 0., 1.];
        for rough in [0.1, 0.4, 0.9] {
            let wo = unit([1., 0., 0.04]);
            let bsdf = Bsdf {
                diffuse_weight: 1.,
                diffuse_roughness: 0.,
                film: [0.; 3],
                film_ior: 1.5,
                wavelength_nm: None,
                base: [1.; 3],
                metal: 1.,
                rough,
                anisotropy: 0.,
                tangent: [0.; 3],
                specular: [0.04; 3],
                grazing: [1.; 3],
            };
            for i in 0..20000 {
                let mut rng = Rng::new(i, 7);
                let h = bsdf
                    .ggx(n, rough)
                    .visible_normal(wo, rng.next(), rng.next());
                assert!(dot(h, wo) > 0. && dot(h, n) >= 0.);
                assert!((dot(h, h) - 1.).abs() < 1e-5);
                if let Some((_, weight, _, _)) = bsdf.sample(n, wo, &mut rng) {
                    assert!(weight.iter().all(|v| v.is_finite() && *v <= 1.0001));
                }
            }
        }
    }
    #[test]
    fn grazing_visible_sampling_matches_independent_hemisphere_integral() {
        let n = [0., 0., 1.];
        let wo = unit([1., 0., 0.15]);
        let bsdf = Bsdf {
            diffuse_weight: 1.,
            diffuse_roughness: 0.,
            film: [0.; 3],
            film_ior: 1.5,
            wavelength_nm: None,
            base: [0.7; 3],
            metal: 0.6,
            rough: 0.6,
            anisotropy: 0.,
            tangent: [0.; 3],
            specular: [0.04; 3],
            grazing: [1.; 3],
        };
        let count = 200000;
        let mut sampled = 0.;
        let mut integrated = 0.;
        for i in 0..count {
            let mut rng = Rng::new(i, 13);
            if let Some((_, weight, _, _)) = bsdf.sample(n, wo, &mut rng) {
                sampled += weight[0] / count as f32;
            }
            // Uniform hemisphere proposal, independent of the GGX sampler/PDF.
            let z = rng.next();
            let phi = TAU * rng.next();
            let r = (1. - z * z).sqrt();
            let wi = [r * phi.cos(), r * phi.sin(), z];
            integrated += bsdf.eval(n, wo, wi).0[0] * z * TAU / count as f32;
        }
        assert!(
            (sampled - integrated).abs() < 0.015,
            "sampled {sampled}, independent integral {integrated}"
        );
    }
    #[test]
    fn furnace_reflectance_stays_finite_and_below_one() {
        for metal in [0., 0.5, 1.] {
            for rough in [0.1, 0.5, 1.] {
                let bsdf = Bsdf {
                    diffuse_weight: 1.,
                    diffuse_roughness: 0.,
                    film: [0.; 3],
                    film_ior: 1.5,
                    wavelength_nm: None,
                    base: [1.; 3],
                    metal,
                    rough,
                    anisotropy: 0.,
                    tangent: [0.; 3],
                    specular: [0.04; 3],
                    grazing: [1.; 3],
                };
                let mut sum = [0.; 3];
                let count = 20000;
                for i in 0..count {
                    let mut rng = Rng::new(i, 0);
                    if let Some((_, weight, _, _)) =
                        bsdf.sample([0., 0., 1.], [0., 0., 1.], &mut rng)
                    {
                        for c in 0..3 {
                            assert!(weight[c].is_finite() && weight[c] >= 0.);
                            sum[c] += weight[c] / count as f32;
                        }
                    }
                }
                assert!(
                    sum.iter().all(|v| *v <= 1.025),
                    "metal={metal} rough={rough} {sum:?}"
                );
                assert!(sum[0] > 0.25);
            }
        }
    }
    #[test]
    fn ior_weight_and_tint_change_reflection_without_a_grazing_ghost() {
        assert_eq!(dielectric_f0(1., 1.), 0.);
        assert!((dielectric_f0(1.5, 1.) - 0.04).abs() < 1e-6);
        assert!((dielectric_f0(1.5, 0.5) - 0.02).abs() < 1e-6);
        let n = [0., 0., 1.];
        let grazing = unit([1., 0., 0.01]);
        let clear = Bsdf {
            diffuse_weight: 1.,
            diffuse_roughness: 0.,
            film: [0.; 3],
            film_ior: 1.5,
            wavelength_nm: None,
            base: [0.; 3],
            metal: 0.,
            rough: 0.3,
            anisotropy: 0.,
            tangent: [0.; 3],
            specular: [0.; 3],
            grazing: [0.; 3],
        };
        assert_eq!(clear.eval(n, grazing, grazing).0, [0.; 3]);
        let tinted = Bsdf {
            specular: [0.16, 0., 0.],
            grazing: [1., 0., 0.],
            ..clear
        };
        let reflected = tinted.eval(n, n, n).0;
        assert!(reflected[0] > 0.);
        assert_eq!(reflected[1], 0.);
        assert_eq!(reflected[2], 0.);
    }
    #[test]
    fn normal_filtering_and_large_pdf_mis_remain_finite() {
        assert!((filtered_roughness(0.3, 1.) - 0.3).abs() < 1e-6);
        assert!(filtered_roughness(0.3, 0.5) > 0.3);
        assert_eq!(filtered_roughness(0.3, 0.), 1.);
        assert!((mis(1e30, 1e30) - 0.5).abs() < 1e-6);
        assert!(mis(1e30, 1.) > 0.9999);
        assert_eq!(mis(0., 0.), 0.);
    }
    #[test]
    fn reciprocal_bsdf() {
        let b = Bsdf {
            diffuse_weight: 1.,
            diffuse_roughness: 0.,
            film: [0.; 3],
            film_ior: 1.5,
            wavelength_nm: None,
            base: [0.8, 0.4, 0.1],
            metal: 0.4,
            rough: 0.3,
            anisotropy: 0.,
            tangent: [0.; 3],
            specular: [0.04; 3],
            grazing: [1.; 3],
        };
        let n = [0., 0., 1.];
        let a = unit([0.5, 0., 1.]);
        let c = unit([-0.2, 0.3, 1.]);
        let f = b.eval(n, a, c).0;
        let g = b.eval(n, c, a).0;
        for i in 0..3 {
            assert!((f[i] - g[i]).abs() < 1e-6);
        }
    }
}

/// Dielectric reflection/refraction in radiance transport, combined with the
/// existing base model and an energy-attenuating clear-coat lobe.
#[derive(Clone, Copy)]
pub struct Layers {
    pub reference: Option<crate::openpbr::Inputs>,
    pub base: Bsdf,
    pub transmission: f32,
    pub glass_rough: f32,
    pub tint: V3,
    pub thin: bool,
    pub coat: f32,
    pub coat_rough: f32,
    pub coat_ior: f32,
    pub coat_color: V3,
    pub coat_anisotropy: f32,
    pub coat_darkening: f32,
    pub coat_normal: Option<V3>,
    pub coat_tangent: Option<V3>,
    pub fuzz: f32,
    pub fuzz_color: V3,
    pub fuzz_rough: f32,
}
#[derive(Clone, Copy)]
pub struct Scatter {
    pub direction: V3,
    pub weight: V3,
    pub pdf: f32,
    pub delta: bool,
    pub transmitted: bool,
    pub glossy: bool,
}
fn fresnel_amplitude(cosine: f32, eta: f32) -> f32 {
    let transmitted = (1. - (1. - cosine * cosine) / (eta * eta)).max(0.).sqrt();
    (cosine - eta * transmitted) / (cosine + eta * transmitted).max(1e-8)
}

pub fn fresnel(c: f32, eta: f32) -> f32 {
    let c = c.abs().clamp(0., 1.);
    let sin2 = (1. - c * c) / (eta * eta);
    if sin2 >= 1. {
        return 1.;
    }
    let t = (1. - sin2).sqrt();
    let rs = (c - eta * t) / (c + eta * t).max(1e-12);
    let rp = (eta * c - t) / (eta * c + t).max(1e-12);
    (rs * rs + rp * rp) * 0.5
}
fn microfacet(rough: f32) -> Bsdf {
    Bsdf {
        diffuse_weight: 1.,
        diffuse_roughness: 0.,
        film: [0.; 3],
        film_ior: 1.5,
        wavelength_nm: None,
        base: [0.; 3],
        metal: 1.,
        rough: rough.max(0.001),
        anisotropy: 0.,
        tangent: [0.; 3],
        specular: [0.; 3],
        grazing: [1.; 3],
    }
}
impl Layers {
    pub(super) fn caustic_specular(&self, scatter: &Scatter) -> bool {
        scatter.delta
            || self.reference.is_some_and(|a| {
                scatter.glossy
                    && a.p[1][2] <= 0.001
                    && a.p[1][3] == 0.
                    && a.p[9][3] == 0.
                    && a.p[11][3] == 0.
            })
    }
    // Disney volume LTC sheen, using the same fit and coordinate convention as
    // the vendored OpenPBR fuzz lobe. The integrator supplies the cosine.
    pub(super) fn diffuse(&self, normal: V3, wo: V3, wi: V3) -> V3 {
        if let Some(reference) = self.reference {
            return reference.eval(normal, wo, wi, 2.).0;
        }
        mul(
            self.environment_diffuse(normal, wo, wi),
            self.fuzz_scale(normal, wi),
        )
    }

    pub(super) fn environment_diffuse(&self, normal: V3, wo: V3, wi: V3) -> V3 {
        if let Some(reference) = self.reference {
            return reference.eval(normal, wo, wi, 2.).0;
        }
        if dot(normal, wo) <= 0. || dot(normal, wi) <= 0. {
            return [0.; 3];
        }
        let cosine = dot(wo, unit(add(wo, wi))).clamp(0., 1.);
        let fresnel = self.base.reflectance(cosine);
        let attenuation = self.attenuation(normal, wo, wi);
        let fuzz = self.fuzz_scale(normal, wo);
        let scale = fuzz
            * self.base.diffuse_factor(normal, wo, wi)
            * self.base.diffuse_weight
            * (1. - self.base.metal)
            * (1. - self.transmission)
            / PI;
        std::array::from_fn(|i| self.base.base[i] * (1. - fresnel[i]) * attenuation[i] * scale)
    }

    fn fuzz_coeffs(&self, cosine: f32) -> V3 {
        let row = self.fuzz_rough.clamp(0., 0.999999) * 31.;
        let col = cosine.clamp(0., 0.999999) * 31.;
        let r = row as usize;
        let c = col as usize;
        let rf = row - r as f32;
        let cf = col - c as f32;
        std::array::from_fn(|i| {
            let a =
                fuzz_lut::LUT[r * 32 + c][i] * (1. - cf) + fuzz_lut::LUT[r * 32 + c + 1][i] * cf;
            let b = fuzz_lut::LUT[(r + 1) * 32 + c][i] * (1. - cf)
                + fuzz_lut::LUT[(r + 1) * 32 + c + 1][i] * cf;
            a * (1. - rf) + b * rf
        })
    }
    fn fuzz_frame(n: V3, wo: V3) -> (V3, V3) {
        let v = sub(wo, mul(n, dot(n, wo)));
        let t = if dot(v, v) > 1e-10 {
            unit(v)
        } else {
            frame(n).0
        };
        (t, cross(n, t))
    }
    fn fuzz_pdf(&self, n: V3, wo: V3, wi: V3) -> f32 {
        let z = dot(n, wi);
        if z <= 0. || dot(n, wo) <= 0. {
            return 0.;
        }
        let k = self.fuzz_coeffs(dot(n, wo));
        let (t, b) = Self::fuzz_frame(n, wo);
        let v = [k[0] * dot(t, wi) + k[1] * z, k[0] * dot(b, wi), z];
        let d = dot(v, v);
        if d <= 0. {
            0.
        } else {
            z / PI * (k[0] / d).powi(2)
        }
    }
    pub(super) fn fuzz_scale(&self, n: V3, wo: V3) -> f32 {
        1. - self.fuzz * self.fuzz_coeffs(dot(n, wo))[2]
    }
    fn fuzz_probability(&self, n: V3, wo: V3) -> f32 {
        let r = self.fuzz * self.fuzz_coeffs(dot(n, wo))[2];
        (r * self.fuzz_color.iter().copied().fold(0., f32::max)).clamp(0., 0.95)
    }
    pub fn eval(&self, n: V3, wo: V3, wi: V3, eta: f32) -> (V3, f32) {
        if let Some(reference) = self.reference {
            return reference.eval(
                n,
                wo,
                wi,
                if self.base.diffuse_weight == 0. {
                    1.
                } else {
                    0.
                },
            );
        }
        let (base, pdf) = self.under_eval(n, wo, wi, eta);
        if self.fuzz == 0. {
            return (base, pdf);
        }
        let fp = self.fuzz_pdf(n, wo, wi);
        let r = self.fuzz * self.fuzz_coeffs(dot(n, wo))[2];
        let p = self.fuzz_probability(n, wo);
        (
            add(
                mul(base, self.fuzz_scale(n, wo)),
                mul(self.fuzz_color, fp * r / dot(n, wi).max(1e-10)),
            ),
            pdf * (1. - p) + fp * p,
        )
    }
    pub fn sample(&self, n: V3, wo: V3, eta: f32, rng: &mut Rng) -> Option<Scatter> {
        if let Some(reference) = self.reference {
            return reference.sample(
                wo,
                if self.base.diffuse_weight == 0. {
                    1.
                } else {
                    0.
                },
                rng,
            );
        }
        if self.fuzz == 0. {
            return self.under_sample(n, wo, eta, rng);
        }
        let p = self.fuzz_probability(n, wo);
        let mut next = if rng.next() < p {
            let k = self.fuzz_coeffs(dot(n, wo));
            if k[0] <= 0. {
                return None;
            }
            let v = cosine([0., 0., 1.], rng.next(), rng.next());
            let (t, b) = Self::fuzz_frame(n, wo);
            let wi = unit(add(
                add(mul(t, (v[0] - k[1] * v[2]) / k[0]), mul(b, v[1] / k[0])),
                mul(n, v[2]),
            ));
            Scatter {
                direction: wi,
                weight: [0.; 3],
                pdf: 0.,
                delta: false,
                transmitted: false,
                glossy: true,
            }
        } else {
            self.under_sample(n, wo, eta, rng)?
        };
        if next.delta {
            next.weight = mul(next.weight, self.fuzz_scale(n, wo) / (1. - p));
        } else {
            let (f, pdf) = self.eval(n, wo, next.direction, eta);
            if pdf <= 0. {
                return None;
            }
            next.weight = mul(f, dot(n, next.direction).abs() / pdf);
            next.pdf = pdf;
        }
        Some(next)
    }

    fn coat_bsdf(&self) -> Bsdf {
        Bsdf {
            diffuse_weight: 1.,
            diffuse_roughness: 0.,
            film: [0.; 3],
            film_ior: 1.5,
            wavelength_nm: None,
            base: [dielectric_f0(self.coat_ior, 1.); 3],
            anisotropy: self.coat_anisotropy,
            tangent: self.coat_tangent.unwrap_or(self.base.tangent),
            ..microfacet(self.coat_rough.max(0.03))
        }
    }
    pub(super) fn attenuation(&self, n: V3, wo: V3, wi: V3) -> V3 {
        let n = self.coat_normal.unwrap_or(n);
        let f = (1. - self.coat * fresnel(dot(n, wo), self.coat_ior))
            * (1. - self.coat * fresnel(dot(n, wi).abs(), self.coat_ior));
        self.coat_color
            .map(|v| f * (1. - self.coat * self.coat_darkening * (1. - v.clamp(0., 1.))))
    }
    fn glass_delta(&self) -> bool {
        self.base.anisotropy == 0. && (self.thin || self.glass_rough <= 0.01)
    }
    fn glass_fresnel(&self, cosine: f32, eta: f32) -> (V3, f32) {
        let bare = fresnel(cosine, eta);
        if self.base.film[0] <= 0. || self.base.film[1] <= 0. || eta < 1. || bare >= 1. {
            return ([bare; 3], bare);
        }
        let coated = self.base.with_film([bare; 3], cosine.clamp(0., 1.), eta);
        (coated, (coated[0] + coated[1] + coated[2]) / 3.)
    }
    fn glass_eval(&self, n: V3, wo: V3, wi: V3, eta: f32) -> (V3, f32) {
        if self.glass_delta() {
            return ([0.; 3], 0.);
        }
        let nv = dot(n, wo);
        let nl = dot(n, wi);
        if nv <= 0. || nl.abs() < 1e-8 || (self.thin && nl < 0.) {
            return ([0.; 3], 0.);
        }
        let reflection = nl > 0.;
        let mut h = unit(if reflection {
            add(wo, wi)
        } else {
            add(wo, mul(wi, eta))
        });
        if dot(h, n) < 0. {
            h = mul(h, -1.);
        }
        let oh = dot(wo, h);
        let ih = dot(wi, h);
        if oh <= 0. || (reflection && ih <= 0.) || (!reflection && ih >= 0.) {
            return ([0.; 3], 0.);
        }
        let ggx = self.base.ggx(n, self.glass_rough);
        let d = ggx.distribution(h);
        let mask_view = ggx.masking(wo);
        let g = mask_view * ggx.masking(wi);
        let (reflectance, f) = self.glass_fresnel(oh, eta);
        if reflection {
            (
                mul(reflectance, d * g / (4. * nv * nl).max(1e-12)),
                f * d * mask_view / (4. * nv).max(1e-12),
            )
        } else {
            let denom = (oh + eta * ih).powi(2).max(1e-20);
            let value = d * g * (oh * ih).abs() / (nv * nl.abs() * denom).max(1e-20);
            (
                mul(product(self.tint, reflectance.map(|f| 1. - f)), value),
                (1. - f) * d * mask_view * oh / nv * eta * eta * ih.abs() / denom,
            )
        }
    }
    fn under_eval(&self, n: V3, wo: V3, wi: V3, eta: f32) -> (V3, f32) {
        let (base, bp) = self.base.eval(n, wo, wi);
        let (glass, gp) = self.glass_eval(n, wo, wi, eta);
        let under = add(
            mul(base, 1. - self.transmission),
            mul(glass, self.transmission),
        );
        let coat_normal = self.coat_normal.unwrap_or(n);
        let (coat, cp) = if dot(n, wi) > 0. {
            self.coat_bsdf().eval(coat_normal, wo, wi)
        } else {
            ([0.; 3], 0.)
        };
        let cosine_ratio = if self.coat_normal.is_some() {
            dot(coat_normal, wi).max(0.) / dot(n, wi).abs().max(1e-6)
        } else {
            1.
        };
        let pc = self.coat * 0.25;
        (
            add(
                product(under, self.attenuation(n, wo, wi)),
                mul(coat, self.coat * cosine_ratio),
            ),
            (1. - pc) * ((1. - self.transmission) * bp + self.transmission * gp) + pc * cp,
        )
    }
    fn under_sample(&self, n: V3, wo: V3, eta: f32, rng: &mut Rng) -> Option<Scatter> {
        // Preserve the original estimator and RNG sequence when layers are absent.
        if self.transmission == 0. && self.coat == 0. {
            return self
                .base
                .sample(n, wo, rng)
                .map(|(direction, weight, pdf, glossy)| Scatter {
                    direction,
                    weight,
                    pdf,
                    delta: false,
                    transmitted: false,
                    glossy,
                });
        }
        let pc = self.coat * 0.25;
        let wi;
        let glossy;
        if rng.next() < pc {
            glossy = true;
            wi = self
                .coat_bsdf()
                .sample(self.coat_normal.unwrap_or(n), wo, rng)?
                .0;
            if dot(n, wi) <= 0. {
                return None;
            }
        } else if rng.next() < self.transmission {
            glossy = true;
            let delta = self.glass_delta();
            let h = if delta {
                n
            } else {
                let u = rng.next();
                let v = rng.next();
                self.base.ggx(n, self.glass_rough).visible_normal(wo, u, v)
            };
            let oh = dot(wo, h);
            if oh <= 0. {
                return None;
            }
            let (reflectance, f) = self.glass_fresnel(oh, eta);
            let reflection = rng.next() < f;
            wi = if reflection {
                sub(mul(h, 2. * oh), wo)
            } else if self.thin {
                mul(wo, -1.)
            } else {
                let k = 1. - (1. - oh * oh) / (eta * eta);
                if k < 0. {
                    return None;
                }
                add(mul(wo, -1. / eta), mul(h, oh / eta - k.sqrt()))
            };
            // Microfacet events crossing the wrong macro hemisphere have zero
            // support; do not reinterpret a reflection as a refraction in eval.
            if (dot(n, wi) > 0.) != reflection {
                return None;
            }
            if delta || (self.thin && !reflection) {
                let weight = if reflection {
                    mul(reflectance, 1. / f.max(1e-20))
                } else {
                    let balance = reflectance.map(|v| (1. - v) / (1. - f).max(1e-20));
                    mul(
                        product(self.tint, balance),
                        if self.thin { 1. } else { 1. / (eta * eta) },
                    )
                };
                return Some(Scatter {
                    direction: unit(wi),
                    weight: mul(product(weight, self.attenuation(n, wo, wi)), 1. / (1. - pc)),
                    pdf: 0.,
                    delta: true,
                    transmitted: !reflection,
                    glossy,
                });
            }
        } else {
            let sample = self.base.sample(n, wo, rng)?;
            wi = sample.0;
            glossy = sample.3;
        }
        let (f, pdf) = self.under_eval(n, wo, wi, eta);
        if pdf <= 0. {
            return None;
        }
        Some(Scatter {
            direction: unit(wi),
            weight: mul(f, dot(n, wi).abs() / pdf),
            pdf,
            delta: false,
            transmitted: dot(n, wi) < 0.,
            glossy,
        })
    }
}

#[cfg(test)]
mod layer_tests {
    use super::*;
    fn glass(rough: f32) -> Layers {
        Layers {
            reference: None,
            base: Bsdf {
                diffuse_weight: 1.,
                diffuse_roughness: 0.,
                film: [0.; 3],
                film_ior: 1.5,
                wavelength_nm: None,
                base: [0.8; 3],
                metal: 0.,
                rough: 0.3,
                anisotropy: 0.,
                tangent: [0.; 3],
                specular: [0.04; 3],
                grazing: [1.; 3],
            },
            transmission: 1.,
            glass_rough: rough,
            tint: [1.; 3],
            thin: false,
            coat: 0.,
            coat_rough: 0.1,
            coat_ior: 1.5,
            coat_color: [1.; 3],
            coat_anisotropy: 0.,
            coat_darkening: 1.,
            coat_normal: None,
            coat_tangent: None,
            fuzz: 0.,
            fuzz_color: [1.; 3],
            fuzz_rough: 0.5,
        }
    }
    #[test]
    fn fuzz_sampling_matches_independent_integral_and_conserves_energy() {
        for rough in [0.2, 0.5, 0.9] {
            for z in [0.15, 1.] {
                let mut g = glass(0.3);
                g.transmission = 0.;
                g.base.base = [0.5; 3];
                g.fuzz = 1.;
                g.fuzz_color = [0.7, 0.4, 0.2];
                g.fuzz_rough = rough;
                let n = [0., 0., 1.];
                let wo = unit([(1f32 - z * z).sqrt(), 0., z]);
                let count = 100000;
                let mut sampled = [0.; 3];
                let mut integrated = [0.; 3];
                for i in 0..count {
                    let mut rng = Rng::new(i, 17);
                    if let Some(s) = g.sample(n, wo, 1.5, &mut rng) {
                        assert!(s.weight.iter().all(|v| v.is_finite() && *v >= 0.));
                        sampled = add(sampled, mul(s.weight, 1. / count as f32));
                    }
                    let wi = cosine(n, rng.next(), rng.next());
                    integrated = add(integrated, mul(g.eval(n, wo, wi, 1.5).0, PI / count as f32));
                }
                for c in 0..3 {
                    assert!(
                        (sampled[c] - integrated[c]).abs() < 0.025,
                        "rough {rough} z {z}: {sampled:?} vs {integrated:?}"
                    );
                    assert!(sampled[c] <= 1.025);
                }
            }
        }
    }

    #[test]
    fn specular_anisotropy_stretches_highlights_along_the_surface_tangent() {
        let mut layers = glass(0.3);
        let n = [0., 0., 1.];
        let along_u = unit([0.2, 0., 1.]);
        let along_v = unit([0., 0.2, 1.]);
        let glass_at = |layers: &Layers, wi| layers.glass_eval(n, n, wi, 1.5);
        assert_eq!(glass_at(&layers, along_u), glass_at(&layers, along_v));

        layers.base.anisotropy = 0.8;
        layers.base.tangent = [1., 0., 0.];
        let (wider, wider_pdf) = glass_at(&layers, along_u);
        let (narrower, narrower_pdf) = glass_at(&layers, along_v);
        assert!(wider[0] > narrower[0] * 2.);
        assert!(wider_pdf > narrower_pdf * 2.);
        assert!(layers.base.eval(n, n, along_u).0[0] > layers.base.eval(n, n, along_v).0[0]);

        layers.thin = true;
        assert_eq!(glass_at(&layers, along_u), (wider, wider_pdf));
        assert_eq!(glass_at(&layers, mul(n, -1.)), ([0.; 3], 0.));
        layers.base.tangent = [0., 1., 0.];
        assert_eq!(glass_at(&layers, along_v), (wider, wider_pdf));
    }

    #[test]
    fn fuzz_over_delta_glass_preserves_discrete_transmission_energy() {
        let mut g = glass(0.);
        g.fuzz = 1.;
        g.fuzz_color = [0.45; 3];
        g.fuzz_rough = 0.8;
        let n = [0., 0., 1.];
        let count = 100000;
        let mut transmitted = 0.;
        for i in 0..count {
            if let Some(s) = g.sample(n, n, 1.5, &mut Rng::new(i, 23)) {
                assert!(s.weight.iter().all(|v| v.is_finite() && *v >= 0.));
                if s.transmitted {
                    assert!(s.delta);
                    transmitted += s.weight[0] / count as f32;
                }
            }
        }
        // Fuzz removes its view-side coverage from all underlying transport,
        // including the discrete refraction event; selection probability cancels.
        let expected = g.fuzz_scale(n, n) * (1. - 0.04) / 2.25;
        assert!(
            (transmitted - expected).abs() < 0.005,
            "{transmitted} vs {expected}"
        );
    }

    #[test]
    fn glass_obeys_snell_fresnel_and_total_internal_reflection() {
        assert!((fresnel(1., 1.5) - 0.04).abs() < 1e-6);
        let n = [0., 0., 1.];
        let wo = unit([0.5, 0., 0.8660254]);
        let g = glass(0.);
        let mut transmitted = None;
        for i in 0..100 {
            let s = g.sample(n, wo, 1.5, &mut Rng::new(i, 0)).unwrap();
            if s.transmitted {
                transmitted = Some(s);
                break;
            }
        }
        let s = transmitted.unwrap();
        assert!(s.delta);
        assert!((s.direction[0] + wo[0] / 1.5).abs() < 1e-5);
        assert!((s.weight[0] - 1. / 2.25).abs() < 1e-5);
        let internal = unit([0.9, 0., 0.4358899]);
        for i in 0..100 {
            let s = g
                .sample(n, internal, 1. / 1.5, &mut Rng::new(i, 0))
                .unwrap();
            assert!(!s.transmitted);
            assert!((s.weight[0] - 1.).abs() < 1e-5);
        }
    }
    #[test]
    fn rough_glass_and_coat_have_finite_bounded_sampled_energy() {
        for rough in [0.03, 0.3, 0.8] {
            for coat in [0., 1.] {
                let mut g = glass(rough);
                g.coat = coat;
                let mut sum = [0.; 3];
                for i in 0..30000 {
                    if let Some(s) = g.sample([0., 0., 1.], [0., 0., 1.], 1.5, &mut Rng::new(i, 3))
                    {
                        assert!(s.weight.iter().all(|v| v.is_finite() && *v >= 0.));
                        sum = add(sum, mul(s.weight, 1. / 30000.));
                    }
                }
                assert!(
                    sum.iter().all(|v| *v > 0.15 && *v < 1.03),
                    "rough {rough}, coat {coat}, energy {sum:?}"
                );
            }
        }
    }
}
