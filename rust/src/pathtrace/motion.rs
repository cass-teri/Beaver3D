//! Captured model transforms and matching USD mesh samples for shutter interpolation.
use super::*;
use crate::models::{self, Model};
use std::collections::BTreeMap;

type MeshSample = ([V3; 3], [V3; 3]);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebasing_free_flight_camera_preserves_world_eye_and_target() {
        let doc = Document::sphere();
        let geometry = Geometry::capture(&doc);
        let camera = Camera {
            target: [1., -2., 3.],
            pan: [0.2, -0.4],
            ..Default::default()
        };
        let (old_center, old_extent) = doc.bounds();
        let new_bounds = ([2., -3., 1.], 7.);
        let moved = geometry.rebase_camera(camera.clone(), new_bounds);
        for (before, after) in [(camera.eye(), moved.eye()), (camera.target, moved.target)] {
            let before = add(old_center, mul(before, old_extent * 0.5));
            let after = add(new_bounds.0, mul(after, new_bounds.1 * 0.5));
            assert!(
                before
                    .into_iter()
                    .zip(after)
                    .all(|(a, b)| (a - b).abs() < 1e-5)
            );
        }
    }
}

pub(crate) struct Geometry {
    bounds: (V3, f32),
    models: BTreeMap<u64, Model>,
    usd: BTreeMap<String, Vec<MeshSample>>,
}

impl Geometry {
    pub(crate) fn capture(document: &Document) -> Self {
        Self {
            bounds: document.bounds(),
            models: models::all(document)
                .into_iter()
                .map(|model| (model.id, model))
                .collect(),
            usd: info::usd_mesh_ranges(document)
                .map(|(name, range)| {
                    let samples = document.triangles[range]
                        .iter()
                        .map(|triangle| (triangle.positions, triangle.normals))
                        .collect();
                    (name.to_owned(), samples)
                })
                .collect(),
        }
    }

    pub(crate) fn rebase_camera(&self, mut camera: Camera, bounds: (V3, f32)) -> Camera {
        let (center, extent) = self.bounds;
        if bounds == self.bounds {
            return camera;
        }
        let basis = crate::viewport::CameraBasis::new(&camera);
        let eye = camera.eye();
        let world = add(center, mul(eye, extent * 0.5));
        let target_world = add(center, mul(camera.target, extent * 0.5));
        camera.target = mul(sub(target_world, bounds.0), 2. / bounds.1);
        let [x, y, z] = basis.rotate(sub(mul(sub(world, bounds.0), 2. / bounds.1), camera.target));
        camera.pan = [-x, -y];
        camera.distance = z;
        camera
    }

    pub(crate) fn starting_samples(&self, document: &Document) -> Vec<(usize, MeshSample)> {
        let models: Vec<_> = document.materials.iter().map(models::read).collect();
        let mut starting: Vec<_> = document
            .triangles
            .iter()
            .map(|triangle| {
                let current = models[triangle.material].as_ref()?;
                let previous = self.models.get(&current.id)?;
                Some((
                    triangle
                        .positions
                        .map(|point| previous.transform_point(current.rest_point(point))),
                    triangle
                        .normals
                        .map(|normal| current.transform_normal_between(previous, normal)),
                ))
            })
            .collect();
        for (name, range) in info::usd_mesh_ranges(document) {
            if let Some(previous) = self
                .usd
                .get(name)
                .filter(|previous| previous.len() == range.len())
            {
                for (start, previous) in starting[range].iter_mut().zip(previous) {
                    *start = Some(*previous);
                }
            }
        }
        starting
            .into_iter()
            .enumerate()
            .filter_map(|(index, start)| {
                let (positions, normals) = start?;
                let triangle = &document.triangles[index];
                let changed = positions
                    .iter()
                    .flatten()
                    .zip(triangle.positions.iter().flatten())
                    .any(|(a, b)| (a - b).abs() > 1e-6);
                changed.then_some((index, (positions, normals)))
            })
            .collect()
    }
}

pub(crate) fn interpolate_samples(
    target: &mut Document,
    end: &Document,
    start: &[(usize, MeshSample)],
    time: f32,
) {
    let blend = |a, b| add(mul(a, 1. - time), mul(b, time));
    for &(index, (positions, normals)) in start {
        let source = &end.triangles[index];
        let triangle = &mut target.triangles[index];
        triangle.positions = std::array::from_fn(|i| blend(positions[i], source.positions[i]));
        triangle.normals = std::array::from_fn(|i| unit(blend(normals[i], source.normals[i])));
    }
}
