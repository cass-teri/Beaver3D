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
#[derive(Clone, Copy, Debug)]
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
    fn join(&mut self, other: &Self) {
        for i in 0..3 {
            self.low[i] = self.low[i].min(other.low[i]);
            self.high[i] = self.high[i].max(other.high[i]);
        }
    }
    fn half_area(&self) -> f32 {
        let d = sub(self.high, self.low);
        if d[0] < 0. || d[1] < 0. || d[2] < 0. {
            return 0.;
        }
        d[0] * d[1] + d[1] * d[2] + d[2] * d[0]
    }
    /// Distance at which the ray enters the padded box within `limit`, or
    /// infinity when it misses. Zero inverse components mark parallel axes.
    fn entry(&self, origin: V3, inverse: V3, limit: f32) -> f32 {
        let mut near = 0.00001_f32;
        let mut far = limit;
        for i in 0..3 {
            if inverse[i] == 0. {
                if origin[i] < self.low[i] - 1e-6 || origin[i] > self.high[i] + 1e-6 {
                    return f32::INFINITY;
                }
                continue;
            }
            let a = (self.low[i] - 1e-6 - origin[i]) * inverse[i];
            let b = (self.high[i] + 1e-6 - origin[i]) * inverse[i];
            near = near.max(a.min(b));
            far = far.min(a.max(b));
            if near > far {
                return f32::INFINITY;
            }
        }
        near
    }
}
/// Child-pair layout: an interior node (`count == 0`) has its two children at
/// `first` and `first + 1`; a leaf holds `count` triangles from `first` in
/// `indices`. Node 0 is the root.
#[derive(Clone, Copy, Debug)]
struct Node {
    bounds: Bounds,
    first: u32,
    count: u32,
}
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct FlatNode {
    pub low: V3,
    pub first: u32, // the first of two children for a branch, or the first triangle for a leaf
    pub high: V3,
    pub count: u32,
}
pub struct Bvh {
    nodes: Vec<Node>,
    indices: Vec<usize>,
}
/// Every leaf is at most this deep, so ordered traversal never holds more than
/// this many deferred nodes. The WGSL traversal stack has 64 entries.
pub(crate) const MAX_DEPTH: usize = 60;
const MAX_LEAF: usize = 4;
const BINS: usize = 16;
/// Cost of visiting a node relative to one triangle test, for the surface area heuristic.
const TRAVERSAL_COST: f32 = 1.;
/// Subtrees at least this large are built on another thread.
const PARALLEL_MIN: usize = 32 * 1024;

/// Levels a median split needs before every leaf fits `MAX_LEAF` triangles.
fn median_levels(mut count: usize) -> usize {
    let mut levels = 0;
    while count > MAX_LEAF {
        count = count.div_ceil(2);
        levels += 1;
    }
    levels
}

struct Primitives<'a> {
    bounds: &'a [Bounds],
    centers: &'a [V3],
    cancel: &'a AtomicBool,
}
/// A subtree in the final layout, built independently: `nodes[0]` is its root,
/// and child indices are relative to `nodes`.
struct Subtree {
    nodes: Vec<Node>,
}
impl Primitives<'_> {
    /// Builds the subtree for `indices`, which start at `offset` in the whole
    /// index list. Subtrees built on different threads match a sequential build.
    fn subtree(
        &self,
        indices: &mut [u32],
        offset: usize,
        bounds: Bounds,
        depth: usize,
        threads: usize,
    ) -> Option<Subtree> {
        let mut nodes = vec![Node {
            bounds,
            first: 0,
            count: 0,
        }];
        if threads > 1 && indices.len() >= PARALLEL_MIN {
            let Some((middle, left, right)) = self.split(indices, bounds, depth) else {
                nodes[0].first = offset as u32;
                nodes[0].count = indices.len() as u32;
                return Some(Subtree { nodes });
            };
            let (a, b) = indices.split_at_mut(middle);
            let (left, right) = std::thread::scope(|scope| {
                let worker = scope.spawn(|| self.subtree(a, offset, left, depth + 1, threads / 2));
                let right =
                    self.subtree(b, offset + middle, right, depth + 1, threads - threads / 2);
                (
                    worker
                        .join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                    right,
                )
            });
            let (left, right) = (left?, right?);
            // Children first, then the left and right descendants.
            let left_shift = 2;
            let right_shift = 1 + left.nodes.len() as u32;
            let relocate = |node: &Node, shift: u32| {
                let mut node = *node;
                if node.count == 0 {
                    node.first += shift;
                }
                node
            };
            nodes[0].first = 1;
            nodes.reserve(left.nodes.len() + right.nodes.len());
            nodes.push(relocate(&left.nodes[0], left_shift));
            nodes.push(relocate(&right.nodes[0], right_shift));
            nodes.extend(left.nodes[1..].iter().map(|n| relocate(n, left_shift)));
            nodes.extend(right.nodes[1..].iter().map(|n| relocate(n, right_shift)));
            return Some(Subtree { nodes });
        }
        nodes.reserve(indices.len().div_ceil(MAX_LEAF) * 2);
        self.sequential(&mut nodes, 0, indices, offset, depth)?;
        Some(Subtree { nodes })
    }
    fn sequential(
        &self,
        nodes: &mut Vec<Node>,
        node: usize,
        indices: &mut [u32],
        offset: usize,
        depth: usize,
    ) -> Option<()> {
        let Some((middle, left, right)) = self.split(indices, nodes[node].bounds, depth) else {
            nodes[node].first = offset as u32;
            nodes[node].count = indices.len() as u32;
            return Some(());
        };
        let first = nodes.len();
        nodes[node].first = first as u32;
        nodes.push(Node {
            bounds: left,
            first: 0,
            count: 0,
        });
        nodes.push(Node {
            bounds: right,
            first: 0,
            count: 0,
        });
        let (a, b) = indices.split_at_mut(middle);
        self.sequential(nodes, first, a, offset, depth + 1)?;
        self.sequential(nodes, first + 1, b, offset + middle, depth + 1)
    }
    /// Partitions `indices` with a binned surface area heuristic. Returns the
    /// split position and both child bounds, or `None` for a leaf. Nodes near
    /// the depth limit, and nodes whose centroids cannot be separated, split at
    /// the median instead.
    fn split(
        &self,
        indices: &mut [u32],
        bounds: Bounds,
        depth: usize,
    ) -> Option<(usize, Bounds, Bounds)> {
        let count = indices.len();
        if count <= 1 || self.cancel.load(Ordering::Relaxed) {
            return None;
        }
        let mut centers = Bounds::empty();
        for &i in indices.iter() {
            centers.include(self.centers[i as usize]);
        }
        let extent = sub(centers.high, centers.low);
        let mut best = (f32::INFINITY, usize::MAX, 0);
        if depth + median_levels(count) < MAX_DEPTH {
            let mut bins = [[(Bounds::empty(), 0_u32); BINS]; 3];
            let scale = extent.map(|e| if e > 0. { BINS as f32 / e } else { 0. });
            for &i in indices.iter() {
                let c = self.centers[i as usize];
                for axis in 0..3 {
                    let bin =
                        (((c[axis] - centers.low[axis]) * scale[axis]) as usize).min(BINS - 1);
                    let entry = &mut bins[axis][bin];
                    entry.0.join(&self.bounds[i as usize]);
                    entry.1 += 1;
                }
            }
            let parent = bounds.half_area().max(f32::MIN_POSITIVE);
            for axis in (0..3).filter(|&axis| extent[axis] > 0.) {
                let bins = &bins[axis];
                let mut right = [(0_f32, 0_u32); BINS];
                let (mut area, mut total) = (Bounds::empty(), 0);
                for bin in (1..BINS).rev() {
                    area.join(&bins[bin].0);
                    total += bins[bin].1;
                    right[bin] = (area.half_area(), total);
                }
                let (mut area, mut total) = (Bounds::empty(), 0);
                for bin in 0..BINS - 1 {
                    area.join(&bins[bin].0);
                    total += bins[bin].1;
                    let (right_area, right_count) = right[bin + 1];
                    if total == 0 || right_count == 0 {
                        continue;
                    }
                    let cost = TRAVERSAL_COST
                        + (area.half_area() * total as f32 + right_area * right_count as f32)
                            / parent;
                    if cost < best.0 {
                        best = (cost, axis, bin);
                    }
                }
            }
            if count <= MAX_LEAF && best.0 >= count as f32 {
                return None;
            }
        } else if count <= MAX_LEAF {
            return None;
        }
        let middle = if best.1 == usize::MAX {
            let axis = (0..3)
                .max_by(|a, b| extent[*a].total_cmp(&extent[*b]))
                .unwrap();
            let middle = count / 2;
            indices.select_nth_unstable_by(middle, |a, b| {
                self.centers[*a as usize][axis].total_cmp(&self.centers[*b as usize][axis])
            });
            middle
        } else {
            let (_, axis, split) = best;
            let scale = BINS as f32 / extent[axis];
            let side = |i: u32| {
                (((self.centers[i as usize][axis] - centers.low[axis]) * scale) as usize)
                    .min(BINS - 1)
                    <= split
            };
            let (mut low, mut high) = (0, count);
            while low < high {
                if side(indices[low]) {
                    low += 1;
                } else {
                    high -= 1;
                    indices.swap(low, high);
                }
            }
            low
        };
        let enclose = |range: &[u32]| {
            let mut b = Bounds::empty();
            for &i in range {
                b.join(&self.bounds[i as usize]);
            }
            b
        };
        let (left, right) = (enclose(&indices[..middle]), enclose(&indices[middle..]));
        Some((middle, left, right))
    }
}
impl Bvh {
    pub fn build(triangles: &[Triangle], cancel: &AtomicBool) -> Option<Self> {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        Self::build_with_threads(triangles, cancel, threads)
    }
    fn build_with_threads(
        triangles: &[Triangle],
        cancel: &AtomicBool,
        threads: usize,
    ) -> Option<Self> {
        if triangles.is_empty() {
            return Some(Self {
                nodes: vec![],
                indices: vec![],
            });
        }
        let mut root = Bounds::empty();
        let bounds: Vec<Bounds> = triangles
            .iter()
            .map(|t| {
                let mut b = Bounds::empty();
                for p in t.positions {
                    b.include(p);
                }
                root.join(&b);
                b
            })
            .collect();
        let centers: Vec<V3> = bounds
            .iter()
            .map(|b| mul(add(b.low, b.high), 0.5))
            .collect();
        let primitives = Primitives {
            bounds: &bounds,
            centers: &centers,
            cancel,
        };
        let mut indices: Vec<u32> = (0..triangles.len() as u32).collect();
        let tree = primitives.subtree(&mut indices, 0, root, 0, threads)?;
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        Some(Self {
            nodes: tree.nodes,
            indices: indices.into_iter().map(|i| i as usize).collect(),
        })
    }
    pub(crate) fn flattened(&self) -> (Vec<FlatNode>, &[usize]) {
        (
            self.nodes
                .iter()
                .map(|n| FlatNode {
                    low: n.bounds.low,
                    high: n.bounds.high,
                    first: n.first,
                    count: n.count,
                })
                .collect(),
            &self.indices,
        )
    }
    /// The closest hit `opaque` accepts within `limit`. Children are visited
    /// nearest first, and deferred ones are skipped once a closer hit is found.
    /// `opaque` sees every triangle hit closer than the best accepted so far,
    /// in traversal order.
    pub fn closest(
        &self,
        triangles: &[Triangle],
        ray: Ray,
        limit: f32,
        mut opaque: impl FnMut(&Hit) -> bool,
    ) -> Option<Hit> {
        let mut hit = None;
        let mut closest = limit;
        // Zero marks axes parallel to the slabs.
        let inverse = ray
            .direction
            .map(|v| if v.abs() < 1e-12 { 0. } else { v.recip() });
        let mut node = self.nodes.first()?;
        if node
            .bounds
            .entry(ray.origin, inverse, closest)
            .is_infinite()
        {
            return None;
        }
        let mut stack = [(0_u32, 0_f32); MAX_DEPTH + 4];
        let mut deferred = 0;
        loop {
            if node.count > 0 {
                let start = node.first as usize;
                for index in &self.indices[start..start + node.count as usize] {
                    if let Some(candidate) = triangle_hit(&triangles[*index], *index, ray, closest)
                        && opaque(&candidate)
                    {
                        closest = candidate.distance;
                        hit = Some(candidate);
                    }
                }
            } else {
                let first = node.first as usize;
                let (a, b) = (&self.nodes[first], &self.nodes[first + 1]);
                let near_a = a.bounds.entry(ray.origin, inverse, closest);
                let near_b = b.bounds.entry(ray.origin, inverse, closest);
                if near_a.is_finite() || near_b.is_finite() {
                    let (next, other, other_near) = if near_a <= near_b {
                        (a, first + 1, near_b)
                    } else {
                        (b, first, near_a)
                    };
                    if other_near.is_finite() {
                        stack[deferred] = (other as u32, other_near);
                        deferred += 1;
                    }
                    node = next;
                    continue;
                }
            }
            loop {
                if deferred == 0 {
                    return hit;
                }
                deferred -= 1;
                let (index, near) = stack[deferred];
                if near <= closest {
                    node = &self.nodes[index as usize];
                    break;
                }
            }
        }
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
    fn triangle(positions: [V3; 3]) -> Triangle {
        Triangle {
            positions,
            normals: [[0., 0., 1.]; 3],
            uv: [[0.; 2]; 3],
            colors: None,
            uv1: None,
            material: 0,
        }
    }
    fn triangles() -> Vec<Triangle> {
        (0..16)
            .map(|z| {
                let z = z as f32 * 0.1;
                triangle([[-1., -1., z], [1., -1., z], [0., 1., z]])
            })
            .collect()
    }
    fn brute_force(ts: &[Triangle], ray: Ray, limit: f32) -> Option<Hit> {
        ts.iter()
            .enumerate()
            .filter_map(|(i, t)| triangle_hit(t, i, ray, limit))
            .min_by(|a, b| a.distance.total_cmp(&b.distance))
    }
    /// Large floor and wall triangles among clusters of small ones of very
    /// different sizes, the case a median split handles worst.
    fn clutter() -> Vec<Triangle> {
        let mut state = 0x9e37_79b9_u32;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as f32 / u32::MAX as f32
        };
        let mut ts = vec![
            triangle([[-5., 0., -5.], [5., 0., -5.], [5., 0., 5.]]),
            triangle([[-5., 0., -5.], [5., 0., 5.], [-5., 0., 5.]]),
            triangle([[-5., 0., -5.], [5., 0., -5.], [5., 4., -5.]]),
            triangle([[-5., 0., -5.], [5., 4., -5.], [-5., 4., -5.]]),
        ];
        for cluster in 0..40 {
            let center = [random() * 8. - 4., random() * 3., random() * 8. - 4.];
            let size = if cluster % 4 == 0 { 0.5 } else { 0.03 };
            for _ in 0..200 {
                let p = |r: &mut dyn FnMut() -> f32| {
                    [
                        center[0] + (r() - 0.5) * size,
                        center[1] + (r() - 0.5) * size,
                        center[2] + (r() - 0.5) * size,
                    ]
                };
                ts.push(triangle([p(&mut random), p(&mut random), p(&mut random)]));
            }
        }
        ts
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
            let b = brute_force(&ts, ray, f32::INFINITY);
            assert_eq!(a.map(|h| h.distance), b.map(|h| h.distance));
        }
    }
    #[test]
    fn ordered_traversal_matches_brute_force_on_cluttered_scenes() {
        let ts = clutter();
        let tree = Bvh::build(&ts, &AtomicBool::new(false)).unwrap();
        let mut state = 17_u32;
        let mut random = move || {
            state = state.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
            (state >> 8) as f32 / (1 << 24) as f32
        };
        for i in 0..4000 {
            let origin = [
                random() * 9. - 4.5,
                random() * 3.5 + 0.1,
                random() * 9. - 4.5,
            ];
            let mut direction = [random() - 0.5, random() - 0.5, random() - 0.5];
            if i % 7 == 0 {
                // Axis-parallel rays exercise the zero-inverse slab path.
                direction = [0., -1., 0.];
            }
            let ray = Ray {
                origin,
                direction: unit(direction),
            };
            let limit = if i % 3 == 0 { 2. } else { f32::INFINITY };
            let a = tree.closest(&ts, ray, limit, |_| true);
            let b = brute_force(&ts, ray, limit);
            assert_eq!(
                a.map(|h| (h.distance, h.triangle)),
                b.map(|h| (h.distance, h.triangle))
            );
        }
    }
    #[test]
    fn layout_covers_every_triangle_once_within_the_depth_limit() {
        // Coincident triangles cannot be separated by centroid; the builder
        // must still terminate with bounded depth.
        let mut ts = clutter();
        ts.extend((0..5000).map(|_| triangle([[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]])));
        let tree = Bvh::build(&ts, &AtomicBool::new(false)).unwrap();
        let (nodes, indices) = tree.flattened();
        let mut seen = vec![0; ts.len()];
        let mut pending = vec![(0_usize, 0_usize)];
        let mut deepest = 0;
        while let Some((node, depth)) = pending.pop() {
            deepest = deepest.max(depth);
            let n = nodes[node];
            if n.count == 0 {
                for child in [n.first as usize, n.first as usize + 1] {
                    let c = nodes[child];
                    for axis in 0..3 {
                        assert!(c.low[axis] >= n.low[axis] && c.high[axis] <= n.high[axis]);
                    }
                    pending.push((child, depth + 1));
                }
            } else {
                assert!(n.count as usize <= MAX_LEAF);
                for &t in &indices[n.first as usize..(n.first + n.count) as usize] {
                    seen[t] += 1;
                }
            }
        }
        assert!(seen.iter().all(|&s| s == 1));
        assert!(deepest <= MAX_DEPTH, "depth {deepest}");
    }
    #[test]
    fn parallel_build_matches_sequential_layout() {
        let ts: Vec<Triangle> = (0..PARALLEL_MIN * 3)
            .map(|i| {
                let x = (i % 211) as f32 * 0.1;
                let y = (i / 211 % 97) as f32 * 0.1;
                let z = (i * 7 % 13) as f32;
                triangle([[x, y, z], [x + 0.05, y, z], [x, y + 0.05, z + 0.01]])
            })
            .collect();
        let cancel = AtomicBool::new(false);
        let one = Bvh::build_with_threads(&ts, &cancel, 1).unwrap();
        let many = Bvh::build_with_threads(&ts, &cancel, 8).unwrap();
        assert_eq!(one.indices, many.indices);
        let flat = |t: &Bvh| -> Vec<[u32; 8]> {
            t.flattened()
                .0
                .iter()
                .map(|n| bytemuck::cast::<FlatNode, [u32; 8]>(*n))
                .collect()
        };
        assert_eq!(flat(&one), flat(&many));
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
    fn empty_scenes_and_cancellation() {
        let tree = Bvh::build(&[], &AtomicBool::new(false)).unwrap();
        let ray = Ray {
            origin: [0.; 3],
            direction: [0., 0., 1.],
        };
        assert!(tree.closest(&[], ray, f32::INFINITY, |_| true).is_none());
        assert!(Bvh::build(&triangles(), &AtomicBool::new(true)).is_none());
    }
}
