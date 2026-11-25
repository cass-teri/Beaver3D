use crate::document::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug)]
pub struct Ray {
    pub origin: V3,
    pub direction: V3,
}
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub distance: f32,
    pub bary: V3,
    pub triangle: usize,
}
#[derive(Clone, Copy)]
struct Bounds {
    low: V3,
    high: V3,
}
impl Bounds {
    fn empty() -> Self {
        Self {
            low: [f32::INFINITY; 3],
            high: [f32::NEG_INFINITY; 3],
        }
    }
    fn include(&mut self, p: V3) {
        for (i, v) in p.iter().enumerate() {
            self.low[i] = self.low[i].min(*v);
            self.high[i] = self.high[i].max(*v);
        }
    }
    fn intersects(&self, origin: V3, inverse: V3, limit: f32) -> bool {
        let mut near = 0.00001_f32;
        let mut far = limit;
        for i in 0..3 {
            if inverse[i] == 0. {
                if origin[i] < self.low[i] - 1e-6 || origin[i] > self.high[i] + 1e-6 {
                    return false;
                }
                continue;
            }
            let a = (self.low[i] - 1e-6 - origin[i]) * inverse[i];
            let b = (self.high[i] + 1e-6 - origin[i]) * inverse[i];
            near = near.max(a.min(b));
            far = far.min(a.max(b));
            if near > far {
                return false;
            }
        }
        true
    }
}
struct Node {
    bounds: Bounds,
    start: usize,
    count: usize,
    escape: usize,
}
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct FlatNode {
    pub low: V3,
    pub first: u32, // the escape node for a branch, or the first triangle for a leaf
    pub high: V3,
    pub count: u32,
}
pub struct Bvh {
    nodes: Vec<Node>,
    indices: Vec<usize>,
}
impl Bvh {
    pub fn build(triangles: &[Triangle], cancel: &AtomicBool) -> Option<Self> {
        let mut tree = Self {
            nodes: vec![],
            indices: (0..triangles.len()).collect(),
        };
        if !triangles.is_empty() {
            tree.partition(triangles, 0, triangles.len(), cancel)?;
        }
        Some(tree)
    }
    fn partition(
        &mut self,
        triangles: &[Triangle],
        start: usize,
        count: usize,
        cancel: &AtomicBool,
    ) -> Option<()> {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let mut bounds = Bounds::empty();
        let mut centers = Bounds::empty();
        for index in &self.indices[start..start + count] {
            let t = &triangles[*index];
            for p in t.positions {
                bounds.include(p);
            }
            centers.include(mul(
                add(add(t.positions[0], t.positions[1]), t.positions[2]),
                1. / 3.,
            ));
        }
        let index = self.nodes.len();
        self.nodes.push(Node {
            bounds,
            start,
            count,
            escape: index + 1,
        });
        if count > 4 {
            let extent = sub(centers.high, centers.low);
            let axis = (0..3)
                .max_by(|a, b| extent[*a].total_cmp(&extent[*b]))
                .unwrap();
            let middle = count / 2;
            self.indices[start..start + count].select_nth_unstable_by(middle, |a, b| {
                let sum = |index: usize| {
                    triangles[index]
                        .positions
                        .iter()
                        .map(|p| p[axis])
                        .sum::<f32>()
                };
                sum(*a).total_cmp(&sum(*b))
            });
            self.partition(triangles, start, middle, cancel)?;
            self.partition(triangles, start + middle, count - middle, cancel)?;
            self.nodes[index].count = 0;
            self.nodes[index].escape = self.nodes.len();
        }
        Some(())
    }
    pub(crate) fn flattened(&self) -> (Vec<FlatNode>, &[usize]) {
        (
            self.nodes
                .iter()
                .map(|n| FlatNode {
                    low: n.bounds.low,
                    high: n.bounds.high,
                    first: if n.count == 0 { n.escape } else { n.start } as u32,
                    count: n.count as u32,
                })
                .collect(),
            &self.indices,
        )
    }
    pub fn closest(
        &self,
        triangles: &[Triangle],
        ray: Ray,
        limit: f32,
        mut opaque: impl FnMut(&Hit) -> bool,
    ) -> Option<Hit> {
        let mut cursor = 0;
        let mut hit = None;
        let mut closest = limit;
        // Zero marks axes parallel to the slabs.
        let inverse = ray
            .direction
            .map(|v| if v.abs() < 1e-12 { 0. } else { v.recip() });
        while let Some(node) = self.nodes.get(cursor) {
            if !node.bounds.intersects(ray.origin, inverse, closest) {
                cursor = node.escape;
                continue;
            }
            cursor += 1;
            for index in &self.indices[node.start..node.start + node.count] {
                if let Some(candidate) = triangle_hit(&triangles[*index], *index, ray, closest)
                    && opaque(&candidate)
                {
                    closest = candidate.distance;
                    hit = Some(candidate);
                }
            }
        }
        hit
    }
}
fn triangle_hit(t: &Triangle, index: usize, ray: Ray, limit: f32) -> Option<Hit> {
    let e1 = sub(t.positions[1], t.positions[0]);
    let e2 = sub(t.positions[2], t.positions[0]);
    let p = cross(ray.direction, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-10 {
        return None;
    }
    let inv = 1. / det;
    let offset = sub(ray.origin, t.positions[0]);
    let u = dot(offset, p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(offset, e1);
    let v = dot(ray.direction, q) * inv;
    if v < 0. || u + v > 1. {
        return None;
    }
    let distance = dot(e2, q) * inv;
    if distance <= 0.00001 || distance >= limit {
        return None;
    }
    Some(Hit {
        distance,
        bary: [1. - u - v, u, v],
        triangle: index,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    fn triangles() -> Vec<Triangle> {
        let mut result = vec![];
        for z in 0..16 {
            let z = z as f32 * 0.1;
            result.push(Triangle {
                positions: [[-1., -1., z], [1., -1., z], [0., 1., z]],
                normals: [[0., 0., 1.]; 3],
                uv: [[0.; 2]; 3],
                colors: None,
                uv1: None,
                material: 0,
            });
        }
        result
    }
    #[test]
    fn matches_brute_force_and_handles_parallel_boundary_rays() {
        let ts = triangles();
        let tree = Bvh::build(&ts, &AtomicBool::new(false)).unwrap();
        for x in [-1., -0.5, 0., 0.5, 1., 2.] {
            let ray = Ray {
                origin: [x, -1., 3.],
                direction: [0., 0., -1.],
            };
            let a = tree.closest(&ts, ray, f32::INFINITY, |_| true);
            let b = ts
                .iter()
                .enumerate()
                .filter_map(|(i, t)| triangle_hit(t, i, ray, f32::INFINITY))
                .min_by(|a, b| a.distance.total_cmp(&b.distance));
            assert_eq!(a.map(|h| h.distance), b.map(|h| h.distance));
        }
    }
    #[test]
    fn cutouts_do_not_hide_the_next_triangle() {
        let ts = triangles();
        let tree = Bvh::build(&ts, &AtomicBool::new(false)).unwrap();
        let ray = Ray {
            origin: [0., 0., 3.],
            direction: [0., 0., -1.],
        };
        let h = tree
            .closest(&ts, ray, f32::INFINITY, |h| h.triangle == 0)
            .unwrap();
        assert_eq!(h.triangle, 0);
    }
    #[test]
    fn cancellation_stops_build() {
        assert!(Bvh::build(&triangles(), &AtomicBool::new(true)).is_none());
    }
}
