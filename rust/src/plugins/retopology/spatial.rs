//! Closest-point queries against the original surface and its feature lines.
//!
//! Remeshing moves vertices tangentially and then snaps them back onto the
//! source geometry. Queries are double precision; the stored primitives keep
//! the source's single-precision coordinates to bound memory on dense sculpts.

pub(super) type P = [f64; 3];

pub(super) fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub(super) fn add(a: P, b: P) -> P {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub(super) fn scale(a: P, s: f64) -> P {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub(super) fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub(super) fn cross(a: P, b: P) -> P {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub(super) fn length2(a: P) -> f64 {
    dot(a, a)
}
pub(super) fn length(a: P) -> f64 {
    dot(a, a).sqrt()
}
pub(super) fn normalize(a: P) -> P {
    let l = length(a);
    if l > 1e-300 {
        scale(a, 1. / l)
    } else {
        [0.; 3]
    }
}
pub(super) fn wide(p: [f32; 3]) -> P {
    p.map(f64::from)
}

/// Closest point on triangle `abc` to `p`, with barycentric weights for a, b, c.
/// Ericson, Real-Time Collision Detection, section 5.1.5.
pub(super) fn closest_on_triangle(p: P, a: P, b: P, c: P) -> (P, [f64; 3]) {
    let ab = sub(b, a);
    let ac = sub(c, a);
    let ap = sub(p, a);
    let d1 = dot(ab, ap);
    let d2 = dot(ac, ap);
    if d1 <= 0. && d2 <= 0. {
        return (a, [1., 0., 0.]);
    }
    let bp = sub(p, b);
    let d3 = dot(ab, bp);
    let d4 = dot(ac, bp);
    if d3 >= 0. && d4 <= d3 {
        return (b, [0., 1., 0.]);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0. && d1 >= 0. && d3 <= 0. {
        let v = d1 / (d1 - d3);
        return (add(a, scale(ab, v)), [1. - v, v, 0.]);
    }
    let cp = sub(p, c);
    let d5 = dot(ab, cp);
    let d6 = dot(ac, cp);
    if d6 >= 0. && d5 <= d6 {
        return (c, [0., 0., 1.]);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0. && d2 >= 0. && d6 <= 0. {
        let w = d2 / (d2 - d6);
        return (add(a, scale(ac, w)), [1. - w, 0., w]);
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0. && (d4 - d3) >= 0. && (d5 - d6) >= 0. {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return (add(b, scale(sub(c, b), w)), [0., 1. - w, w]);
    }
    let sum = va + vb + vc;
    if sum.abs() <= 1e-300 {
        // Degenerate triangle: fall back to its closest vertex.
        let candidates = [(a, [1., 0., 0.]), (b, [0., 1., 0.]), (c, [0., 0., 1.])];
        return candidates
            .into_iter()
            .min_by(|x, y| length2(sub(p, x.0)).total_cmp(&length2(sub(p, y.0))))
            .unwrap();
    }
    let denom = 1. / sum;
    let v = vb * denom;
    let w = vc * denom;
    (add(a, add(scale(ab, v), scale(ac, w))), [1. - v - w, v, w])
}

/// Closest point on segment `ab`, with the parameter along it.
pub(super) fn closest_on_segment(p: P, a: P, b: P) -> (P, f64) {
    let ab = sub(b, a);
    let len2 = length2(ab);
    if len2 <= 1e-300 {
        return (a, 0.);
    }
    let t = (dot(sub(p, a), ab) / len2).clamp(0., 1.);
    (add(a, scale(ab, t)), t)
}

#[derive(Clone, Copy)]
struct Node {
    low: [f32; 3],
    high: [f32; 3],
    /// Leaf: first primitive. Interior: index of the left child (right is `start + 1`).
    start: u32,
    /// Leaf primitive count; zero marks an interior node.
    count: u32,
}

fn box_distance2(p: P, low: [f32; 3], high: [f32; 3]) -> f64 {
    let mut d = 0.;
    for axis in 0..3 {
        let v = p[axis];
        let lo = f64::from(low[axis]);
        let hi = f64::from(high[axis]);
        let e = if v < lo {
            lo - v
        } else if v > hi {
            v - hi
        } else {
            0.
        };
        d += e * e;
    }
    d
}

/// Primitives are either triangles (3 points) or segments (third point unused).
struct Tree {
    nodes: Vec<Node>,
    points: Vec<[[f32; 3]; 3]>,
    ids: Vec<u32>,
}

const LEAF: usize = 4;

impl Tree {
    fn build(mut items: Vec<([[f32; 3]; 3], u32)>, corners: usize) -> Self {
        let mut nodes = Vec::with_capacity(items.len() / 2 + 1);
        if !items.is_empty() {
            nodes.push(Node {
                low: [0.; 3],
                high: [0.; 3],
                start: 0,
                count: 0,
            });
            let len = items.len();
            Self::split(&mut nodes, 0, &mut items, 0, len, corners);
        }
        Self {
            nodes,
            points: items.iter().map(|item| item.0).collect(),
            ids: items.iter().map(|item| item.1).collect(),
        }
    }

    fn split(
        nodes: &mut Vec<Node>,
        node: usize,
        items: &mut [([[f32; 3]; 3], u32)],
        offset: usize,
        len: usize,
        corners: usize,
    ) {
        let mut low = [f32::INFINITY; 3];
        let mut high = [f32::NEG_INFINITY; 3];
        let mut centroid_low = [f32::INFINITY; 3];
        let mut centroid_high = [f32::NEG_INFINITY; 3];
        for (points, _) in &items[offset..offset + len] {
            for point in &points[..corners] {
                for axis in 0..3 {
                    low[axis] = low[axis].min(point[axis]);
                    high[axis] = high[axis].max(point[axis]);
                }
            }
            for axis in 0..3 {
                let c = points[..corners].iter().map(|p| p[axis]).sum::<f32>() / corners as f32;
                centroid_low[axis] = centroid_low[axis].min(c);
                centroid_high[axis] = centroid_high[axis].max(c);
            }
        }
        nodes[node].low = low;
        nodes[node].high = high;
        if len <= LEAF {
            nodes[node].start = offset as u32;
            nodes[node].count = len as u32;
            return;
        }
        let axis = (0..3)
            .max_by(|&a, &b| {
                (centroid_high[a] - centroid_low[a])
                    .total_cmp(&(centroid_high[b] - centroid_low[b]))
            })
            .unwrap();
        let half = len / 2;
        let key = |item: &([[f32; 3]; 3], u32)| -> f32 {
            item.0[..corners].iter().map(|p| p[axis]).sum::<f32>()
        };
        items[offset..offset + len].select_nth_unstable_by(half, |a, b| key(a).total_cmp(&key(b)));
        let left = nodes.len();
        for _ in 0..2 {
            nodes.push(Node {
                low: [0.; 3],
                high: [0.; 3],
                start: 0,
                count: 0,
            });
        }
        nodes[node].start = left as u32;
        nodes[node].count = 0;
        Self::split(nodes, left, items, offset, half, corners);
        Self::split(nodes, left + 1, items, offset + half, len - half, corners);
    }

    /// Nearest primitive by `distance`, which returns (squared distance, payload).
    fn nearest<T>(
        &self,
        p: P,
        mut distance: impl FnMut(&[[f32; 3]; 3]) -> (f64, T),
    ) -> Option<(u32, f64, T)> {
        if self.nodes.is_empty() {
            return None;
        }
        let mut best: Option<(u32, f64, T)> = None;
        let mut best_d = f64::INFINITY;
        let mut stack = Vec::with_capacity(64);
        stack.push((0_usize, 0.));
        while let Some((index, d)) = stack.pop() {
            if d >= best_d {
                continue;
            }
            let node = self.nodes[index];
            if node.count > 0 {
                let start = node.start as usize;
                for i in start..start + node.count as usize {
                    let (d, payload) = distance(&self.points[i]);
                    if d < best_d {
                        best_d = d;
                        best = Some((self.ids[i], d, payload));
                    }
                }
            } else {
                let left = node.start as usize;
                let dl = box_distance2(p, self.nodes[left].low, self.nodes[left].high);
                let dr = box_distance2(p, self.nodes[left + 1].low, self.nodes[left + 1].high);
                // Visit the nearer child first: push it last.
                if dl < dr {
                    stack.push((left + 1, dr));
                    stack.push((left, dl));
                } else {
                    stack.push((left, dl));
                    stack.push((left + 1, dr));
                }
            }
        }
        best
    }
}

/// Bounding-volume hierarchy over source triangles.
pub(super) struct TriangleTree(Tree);

pub(super) struct SurfaceHit {
    pub(super) triangle: u32,
    pub(super) point: P,
    pub(super) barycentric: [f64; 3],
}

impl TriangleTree {
    pub(super) fn new(triangles: Vec<([[f32; 3]; 3], u32)>) -> Self {
        Self(Tree::build(triangles, 3))
    }

    pub(super) fn closest(&self, p: P) -> Option<SurfaceHit> {
        self.0
            .nearest(p, |t| {
                let (q, bary) = closest_on_triangle(p, wide(t[0]), wide(t[1]), wide(t[2]));
                (length2(sub(p, q)), (q, bary))
            })
            .map(|(triangle, _, (point, barycentric))| SurfaceHit {
                triangle,
                point,
                barycentric,
            })
    }
}

/// Bounding-volume hierarchy over feature segments.
pub(super) struct SegmentTree(Tree);

impl SegmentTree {
    pub(super) fn new(segments: Vec<([f32; 3], [f32; 3])>) -> Self {
        Self(Tree::build(
            segments
                .into_iter()
                .enumerate()
                .map(|(i, (a, b))| ([a, b, a], i as u32))
                .collect(),
            2,
        ))
    }

    pub(super) fn closest(&self, p: P) -> Option<P> {
        self.0
            .nearest(p, |s| {
                let (q, _) = closest_on_segment(p, wide(s[0]), wide(s[1]));
                (length2(sub(p, q)), q)
            })
            .map(|(_, _, q)| q)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brute(p: P, tris: &[([[f32; 3]; 3], u32)]) -> f64 {
        tris.iter()
            .map(|(t, _)| {
                let (q, _) = closest_on_triangle(p, wide(t[0]), wide(t[1]), wide(t[2]));
                length2(sub(p, q))
            })
            .fold(f64::INFINITY, f64::min)
    }

    #[test]
    fn tree_matches_brute_force_closest_point() {
        let mut seed = 7_u32;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32) * 2. - 1.
        };
        let tris: Vec<_> = (0..300)
            .map(|i| {
                let c = [random(), random(), random()];
                let t = [0, 1, 2].map(|_| {
                    [
                        c[0] + random() * 0.1,
                        c[1] + random() * 0.1,
                        c[2] + random() * 0.1,
                    ]
                });
                (t, i)
            })
            .collect();
        let tree = TriangleTree::new(tris.clone());
        for _ in 0..200 {
            let p = [random() as f64, random() as f64, random() as f64];
            let hit = tree.closest(p).unwrap();
            assert!((length2(sub(p, hit.point)) - brute(p, &tris)).abs() < 1e-9);
            let t = tris[hit.triangle as usize].0;
            let rebuilt = (0..3).fold([0.; 3], |acc, i| {
                add(acc, scale(wide(t[i]), hit.barycentric[i]))
            });
            assert!(length(sub(rebuilt, hit.point)) < 1e-6);
        }
    }

    #[test]
    fn segment_tree_snaps_to_nearest_line() {
        let tree = SegmentTree::new(vec![
            ([0., 0., 0.], [1., 0., 0.]),
            ([0., 1., 0.], [1., 1., 0.]),
        ]);
        let q = tree.closest([0.5, 0.2, 0.3]).unwrap();
        assert!(length(sub(q, [0.5, 0., 0.])) < 1e-9);
        let q = tree.closest([2., 0.9, 0.]).unwrap();
        assert!(length(sub(q, [1., 1., 0.])) < 1e-9);
    }
}
