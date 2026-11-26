//! Model membership lives on material slots, which are independent per append.
//! This keeps membership stable when light slots are inserted or deleted.
use crate::document::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Model {
    pub id: u64,
    pub name: String,
    pub pivot: V3,
    pub translation: V3,
    pub bounds: [V3; 2],
    #[serde(default)]
    pub rotation: V3,
    #[serde(default = "unit_scale")]
    pub scale: V3,
}
fn unit_scale() -> V3 {
    [1.; 3]
}
/// Euler XYZ in degrees: local X, followed by Y, then Z.
pub fn rotate_vector(v: V3, degrees: V3) -> V3 {
    let (sx, cx) = degrees[0].to_radians().sin_cos();
    let (sy, cy) = degrees[1].to_radians().sin_cos();
    let (sz, cz) = degrees[2].to_radians().sin_cos();
    let v = [v[0], cx * v[1] - sx * v[2], sx * v[1] + cx * v[2]];
    let v = [cy * v[0] + sy * v[2], v[1], -sy * v[0] + cy * v[2]];
    [cz * v[0] - sz * v[1], sz * v[0] + cz * v[1], v[2]]
}
fn unrotate_vector(v: V3, degrees: V3) -> V3 {
    let (sx, cx) = degrees[0].to_radians().sin_cos();
    let (sy, cy) = degrees[1].to_radians().sin_cos();
    let (sz, cz) = degrees[2].to_radians().sin_cos();
    let v = [cz * v[0] + sz * v[1], -sz * v[0] + cz * v[1], v[2]];
    let v = [cy * v[0] - sy * v[2], v[1], sy * v[0] + cy * v[2]];
    [v[0], cx * v[1] + sx * v[2], -sx * v[1] + cx * v[2]]
}
pub fn rotation_axis(degrees: V3, axis: usize) -> V3 {
    match axis {
        0 => rotate_vector([1., 0., 0.], [0., degrees[1], degrees[2]]),
        1 => rotate_vector([0., 1., 0.], [0., 0., degrees[2]]),
        _ => [0., 0., 1.],
    }
}
impl Model {
    pub fn position(&self) -> V3 {
        add(self.pivot, self.translation)
    }
    pub fn transform_point(&self, rest: V3) -> V3 {
        let offset = sub(rest, self.pivot);
        add(
            self.position(),
            rotate_vector(
                std::array::from_fn(|i| offset[i] * self.scale[i]),
                self.rotation,
            ),
        )
    }
    pub(crate) fn rest_point(&self, world: V3) -> V3 {
        let offset = unrotate_vector(sub(world, self.position()), self.rotation);
        add(
            self.pivot,
            std::array::from_fn(|i| offset[i] / self.scale[i]),
        )
    }
    pub(crate) fn transform_normal_between(&self, other: &Self, normal: V3) -> V3 {
        let local = unrotate_vector(normal, self.rotation);
        let scaled = std::array::from_fn(|i| local[i] * self.scale[i] / other.scale[i]);
        unit(rotate_vector(scaled, other.rotation))
    }

    pub fn corners(&self) -> [V3; 8] {
        std::array::from_fn(|index| {
            self.transform_point(std::array::from_fn(|axis| {
                self.bounds[(index >> axis) & 1][axis]
            }))
        })
    }
}
pub fn read(material: &serde_json::Value) -> Option<Model> {
    serde_json::from_value(material["beaverModel"].clone()).ok()
}
pub fn all(doc: &Document) -> Vec<Model> {
    let mut groups = BTreeMap::new();
    for material in &doc.materials {
        if let Some(model) = read(material) {
            groups.entry(model.id).or_insert(model);
        }
    }
    groups.into_values().collect()
}
pub fn assign(doc: &mut Document, id: u64, name: String) {
    let mut low = [f32::INFINITY; 3];
    let mut high = [f32::NEG_INFINITY; 3];
    let mut used = vec![false; doc.materials.len()];
    for triangle in &doc.triangles {
        if doc.materials[triangle.material]["beaverAnalyticLight"].as_bool() == Some(true) {
            continue;
        }
        used[triangle.material] = true;
        for point in triangle.positions {
            for c in 0..3 {
                low[c] = low[c].min(point[c]);
                high[c] = high[c].max(point[c]);
            }
        }
    }
    // Hidden animated meshes still need membership, so later visibility keys
    // inherit the imported model's placement and deletion behavior.
    for animation in &doc.animations {
        for (_, slot) in &animation.slots {
            used[*slot] = true;
        }
    }
    if !low.iter().all(|v| v.is_finite()) {
        if doc.animations.is_empty() {
            return;
        }
        let (center, extent) = doc.bounds();
        low = sub(center, [extent * 0.5; 3]);
        high = add(center, [extent * 0.5; 3]);
    }
    let model = Model {
        id,
        name,
        pivot: mul(add(low, high), 0.5),
        translation: [0.; 3],
        bounds: [low, high],
        rotation: [0.; 3],
        scale: [1.; 3],
    };
    for (material, used) in doc.materials.iter_mut().zip(used) {
        if used {
            material["beaverModel"] = json!(model);
        }
    }
}
pub fn ensure(doc: &mut Document) -> bool {
    if all(doc).is_empty() {
        assign(doc, 0, doc.name.clone());
        true
    } else {
        false
    }
}
#[cfg(test)]
pub fn set_position(doc: &mut Document, id: u64, position: V3) -> Result<bool, String> {
    let model = all(doc)
        .into_iter()
        .find(|m| m.id == id)
        .ok_or("Model no longer exists")?;
    set_transform(doc, id, position, model.rotation, model.scale)
}
pub fn set_transform(
    doc: &mut Document,
    id: u64,
    position: V3,
    rotation: V3,
    scale: V3,
) -> Result<bool, String> {
    let old = all(doc)
        .into_iter()
        .find(|m| m.id == id)
        .ok_or("Model no longer exists")?;
    if !position
        .iter()
        .chain(rotation.iter())
        .chain(scale.iter())
        .all(|v| v.is_finite())
        || scale.iter().any(|v| *v < 0.0001 || *v > 10000.)
    {
        return Err("Use finite transforms and positive scales from 0.0001 to 10000".into());
    }
    if old.position() == position && old.rotation == rotation && old.scale == scale {
        return Ok(false);
    }
    let mut model = old.clone();
    model.translation = sub(position, model.pivot);
    model.rotation = rotation;
    model.scale = scale;
    let members: Vec<_> = doc
        .materials
        .iter()
        .map(|m| read(m).is_some_and(|m| m.id == id))
        .collect();
    let translation_only = old.rotation == rotation && old.scale == scale;
    let delta = sub(position, old.position());
    let point = |p| {
        if translation_only {
            add(p, delta)
        } else {
            model.transform_point(old.rest_point(p))
        }
    };
    let normal = |n| {
        if translation_only {
            return n;
        }
        let n = unrotate_vector(n, old.rotation);
        let rest: V3 = std::array::from_fn(|i| n[i] * old.scale[i]);
        unit(rotate_vector(
            std::array::from_fn(|i| rest[i] / scale[i]),
            rotation,
        ))
    };
    if doc
        .triangles
        .iter()
        .filter(|t| members[t.material])
        .any(|t| {
            t.positions
                .iter()
                .any(|p| point(*p).iter().any(|v| !v.is_finite()))
                || t.normals
                    .iter()
                    .any(|n| normal(*n).iter().any(|v| !v.is_finite()))
        })
    {
        return Err("Transform exceeds scene coordinate range".into());
    }
    doc.framing_bounds = Some(doc.bounds());
    for triangle in &mut doc.triangles {
        if members[triangle.material] {
            triangle.positions = triangle.positions.map(point);
            triangle.normals = triangle.normals.map(normal);
        }
    }
    for (material, member) in doc.materials.iter_mut().zip(members) {
        if member {
            material["beaverModel"] = json!(model);
        }
    }
    Ok(true)
}
pub fn rename(doc: &mut Document, id: u64, name: &str) {
    for material in &mut doc.materials {
        if let Some(mut model) = read(material)
            && model.id == id
        {
            model.name = name.to_owned();
            material["beaverModel"] = json!(model);
        }
    }
}
pub fn has_moves(doc: &Document) -> bool {
    doc.materials
        .iter()
        .filter(|material| !crate::plates::is_plate(material))
        .filter_map(read)
        .any(|m| m.translation != [0.; 3] || m.rotation != [0.; 3] || m.scale != [1.; 3])
}

/// Nearest visible triangle; alpha cutouts do not select through opaque geometry.
pub fn pick(
    doc: &Document,
    assets: &crate::assets::SceneAssets,
    origin: V3,
    direction: V3,
) -> Option<u64> {
    let membership: Vec<_> = doc
        .materials
        .iter()
        .map(|m| read(m).map(|m| m.id))
        .collect();
    let mut nearest = f32::INFINITY;
    let mut selected = None;
    for triangle in &doc.triangles {
        let Some(id) = membership[triangle.material] else {
            continue;
        };
        let edge1 = sub(triangle.positions[1], triangle.positions[0]);
        let edge2 = sub(triangle.positions[2], triangle.positions[0]);
        let p = cross(direction, edge2);
        let determinant = dot(edge1, p);
        if determinant.abs() < 1e-12 {
            continue;
        }
        let t = sub(origin, triangle.positions[0]);
        let u = dot(t, p) / determinant;
        if !(0.0..=1.0).contains(&u) {
            continue;
        }
        let q = cross(t, edge1);
        let v = dot(direction, q) / determinant;
        if v < 0. || u + v > 1. {
            continue;
        }
        let distance = dot(edge2, q) / determinant;
        if distance <= 0. || distance >= nearest {
            continue;
        }
        let bary = [1. - u - v, u, v];
        let uv = std::array::from_fn(|c| (0..3).map(|i| triangle.uv[i][c] * bary[i]).sum());
        let uv1 = std::array::from_fn(|c| {
            (0..3)
                .map(|i| triangle.uv1.unwrap_or(triangle.uv)[i][c] * bary[i])
                .sum()
        });
        let opacity = input(
            &doc.materials[triangle.material],
            "geometry_opacity",
            [1.; 3],
        )[0] * assets
            .materials
            .get(triangle.material)
            .and_then(|m| m.get("geometry_opacity"))
            .map_or(1., |m| m.sample(uv, uv1)[0]);
        if opacity < 0.5 {
            continue;
        }
        nearest = distance;
        selected = Some(id);
    }
    selected
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moves_only_selected_append_and_preserves_uvs_lights_and_framing() {
        let mut doc = Document::sphere();
        ensure(&mut doc);
        let light = crate::editor_lights::add_light(&mut doc);
        let before = serde_json::to_value(&doc.triangles).unwrap();
        let bounds = doc.bounds();
        let count = doc.triangles.len();
        let incoming = Document::obj("v 2 0 0\nv 3 0 0\nv 2 1 0\nf 1 2 3", "Piece".into()).unwrap();
        doc.append_model(incoming).unwrap();
        let models = all(&doc);
        assert_eq!(models.len(), 2);
        let original = doc.triangles[count].clone();
        let position = models[1].position();
        set_position(&mut doc, models[1].id, add(position, [1., 2., 3.])).unwrap();
        assert_eq!(
            serde_json::to_value(&doc.triangles[..count]).unwrap(),
            before
        );
        assert_eq!(
            doc.triangles[count].positions,
            original.positions.map(|p| add(p, [1., 2., 3.]))
        );
        assert_eq!(doc.triangles[count].uv, original.uv);
        assert_eq!(doc.triangles[count].normals, original.normals);
        assert_eq!(doc.bounds(), bounds);
        crate::editor_lights::remove_light(&mut doc, light);
        assert!(set_position(&mut doc, models[1].id, position).unwrap());
        assert_eq!(doc.triangles.last().unwrap().positions, original.positions);
    }
    #[test]
    fn membership_and_position_survive_save_and_reopen() {
        let mut doc = Document::sphere();
        ensure(&mut doc);
        let id = all(&doc)[0].id;
        set_position(&mut doc, id, [4., 2., 0.]).unwrap();
        set_transform(&mut doc, id, [4., 2., 0.], [20., 45., 10.], [2., 0.5, 1.5]).unwrap();
        rename(&mut doc, id, "Moved model");
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Moved.beaver");
        doc.save(&path, &settings()).unwrap();
        let (loaded, _) = Document::load(&path).unwrap();
        assert_eq!(all(&loaded)[0].position(), [4., 2., 0.]);
        assert_eq!(all(&loaded)[0].rotation, [20., 45., 10.]);
        assert_eq!(all(&loaded)[0].scale, [2., 0.5, 1.5]);
        assert_eq!(all(&loaded)[0].name, "Moved model");
        assert_eq!(
            serde_json::to_value(&loaded.triangles).unwrap(),
            serde_json::to_value(&doc.triangles).unwrap()
        );
    }
    #[test]
    fn nonuniform_scale_rotates_normals_and_can_reset_without_losing_uvs() {
        let mut doc =
            Document::obj("v 0 0 0\nv 1 0 0\nv 0 1 1\nf 1 2 3", "Triangle".into()).unwrap();
        ensure(&mut doc);
        let model = all(&doc)[0].clone();
        let original = doc.triangles[0].clone();
        set_transform(
            &mut doc,
            model.id,
            add(model.position(), [2., 3., 4.]),
            [25., 40., 10.],
            [2., 0.5, 3.],
        )
        .unwrap();
        let triangle = &doc.triangles[0];
        let a = sub(triangle.positions[1], triangle.positions[0]);
        let b = sub(triangle.positions[2], triangle.positions[0]);
        let geometric = unit(cross(a, b));
        assert!(dot(geometric, triangle.normals[0]) > 0.99999);
        assert!(dot(unit(a), triangle.normals[0]).abs() < 1e-5);
        assert_eq!(triangle.uv, original.uv);
        set_transform(&mut doc, model.id, model.position(), [0.; 3], [1.; 3]).unwrap();
        for (p, q) in doc.triangles[0].positions.iter().zip(original.positions) {
            assert!(dot(sub(*p, q), sub(*p, q)) < 1e-10);
        }
        for (n, m) in doc.triangles[0].normals.iter().zip(original.normals) {
            assert!(dot(*n, m) > 0.99999);
        }
    }
    #[test]
    fn invalid_scale_does_not_partially_modify_the_scene() {
        let mut doc = Document::sphere();
        ensure(&mut doc);
        let id = all(&doc)[0].id;
        let before = serde_json::to_value(&doc).unwrap();
        for scale in [[1., 0., 1.], [-1., 1., 1.], [1., f32::NAN, 1.]] {
            assert!(set_transform(&mut doc, id, [1.; 3], [45.; 3], scale).is_err());
            assert_eq!(serde_json::to_value(&doc).unwrap(), before);
        }
    }
    #[test]
    fn surface_picking_follows_geometry_after_movement() {
        let mut doc =
            Document::obj("v -1 -1 0\nv 1 -1 0\nv 0 1 0\nf 1 2 3", "Triangle".into()).unwrap();
        ensure(&mut doc);
        let assets = crate::assets::SceneAssets::new(&doc);
        let id = all(&doc)[0].id;
        assert_eq!(pick(&doc, &assets, [0., 0., 2.], [0., 0., -1.]), Some(id));
        let position = all(&doc)[0].position();
        set_position(&mut doc, id, add(position, [5., 0., 0.])).unwrap();
        assert_eq!(pick(&doc, &assets, [0., 0., 2.], [0., 0., -1.]), None);
        assert_eq!(pick(&doc, &assets, [5., 0., 2.], [0., 0., -1.]), Some(id));
    }
}
