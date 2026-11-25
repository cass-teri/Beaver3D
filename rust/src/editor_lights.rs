//! Editable finite area lights use the shared emissive-triangle renderer.
use crate::document::*;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AreaLight {
    pub position: V3,
    pub target: V3,
    pub size: [f32; 2],
    pub color: V3,
    pub intensity: f32,
    pub enabled: bool,
    #[serde(default)]
    pub studio_role: Option<String>,
}
impl AreaLight {
    pub fn read(doc: &Document, material: usize) -> Option<Self> {
        serde_json::from_value(doc.materials.get(material)?["beaverEditorLight"].clone()).ok()
    }
    pub fn basis(&self) -> (V3, V3, V3) {
        let direction = sub(self.target, self.position);
        let n = if dot(direction, direction) < 1e-12 {
            [0., 0., -1.]
        } else {
            unit(direction)
        };
        let reference = if n[1].abs() > 0.99 {
            [0., 0., 1.]
        } else {
            [0., 1., 0.]
        };
        let right = unit(cross(reference, n));
        (right, cross(n, right), n)
    }
    pub fn corners(&self) -> [V3; 4] {
        let (right, up, _) = self.basis();
        [[-1., -1.], [1., -1.], [1., 1.], [-1., 1.]].map(|p| {
            add(
                self.position,
                add(
                    mul(right, p[0] * self.size[0] * 0.5),
                    mul(up, p[1] * self.size[1] * 0.5),
                ),
            )
        })
    }
    pub fn install(&self, doc: &mut Document, material: usize) {
        let m = &mut doc.materials[material];
        m["beaverEditorLight"] = json!(self);
        m["beaverAnalyticLight"] = json!(true);
        m["inputs"]["base_weight"] = json!({"value":[0.,0.,0.]});
        m["inputs"]["specular_weight"] = json!({"value":[0.,0.,0.]});
        m["inputs"]["emission_color"] = json!({"value":self.color});
        let power = if self.enabled { self.intensity } else { 0. };
        m["inputs"]["emission_luminance"] = json!({"value":[power,power,power]});
        doc.triangles.retain(|t| t.material != material);
        if self.enabled && self.studio_role.is_none() {
            let corners = self.corners();
            let normal = self.basis().2;
            for indices in [[0, 1, 2], [0, 2, 3]] {
                doc.triangles.push(Triangle {
                    positions: indices.map(|i| corners[i]),
                    normals: [normal; 3],
                    uv: [[0., 0.], [1., 0.], [1., 1.]],
                    colors: None,
                    uv1: None,
                    material,
                });
            }
        }
    }
}
pub fn all(doc: &Document) -> Vec<(usize, AreaLight)> {
    (0..doc.materials.len())
        .filter_map(|i| AreaLight::read(doc, i).map(|light| (i, light)))
        .collect()
}
pub fn add_light(doc: &mut Document) -> usize {
    let (center, extent) = doc.bounds();
    let index = doc.materials.len();
    let name = format!(
        "Area light {}",
        all(doc)
            .iter()
            .filter(|(_, l)| l.studio_role.is_none())
            .count()
            + 1
    );
    doc.materials.push(material(&name, [0.; 3], 0., 1.));
    AreaLight {
        position: add(center, mul([0.7, 0.6, 0.8], extent * 0.5)),
        target: center,
        size: [extent * 0.4; 2],
        color: [1.; 3],
        intensity: 15.,
        enabled: true,
        studio_role: None,
    }
    .install(doc, index);
    index
}
/// Studio sources are directional; position and aim define their world direction.
pub fn ensure_studio(doc: &mut Document, camera: &crate::viewport::Camera, angle: f32) -> usize {
    let existing = all(doc);
    if ["key", "fill", "rim"].iter().all(|role| {
        existing
            .iter()
            .any(|(_, light)| light.studio_role.as_deref() == Some(*role))
    }) {
        return 0;
    }
    let (center, extent) = doc.bounds();
    let mut added = 0;
    for (role, name, direction) in [
        ("key", "Key light", unit([angle.cos(), 0.8, angle.sin()])),
        ("fill", "Fill light", unit([-0.7, 0.3, 0.6])),
        ("rim", "Rim light", unit([0.35, 0.55, -0.8])),
    ] {
        if all(doc)
            .iter()
            .any(|(_, l)| l.studio_role.as_deref() == Some(role))
        {
            continue;
        }
        let index = doc.materials.len();
        doc.materials.push(material(name, [0.; 3], 0., 1.));
        let direction = crate::light_editor::unrotate(camera, direction);
        AreaLight {
            position: add(center, mul(direction, extent * 0.75)),
            target: center,
            size: [extent * 0.15; 2],
            color: [1.; 3],
            intensity: 0.,
            enabled: role != "rim",
            studio_role: Some(role.into()),
        }
        .install(doc, index);
        added += 1;
    }
    added
}
pub fn studio_options(
    doc: &Document,
    camera: &crate::viewport::Camera,
    angle: f32,
) -> ([V3; 3], [bool; 3], [V3; 3]) {
    let mut directions = [
        unit([angle.cos(), 0.8, angle.sin()]),
        unit([-0.7, 0.3, 0.6]),
        unit([0.35, 0.55, -0.8]),
    ];
    let mut enabled = [true, true, false];
    let mut colors = [[1.; 3]; 3];
    for (_, light) in all(doc) {
        let index = match light.studio_role.as_deref() {
            Some("key") => 0,
            Some("fill") => 1,
            Some("rim") => 2,
            _ => continue,
        };
        directions[index] = crate::light_editor::rotate(camera, mul(light.basis().2, -1.));
        enabled[index] = light.enabled;
        colors[index] = light.color;
    }
    (directions, enabled, colors)
}
pub fn remove_light(doc: &mut Document, index: usize) {
    if AreaLight::read(doc, index).is_none() {
        return;
    }
    doc.remove_material_geometry(index);
}

/// Swift project files stored authored finite lights in Studio.json.
pub(crate) fn restore_legacy_lights(doc: &mut Document, settings: &serde_json::Value) {
    let Some(lights) = settings["sceneLights"].as_array() else {
        return;
    };
    if doc
        .materials
        .iter()
        .any(|m| m["beaverAnalyticLight"] == true && m["beaverEditorLight"].is_null())
    {
        return;
    }
    for light in lights {
        let vector = |key: &str| {
            serde_json::from_value::<V3>(light[key].clone())
                .ok()
                .filter(|v| v.iter().all(|value| value.is_finite()))
        };
        let (Some(position), Some(right), Some(up), Some(normal), Some(radiance)) = (
            vector("position"),
            vector("right"),
            vector("up"),
            vector("normal"),
            vector("radiance"),
        ) else {
            continue;
        };
        let mut faces = Vec::new();
        let material_index = doc.materials.len();
        let sphere = light["sphere"] == true;
        if sphere {
            let radius = dot(right, right).sqrt();
            if radius <= 0. {
                continue;
            }
            let point = |ring: usize, slice: usize| {
                let theta = std::f32::consts::PI * ring as f32 / 12.;
                let phi = std::f32::consts::TAU * slice as f32 / 24.;
                add(
                    position,
                    mul(
                        [
                            theta.sin() * phi.cos(),
                            theta.cos(),
                            theta.sin() * phi.sin(),
                        ],
                        radius,
                    ),
                )
            };
            for ring in 0..12 {
                for slice in 0..24 {
                    let [a, b, c, d] = [
                        point(ring, slice),
                        point(ring, slice + 1),
                        point(ring + 1, slice),
                        point(ring + 1, slice + 1),
                    ];
                    faces.extend([[a, b, c], [b, d, c]]);
                }
            }
        } else {
            let vertex = |x, y| add(position, add(mul(right, x), mul(up, y)));
            let [a, b, c, d] = [
                vertex(-0.5, -0.5),
                vertex(0.5, -0.5),
                vertex(0.5, 0.5),
                vertex(-0.5, 0.5),
            ];
            faces.extend([[a, b, c], [a, c, d]]);
        }
        let start = doc.triangles.len();
        for mut positions in faces {
            let mut face = unit(cross(
                sub(positions[1], positions[0]),
                sub(positions[2], positions[0]),
            ));
            if dot(face, face) < 0.5 {
                continue;
            }
            let expected = if sphere {
                sub(positions[0], position)
            } else {
                normal
            };
            if dot(face, expected) < 0. {
                positions.swap(1, 2);
                face = mul(face, -1.);
            }
            doc.triangles.push(Triangle {
                positions,
                normals: [face; 3],
                uv: [[0.; 2]; 3],
                uv1: None,
                colors: None,
                material: material_index,
            });
        }
        if doc.triangles.len() > start {
            let name = light["name"].as_str().unwrap_or("Imported light");
            let mut value = material(name, [0.; 3], 0., 1.);
            value["beaverAnalyticLight"] = json!(true);
            set_input(&mut value, "base_weight", [0.; 3]);
            set_input(&mut value, "specular_weight", [0.; 3]);
            set_input(&mut value, "emission_color", radiance);
            set_input(&mut value, "emission_luminance", [1.; 3]);
            doc.materials.push(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    #[test]
    fn studio_lights_keep_initial_directions_then_move_and_persist() {
        let mut doc = Document::sphere();
        let count = doc.triangles.len();
        let bounds = doc.bounds();
        let camera = crate::viewport::Camera::default();
        let initial = studio_options(&doc, &camera, 0.8).0;
        assert_eq!(ensure_studio(&mut doc, &camera, 0.8), 3);
        assert_eq!(ensure_studio(&mut doc, &camera, 0.8), 0);
        let created = studio_options(&doc, &camera, 0.8).0;
        for i in 0..3 {
            assert!(dot(initial[i], created[i]) > 0.99999);
        }
        assert_eq!(doc.triangles.len(), count);
        assert_eq!(doc.bounds(), bounds);
        let (index, mut fill) = all(&doc)
            .into_iter()
            .find(|(_, l)| l.studio_role.as_deref() == Some("fill"))
            .unwrap();
        fill.position = add(fill.target, [0., 0., 3.]);
        fill.color = [0.2, 0.4, 0.9];
        fill.enabled = false;
        fill.install(&mut doc, index);
        let (_, enabled, colors) = studio_options(&doc, &camera, 0.8);
        assert!(!enabled[1]);
        assert_eq!(colors, [[1.; 3], fill.color, [1.; 3]]);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Studio.beaver");
        doc.save(&path, &settings()).unwrap();
        let (loaded, _) = Document::load(&path).unwrap();
        assert_eq!(
            studio_options(&loaded, &camera, 0.8),
            studio_options(&doc, &camera, 0.8)
        );
    }

    #[test]
    fn light_moves_without_changing_model_bounds_and_is_sampled() {
        let mut doc = Document::sphere();
        let bounds = doc.bounds();
        let count = doc.triangles.len();
        let index = add_light(&mut doc);
        assert_eq!(doc.bounds(), bounds);
        assert_eq!(doc.triangles.len(), count + 2);
        let mut light = AreaLight::read(&doc, index).unwrap();
        light.position[0] += 20.;
        light.install(&mut doc, index);
        assert_eq!(doc.bounds(), bounds);
        let assets = crate::assets::SceneAssets::new(&doc);
        let distribution = crate::emitters::Distribution::new(
            &doc.triangles,
            &doc.materials,
            &assets,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(distribution.entries.len(), 2);
        let normal = light.basis().2;
        assert!(dot(normal, unit(sub(light.target, light.position))) > 0.999);
        light.enabled = false;
        light.install(&mut doc, index);
        assert_eq!(doc.triangles.len(), count);
        remove_light(&mut doc, index);
        assert_eq!(doc.bounds(), bounds);
    }
    #[test]
    fn lights_survive_project_save_and_reopen() {
        let mut doc = Document::sphere();
        let index = add_light(&mut doc);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Lights.beaver");
        doc.save(&path, &settings()).unwrap();
        let (loaded, _) = Document::load(&path).unwrap();
        assert_eq!(
            AreaLight::read(&loaded, index).unwrap().position,
            AreaLight::read(&doc, index).unwrap().position
        );
        assert_eq!(loaded.triangles.len(), doc.triangles.len());
    }
}
