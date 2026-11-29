//! Finite-emitter photon estimate for sharp glass paths ending on diffuse surfaces.
use super::*;
use std::collections::HashMap;

pub(crate) const DEFAULT_PHOTON_COUNT: u32 = 131_072;
pub(crate) const MAX_PHOTON_COUNT: u32 = 524_288;

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(crate) struct Settings {
    pub radius: f32,
    pub count: u32,
    pub depth: u32,
    pub thickness: f32,
    pub guiding: f32,
    pub glass_softness: f32,
}

pub(crate) fn participates(material: &serde_json::Value) -> bool {
    material["beaverPhotonCaustics"] != false
}

pub(crate) fn guide_bounds(
    doc: &Document,
    assets: &SceneAssets,
    cancel: &AtomicBool,
) -> Option<[f32; 4]> {
    guide_bounds_at(doc, assets, doc.bounds(), cancel)
}

pub(crate) fn guide_bounds_at(
    doc: &Document,
    assets: &SceneAssets,
    (center, extent): (V3, f32),
    cancel: &AtomicBool,
) -> Option<[f32; 4]> {
    let candidates: Vec<_> = doc
        .materials
        .iter()
        .enumerate()
        .map(|(i, material)| {
            participates(material)
                && input(material, "transmission_weight", [0.; 3])[0] > 0.
                && (input(material, "geometry_thin_walled", [0.; 3])[0] > 0.5
                    || input(material, "specular_roughness", [0.3; 3])[0] <= 0.02
                    || assets
                        .materials
                        .get(i)
                        .is_some_and(|m| m.get("specular_roughness").is_some()))
        })
        .collect();
    let mut low = [f32::INFINITY; 3];
    let mut high = [f32::NEG_INFINITY; 3];
    for (index, triangle) in doc.triangles.iter().enumerate() {
        if index % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        if candidates[triangle.material] {
            for position in triangle.positions {
                for axis in 0..3 {
                    low[axis] = low[axis].min(position[axis]);
                    high[axis] = high[axis].max(position[axis]);
                }
            }
        }
    }
    let diagonal = sub(high, low);
    if !diagonal.iter().all(|v| v.is_finite()) {
        return None;
    }
    let [x, y, z] = mul(sub(add(low, mul(diagonal, 0.5)), center), 2. / extent);
    let radius = dot(diagonal, diagonal).sqrt() / extent;
    Some([x, y, z, radius.max(1e-5)])
}

fn launch(position: V3, normal: V3, guide: [f32; 4], strength: f32, rng: &mut Rng) -> (V3, f32) {
    let [x, y, z, radius] = guide;
    let delta = sub([x, y, z], position);
    let distance2 = dot(delta, delta);
    let probability = if distance2 > radius * radius {
        strength
    } else {
        0.
    };
    if probability <= 0. {
        return (cosine(normal, rng.next(), rng.next()), PI);
    }
    let axis = unit(delta);
    let sin2 = radius * radius / distance2;
    let width = (sin2 / (1. + (1. - sin2).sqrt())).max(1e-6);
    let guided = rng.next() < probability;
    let direction = if guided {
        let z = 1. - rng.next() * width;
        let angle = rng.next() * 2. * PI;
        let radial = (1. - z * z).sqrt();
        let (tangent, bitangent) = bsdf::frame(axis);
        add(
            mul(axis, z),
            add(
                mul(tangent, radial * angle.cos()),
                mul(bitangent, radial * angle.sin()),
            ),
        )
    } else {
        cosine(normal, rng.next(), rng.next())
    };
    let cosine = dot(normal, direction).max(0.);
    let cone_pdf = if guided || dot(axis, direction) >= 1. - width {
        1. / (2. * PI * width)
    } else {
        0.
    };
    let pdf = (1. - probability) * cosine / PI + probability * cone_pdf;
    (direction, cosine / pdf.max(1e-20))
}

type Cell = [i32; 3];

struct Photon {
    position: V3,
    material: usize,
    normal: V3,
    incoming: V3,
    power: V3,
}

pub(super) struct Caustics {
    pub(super) settings: Settings,
    grid: HashMap<Cell, Vec<Photon>>,
}

impl Caustics {
    fn cell(&self, position: V3) -> Cell {
        position.map(|axis| (axis / self.settings.radius).floor() as i32)
    }

    pub(super) fn build(
        scene: &TraceScene,
        settings: Settings,
        guide: [f32; 4],
        cancel: &AtomicBool,
    ) -> Option<Self> {
        let mut map = Self {
            settings,
            grid: HashMap::new(),
        };
        if scene.emitters.entries.is_empty() {
            return Some(map);
        }
        for i in 0..settings.count {
            if i % 256 == 0 && cancel.load(Ordering::Relaxed) {
                return None;
            }
            let mut rng = Rng::for_frame(i as usize, 0xc4a5, scene.frame_seed);
            if let Some(photon) = Self::trace(scene, settings, guide, &mut rng) {
                map.grid
                    .entry(map.cell(photon.position))
                    .or_default()
                    .push(photon);
            }
        }
        Some(map)
    }

    fn trace(
        scene: &TraceScene,
        settings: Settings,
        guide: [f32; 4],
        rng: &mut Rng,
    ) -> Option<Photon> {
        let emitter = scene.emitters.select(rng.next())?;
        let triangle = &scene.triangles[emitter.triangle as usize];
        let root = rng.next().sqrt();
        let v = rng.next();
        let bary = [1. - root, root * (1. - v), root * v];
        let normal = unit(cross(
            sub(triangle.positions[1], triangle.positions[0]),
            sub(triangle.positions[2], triangle.positions[0]),
        ));
        let position = interpolate(triangle.positions, bary);
        let material = &scene.materials[triangle.material];
        let outgoing = if material.analytic || rng.next() < 0.5 {
            normal
        } else {
            mul(normal, -1.)
        };
        let hit = Hit {
            triangle: emitter.triangle as usize,
            distance: 0.,
            bary,
        };
        let surface = scene.surface(
            &hit,
            Ray {
                origin: position,
                direction: mul(outgoing, -1.),
            },
        );
        let sides = if material.analytic { 1. } else { 2. };
        let (uv, uv1) = scene.uv(&hit);
        // Emission is weighted by presence, as in light sampling.
        let presence = (material.opacity
            * material
                .maps
                .get("geometry_opacity")
                .map_or(1., |map| map.sample(uv, uv1)[0]))
        .clamp(0., 1.);
        if presence <= 0. {
            return None;
        }
        let (direction, launch_weight) = launch(position, outgoing, guide, settings.guiding, rng);
        if launch_weight == 0. {
            return None;
        }
        let light_bit = material.light_bit;
        let mut power = mul(
            surface.emission,
            presence * launch_weight * sides / emitter.area_pdf.max(1e-20),
        );
        let mut ray = Ray {
            origin: add(position, mul(outgoing, 2. * scene.ray_epsilon)),
            direction,
        };
        let mut transmitted = false;
        let mut media = media::Media::new(scene.dielectric_priorities);
        let mut depth = 0;
        let mut inactive_boundaries = 0;
        while depth < settings.depth {
            let hit = scene.hit(ray)?;
            if let Some(medium) = media.active() {
                power = product(
                    power,
                    medium.absorption.map(|sigma| (-sigma * hit.distance).exp()),
                );
            }
            let mut surface = scene.surface(&hit, ray);
            let material = scene.triangles[hit.triangle].material;
            let properties = &scene.materials[material];
            if !participates(&properties.authored) {
                break;
            }
            surface.soften_glass(settings.glass_softness, properties.glass_frosting);
            if transmitted
                && surface.front
                && surface.layers.transmission < 1.
                && surface.bsdf.metal < 1.
                && surface.layers.base.base.iter().any(|value| *value > 0.)
            {
                if properties.light_mask & light_bit == 0 {
                    return None;
                }
                return Some(Photon {
                    position: surface.position,
                    material,
                    normal: surface.geometric,
                    incoming: mul(ray.direction, -1.),
                    power,
                });
            }
            let crossing = media.crossing(&surface, material, properties.dielectric_priority);
            if let Some((next_media, _, true)) = crossing {
                if inactive_boundaries >= 128 {
                    break;
                }
                inactive_boundaries += 1;
                media = next_media;
                ray.origin = sub(
                    surface.position,
                    mul(surface.geometric, 2. * scene.ray_epsilon),
                );
                continue;
            }
            let eta = crossing.map_or_else(
                || surface.ior / media.active().unwrap().ior,
                |(_, eta, _)| eta,
            );
            let scatter =
                surface
                    .layers
                    .sample(surface.normal, mul(ray.direction, -1.), eta, rng)?;
            let inside = dot(scatter.direction, surface.geometric) < 0.;
            if !surface.layers.caustic_specular(&scatter) || inside != scatter.transmitted {
                break;
            }
            power = product(power, scatter.weight);
            if scatter.transmitted && !surface.layers.thin {
                if surface.scattering.iter().any(|value| *value > 0.) || surface.dispersion != 0. {
                    break;
                }
                power = mul(power, eta * eta); // Light paths transport flux, without radiance scaling.
                media = crossing?.0;
            }
            if !power.iter().all(|value| value.is_finite()) {
                break;
            }
            transmitted |= scatter.transmitted;
            ray = Ray {
                origin: add(
                    surface.position,
                    mul(
                        surface.geometric,
                        if inside {
                            -2. * scene.ray_epsilon
                        } else {
                            2. * scene.ray_epsilon
                        },
                    ),
                ),
                direction: scatter.direction,
            };
            depth += 1;
        }
        None
    }

    pub(super) fn gather(&self, surface: &Surface, material: usize, outgoing: V3) -> V3 {
        let mut sum = [0.; 3];
        let radius2 = self.settings.radius * self.settings.radius;
        let [cx, cy, cz] = self.cell(surface.position);
        for z in -1..=1 {
            for y in -1..=1 {
                for x in -1..=1 {
                    let Some(photons) = self.grid.get(&[cx + x, cy + y, cz + z]) else {
                        continue;
                    };
                    for photon in photons {
                        let delta = sub(photon.position, surface.position);
                        let distance2 = dot(delta, delta);
                        if photon.material == material
                            && distance2 < radius2
                            && dot(surface.geometric, photon.normal) > 0.9
                            && dot(delta, surface.geometric).abs()
                                < self.settings.radius * self.settings.thickness
                        {
                            sum = add(
                                sum,
                                mul(
                                    product(
                                        photon.power,
                                        surface.layers.diffuse(
                                            surface.normal,
                                            outgoing,
                                            photon.incoming,
                                        ),
                                    ),
                                    1. - distance2 / radius2,
                                ),
                            );
                        }
                    }
                }
            }
        }
        mul(sum, 2. / (PI * radius2 * self.settings.count as f32))
    }
}

impl TraceScene {
    pub(crate) fn prepare_caustics(
        &mut self,
        settings: Settings,
        guide: Option<[f32; 4]>,
        cancel: &AtomicBool,
    ) -> bool {
        self.caustics = guide
            .and_then(|guide| Caustics::build(self, settings, guide, cancel))
            .filter(|map| !map.grid.is_empty());
        !cancel.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
pub(crate) fn test_document() -> Document {
    let mut doc = Document::obj(
        "v -2 -1 -2\nv 2 -1 -2\nv 2 -1 2\nv -2 -1 2\nf 1 4 3 2\n",
        "Ground".into(),
    )
    .unwrap();
    let mut glass = Document::obj(
        "v -1 0 -1\nv 1 0 -1\nv 1 0 1\nv -1 0 1\nf 1 4 3 2\n",
        "Glass".into(),
    )
    .unwrap();
    for (key, value) in [
        ("transmission_weight", 1.),
        ("geometry_thin_walled", 1.),
        ("specular_roughness", 0.),
    ] {
        set_input(&mut glass.materials[0], key, [value; 3]);
    }
    doc.append_model(glass).unwrap();
    let index = crate::editor_lights::add_light(&mut doc);
    let mut light = crate::editor_lights::AreaLight::read(&doc, index).unwrap();
    light.position = [0., 1., 0.];
    light.target = [0.; 3];
    light.size = [0.5; 2];
    light.install(&mut doc, index);
    doc
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finite_emitter_deposits_photons_through_a_thin_glass_sheet() {
        let mut doc = test_document();
        let cancel = AtomicBool::new(false);
        let mut scene = TraceScene::new(&doc, SceneAssets::new(&doc), &cancel).unwrap();
        let guide = guide_bounds(&doc, &scene.assets, &cancel);
        let settings = Settings {
            radius: 0.08,
            count: 8192,
            depth: 4,
            thickness: 0.1,
            guiding: 0.5,
            glass_softness: 0.,
        };
        assert!(scene.prepare_caustics(settings, guide, &cancel));
        let map = scene
            .caustics
            .as_ref()
            .expect("the receiver should catch photons");
        assert!(
            map.grid
                .values()
                .flatten()
                .any(|photon| photon.material == 0 && photon.power[0] > 0.)
        );
        assert!(scene.prepare_caustics(
            Settings {
                depth: 1,
                ..settings
            },
            guide,
            &cancel
        ));
        assert!(
            scene.caustics.is_none(),
            "one hit cannot pass through glass and reach the floor"
        );

        doc.materials[0]["beaverLightMask"] = serde_json::json!(ENVIRONMENT_LIGHT);
        let mut masked = TraceScene::new(&doc, SceneAssets::new(&doc), &cancel).unwrap();
        assert!(masked.prepare_caustics(settings, guide, &cancel));
        assert!(
            masked.caustics.is_none(),
            "the floor excludes the emitter group"
        );
        doc.materials[0]["beaverLightMask"] = serde_json::json!(ALL_LIGHTS);

        doc.materials[0]["beaverPhotonCaustics"] = serde_json::json!(false);
        let mut scene = TraceScene::new(&doc, SceneAssets::new(&doc), &cancel).unwrap();
        assert!(scene.prepare_caustics(settings, guide, &cancel));
        assert!(scene.caustics.is_none(), "the floor declined photons");
    }
}
