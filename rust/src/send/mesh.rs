//! Models as polygon meshes for sending to other applications.
//!
//! Imported quads arrive as consecutive triangle pairs. Vertices are welded
//! by position and each such pair becomes a quad again, so ZBrush and Painter
//! receive the topology they exported. Retopologized models use their rebuilt
//! polygons directly.
use crate::{
    document::*,
    models::{self, Model},
    plates,
    rebuilt::{self, Corner, Mesh, Polygon},
};
use serde_json::Value;
use std::collections::HashMap;

/// One model's surface in scene space.
pub(crate) struct ModelMesh {
    pub(crate) model: Model,
    /// Document material slots of the model, in document order. Polygon and
    /// triangle materials are positions in this list.
    pub(crate) slots: Vec<usize>,
    pub(crate) mesh: Mesh,
    /// The model's triangles in document order, for GoZ files that can be
    /// updated in place. Empty for retopologized models.
    pub(crate) triangles: Vec<Triangle>,
}

impl ModelMesh {
    /// Whether any polygon has texture coordinates.
    pub(crate) fn has_uvs(&self) -> bool {
        self.mesh.polygons.iter().any(|polygon| {
            polygon.corners[..polygon.sides as usize]
                .iter()
                .any(|corner| corner.uv != [0.; 2])
        })
    }
}

/// Slots that hold surfaces, not lights or camera-aligned image layers.
pub(crate) fn exportable(material: &Value) -> bool {
    material["beaverAnalyticLight"] != true && !plates::is_plate(material)
}

/// Models that have exportable geometry, in model order.
pub(crate) fn candidates(doc: &Document) -> Vec<Model> {
    let mut used = vec![false; doc.materials.len()];
    for triangle in &doc.triangles {
        used[triangle.material] = true;
    }
    for record in &doc.rebuilt {
        for slot in rebuilt::model_slots(doc, record.model) {
            used[slot] = true;
        }
    }
    models::all(doc)
        .into_iter()
        .filter(|model| {
            rebuilt::model_slots(doc, model.id)
                .into_iter()
                .any(|slot| used[slot] && exportable(&doc.materials[slot]))
        })
        .collect()
}

/// Polygon meshes for the models in `ids` that have exportable geometry.
pub(crate) fn model_meshes(doc: &Document, ids: &[u64]) -> Vec<ModelMesh> {
    let mut out = Vec::new();
    for model in models::all(doc) {
        if !ids.contains(&model.id) {
            continue;
        }
        let slots = rebuilt::model_slots(doc, model.id);
        let keep: Vec<bool> = slots
            .iter()
            .map(|&slot| exportable(&doc.materials[slot]))
            .collect();
        let (mesh, triangles) = if let Some(record) = rebuilt::find(doc, model.id) {
            let mut mesh = record.mesh.as_ref().clone();
            mesh.positions = record.positions(&model);
            mesh.polygons
                .retain(|polygon| keep.get(polygon.material).copied().unwrap_or(false));
            (mesh, Vec::new())
        } else {
            let local: HashMap<usize, usize> = slots
                .iter()
                .enumerate()
                .filter(|(index, _)| keep[*index])
                .map(|(index, &slot)| (slot, index))
                .collect();
            let triangles: Vec<Triangle> = doc
                .triangles
                .iter()
                .filter_map(|triangle| {
                    let material = *local.get(&triangle.material)?;
                    Some(Triangle {
                        material,
                        ..triangle.clone()
                    })
                })
                .collect();
            (polygons(&triangles), triangles)
        };
        if !mesh.polygons.is_empty() {
            out.push(ModelMesh {
                model,
                slots,
                mesh,
                triangles,
            });
        }
    }
    out
}

fn corner(triangle: &Triangle, index: usize) -> Corner {
    Corner {
        normal: triangle.normals[index],
        uv: triangle.uv[index],
        uv1: triangle.uv1.map(|uv| uv[index]),
        color: triangle.colors.map(|colors| colors[index]),
    }
}

/// Same texture coordinates and colour, and a near-identical normal: the two
/// triangles agree along their shared edge, as halves of one face do.
fn same_corner(a: &Corner, b: &Corner) -> bool {
    a.uv == b.uv && a.uv1 == b.uv1 && a.color == b.color && dot(a.normal, b.normal) > 0.9999
}

/// Welded polygons for triangles in document order. Each consecutive pair
/// that forms a flat-enough convex quad without a seam along its diagonal is
/// merged back into the quad it was split from.
pub(crate) fn polygons(triangles: &[Triangle]) -> Mesh {
    let mut positions = Vec::new();
    let mut index: HashMap<[u32; 3], u32> = HashMap::new();
    let mut vertex = |p: V3| {
        // +0.0 folds negative zero into positive zero so they weld.
        let key = p.map(|v| (v + 0.).to_bits());
        *index.entry(key).or_insert_with(|| {
            positions.push(p);
            positions.len() as u32 - 1
        })
    };
    let welded: Vec<[u32; 3]> = triangles
        .iter()
        .map(|t| t.positions.map(&mut vertex))
        .collect();
    let mut polygons = Vec::with_capacity(triangles.len());
    let mut i = 0;
    while i < triangles.len() {
        if i + 1 < triangles.len()
            && let Some(quad) = merge(
                &triangles[i],
                welded[i],
                &triangles[i + 1],
                welded[i + 1],
                &positions,
            )
        {
            polygons.push(quad);
            i += 2;
            continue;
        }
        let t = &triangles[i];
        polygons.push(Polygon {
            vertices: [welded[i][0], welded[i][1], welded[i][2], 0],
            sides: 3,
            corners: [corner(t, 0), corner(t, 1), corner(t, 2), Corner::default()],
            material: t.material,
        });
        i += 1;
    }
    Mesh {
        positions,
        polygons,
    }
}

fn merge(
    a: &Triangle,
    va: [u32; 3],
    b: &Triangle,
    vb: [u32; 3],
    positions: &[V3],
) -> Option<Polygon> {
    if a.material != b.material || va[0] == va[1] || va[1] == va[2] || va[0] == va[2] {
        return None;
    }
    // Edge va[i] -> va[i + 1] of `a` runs the other way in `b`.
    let (i, j) = (0..3).find_map(|i| {
        let (from, to) = (va[i], va[(i + 1) % 3]);
        (0..3)
            .find(|&j| vb[j] == to && vb[(j + 1) % 3] == from)
            .map(|j| (i, j))
    })?;
    let k = (j + 2) % 3;
    if va.contains(&vb[k]) {
        return None;
    }
    if !same_corner(&corner(a, i), &corner(b, (j + 1) % 3))
        || !same_corner(&corner(a, (i + 1) % 3), &corner(b, j))
    {
        return None;
    }
    let order = [(i + 1) % 3, (i + 2) % 3, i];
    let vertices = [va[order[0]], va[order[1]], va[order[2]], vb[k]];
    let p = vertices.map(|v| positions[v as usize]);
    let first = cross(sub(p[1], p[0]), sub(p[2], p[0]));
    let second = cross(sub(p[2], p[0]), sub(p[3], p[0]));
    if dot(first, first) <= 0. || dot(second, second) <= 0. || dot(unit(first), unit(second)) <= 0.
    {
        return None;
    }
    let normal = add(first, second);
    let convex = (0..4).all(|c| {
        let e1 = sub(p[(c + 1) % 4], p[c]);
        let e2 = sub(p[(c + 2) % 4], p[(c + 1) % 4]);
        dot(cross(e1, e2), normal) > 0.
    });
    if !convex {
        return None;
    }
    Some(Polygon {
        vertices,
        sides: 4,
        corners: [
            corner(a, order[0]),
            corner(a, order[1]),
            corner(a, order[2]),
            corner(b, k),
        ],
        material: a.material,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imported_quads_come_back_as_welded_quads() {
        let doc = Document::obj(
            "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nv 2 0 0\nv 2 1 0\n\
             vt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nvt 2 0\nvt 2 1\n\
             f 1/1 2/2 3/3 4/4\nf 2/2 5/5 6/6 3/3\n",
            "Strip".into(),
        )
        .unwrap();
        let mesh = polygons(&doc.triangles);
        assert_eq!(mesh.positions.len(), 6);
        assert_eq!(mesh.polygons.len(), 2);
        assert!(mesh.polygons.iter().all(|polygon| polygon.sides == 4));
        let first = &mesh.polygons[0];
        assert_eq!(
            first.corners.map(|c| c.uv),
            [[0., 0.], [1., 0.], [1., 1.], [0., 1.]]
        );
        assert_eq!(first.vertices, [0, 1, 2, 3]);
    }

    #[test]
    fn seams_folds_and_concave_pairs_stay_triangles() {
        // Different UVs along the shared diagonal: two faces, not one.
        let seam = Document::obj(
            "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nvt 0.5 0.5\n\
             f 1/1 2/2 3/3\nf 1/5 3/3 4/4\n",
            "Seam".into(),
        )
        .unwrap();
        assert!(
            polygons(&seam.triangles)
                .polygons
                .iter()
                .all(|p| p.sides == 3)
        );
        // The fourth point lies inside the first triangle's span: concave.
        let concave = Document::obj(
            "v 0 0 0\nv 2 0 0\nv 2 2 0\nv 1.5 0.5 0\nf 1 2 3\nf 1 3 4\n",
            "Dart".into(),
        )
        .unwrap();
        assert!(
            polygons(&concave.triangles)
                .polygons
                .iter()
                .all(|p| p.sides == 3)
        );
        // Folded past a right angle along the diagonal.
        let folded = Document::obj(
            "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 2 1 5\nf 1 2 3\nf 1 3 4\n",
            "Fold".into(),
        )
        .unwrap();
        assert!(
            polygons(&folded.triangles)
                .polygons
                .iter()
                .all(|p| p.sides == 3)
        );
        // A nearly flat pair merges; the next triangle stays on its own.
        let flat = Document::obj(
            "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 -0.0001\nf 1 2 3\nf 1 3 4\nf 3 1 2\n",
            "Flat".into(),
        )
        .unwrap();
        let mesh = polygons(&flat.triangles);
        assert_eq!(mesh.positions.len(), 4);
        assert_eq!(
            mesh.polygons.iter().map(|p| p.sides).collect::<Vec<_>>(),
            [4, 3]
        );
    }

    #[test]
    fn meshes_skip_lights_and_use_each_models_own_slots() {
        let mut doc = Document::sphere();
        models::ensure(&mut doc);
        crate::editor_lights::add_light(&mut doc);
        doc.append_model(
            Document::obj(
                "v 5 0 0\nv 6 0 0\nv 6 1 0\nv 5 1 0\nf 1 2 3 4\n",
                "Card".into(),
            )
            .unwrap(),
        )
        .unwrap();
        let models = candidates(&doc);
        assert_eq!(models.len(), 2);
        let meshes = model_meshes(&doc, &[models[1].id]);
        assert_eq!(meshes.len(), 1);
        let card = &meshes[0];
        assert_eq!(card.model.name, "Card");
        assert_eq!(card.mesh.polygons.len(), 1);
        assert_eq!(card.mesh.polygons[0].material, 0);
        assert!(exportable(&doc.materials[card.slots[0]]));
        assert_eq!(card.triangles.len(), 2);
        assert!(!card.has_uvs());
    }
}
