//! Orientation and position fields that make quad edge loops follow the shape.
//!
//! After Jakob, Tarini, Panozzo and Sorkine-Hornung, "Instant Field-Aligned
//! Meshes" (SIGGRAPH Asia 2015). A 4-fold symmetric orientation field (a
//! "cross" at every vertex) is smoothed over the surface, pinned along feature
//! lines and pulled toward principal curvature directions. A position field
//! then places a local square lattice at every vertex, oriented by the cross,
//! so that neighbouring lattices agree. Vertices whose lattice points coincide
//! become one output vertex; neighbours one lattice step apart become an edge.
//!
//! Both fields are solved coarse to fine on a hierarchy of vertex clusters.
//! Each level is coloured so that a colour's vertices share no edge and can be
//! updated in parallel (Gauss–Seidel); results do not depend on thread count.

use super::spatial::{P, add, cross, dot, length2, normalize, scale, sub};

const NONE: u32 = u32::MAX;

/// Vertex adjacency in compressed rows.
pub(super) struct Graph {
    pub(super) start: Vec<u32>,
    pub(super) list: Vec<u32>,
}

impl Graph {
    pub(super) fn of(&self, v: usize) -> &[u32] {
        &self.list[self.start[v] as usize..self.start[v + 1] as usize]
    }
}

/// Constraint on a vertex's cross and lattice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Pin {
    Free,
    /// On a feature line with this tangent: one lattice line runs along it.
    Line(P),
    /// A fixed corner: a lattice point sits exactly on it.
    Point,
}

pub(super) struct Input<'a> {
    pub(super) pos: &'a [P],
    /// Unit vertex normals.
    pub(super) normal: &'a [P],
    pub(super) area: &'a [f64],
    pub(super) graph: &'a Graph,
    pub(super) pins: &'a [Pin],
    /// Preferred tangent direction and its strength relative to the
    /// neighbourhood (0 ignores it, 1 weighs it like all neighbours together).
    pub(super) guide: &'a [(P, f64)],
    /// Lattice spacing per vertex.
    pub(super) spacing: &'a [f64],
}

pub(super) struct Fields {
    /// One arm of the cross per vertex (unit, tangent).
    pub(super) q: Vec<P>,
    /// A lattice point near each vertex.
    pub(super) o: Vec<P>,
}

/// The pair of cross arms at two vertices that agree best.
pub(super) fn compat_orientation(q0: P, n0: P, q1: P, n1: P) -> (P, P) {
    let a = [q0, cross(n0, q0)];
    let b = [q1, cross(n1, q1)];
    let mut best = (-1., 0, 0);
    for (i, x) in a.iter().enumerate() {
        for (j, y) in b.iter().enumerate() {
            let score = dot(*x, *y).abs();
            if score > best.0 {
                best = (score, i, j);
            }
        }
    }
    let sign = if dot(a[best.1], b[best.2]) < 0. {
        -1.
    } else {
        1.
    };
    (a[best.1], scale(b[best.2], sign))
}

/// A point between two tangent planes, used to compare their lattices.
fn middle_point(p0: P, n0: P, p1: P, n1: P) -> P {
    let (n0p0, n0p1) = (dot(n0, p0), dot(n0, p1));
    let (n1p0, n1p1) = (dot(n1, p0), dot(n1, p1));
    let n0n1 = dot(n0, n1);
    let denominator = 1. / (1. - n0n1 * n0n1 + 1e-4);
    let l0 = 2. * (n0p1 - n0p0 - n0n1 * (n1p0 - n1p1)) * denominator;
    let l1 = 2. * (n1p0 - n1p1 - n0n1 * (n0p1 - n0p0)) * denominator;
    sub(
        scale(add(p0, p1), 0.5),
        scale(add(scale(n0, l0), scale(n1, l1)), 0.25),
    )
}

fn floor_index(o: P, q: P, t: P, p: P, s: f64) -> [f64; 2] {
    let d = sub(p, o);
    [(dot(q, d) / s).floor(), (dot(t, d) / s).floor()]
}

fn lattice_point(o: P, q: P, t: P, index: [f64; 2], s: f64) -> P {
    add(o, add(scale(q, index[0] * s), scale(t, index[1] * s)))
}

/// Lattice indices (in each vertex's own frame) of the two lattice points of
/// vertices 0 and 1 that best coincide near the middle of the edge.
fn compat_position_index(
    (p0, n0, q0, o0): (P, P, P, P),
    (p1, n1, q1, o1): (P, P, P, P),
    s: f64,
) -> ([f64; 2], [f64; 2], f64) {
    let (t0, t1) = (cross(n0, q0), cross(n1, q1));
    let middle = middle_point(p0, n0, p1, n1);
    let b0 = floor_index(o0, q0, t0, middle, s);
    let b1 = floor_index(o1, q1, t1, middle, s);
    let mut best = (f64::INFINITY, b0, b1);
    for i in 0..4 {
        let i0 = [b0[0] + (i & 1) as f64, b0[1] + (i >> 1) as f64];
        let x = lattice_point(o0, q0, t0, i0, s);
        for j in 0..4 {
            let i1 = [b1[0] + (j & 1) as f64, b1[1] + (j >> 1) as f64];
            let cost = length2(sub(x, lattice_point(o1, q1, t1, i1, s)));
            if cost < best.0 {
                best = (cost, i0, i1);
            }
        }
    }
    (best.1, best.2, best.0)
}

fn round_to_lattice(o: P, q: P, n: P, p: P, s: f64) -> P {
    let t = cross(n, q);
    let d = sub(p, o);
    lattice_point(
        o,
        q,
        t,
        [(dot(q, d) / s).round(), (dot(t, d) / s).round()],
        s,
    )
}

fn tangent(v: P, n: P) -> P {
    normalize(sub(v, scale(n, dot(n, v))))
}

fn any_tangent(n: P) -> P {
    let t = tangent([0.8, 0.5, 0.3], n);
    if length2(t) > 0.5 {
        t
    } else {
        tangent([0., 0.3, 0.9], n)
    }
}

struct Level {
    pos: Vec<P>,
    normal: Vec<P>,
    area: Vec<f64>,
    start: Vec<u32>,
    list: Vec<u32>,
    weight: Vec<f64>,
    pins: Vec<Pin>,
    guide: Vec<(P, f64)>,
    spacing: Vec<f64>,
    /// Vertices by colour; a colour's vertices are pairwise non-adjacent.
    colors: Vec<Vec<u32>>,
    /// Each vertex's cluster on the next coarser level.
    parent: Vec<u32>,
}

impl Level {
    fn neighbours(&self, v: usize) -> impl Iterator<Item = (usize, f64)> + '_ {
        let range = self.start[v] as usize..self.start[v + 1] as usize;
        self.list[range.clone()]
            .iter()
            .zip(&self.weight[range])
            .map(|(&j, &w)| (j as usize, w))
    }

    fn color(&mut self) {
        let n = self.pos.len();
        let mut color = vec![NONE; n];
        let mut used = Vec::new();
        for v in 0..n {
            used.clear();
            for (j, _) in self.neighbours(v) {
                if color[j] != NONE {
                    used.push(color[j]);
                }
            }
            let mut c = 0;
            while used.contains(&c) {
                c += 1;
            }
            color[v] = c;
        }
        let count = color.iter().copied().max().map_or(0, |c| c as usize + 1);
        self.colors = vec![Vec::new(); count];
        for (v, &c) in color.iter().enumerate() {
            self.colors[c as usize].push(v as u32);
        }
    }

    /// Merge matched pairs of vertices into the next coarser level.
    fn coarsen(&mut self) -> Option<Level> {
        let n = self.pos.len();
        let mut pairs: Vec<(f64, u32, u32)> = Vec::new();
        for i in 0..n {
            for (j, _) in self.neighbours(i) {
                if i < j {
                    let ratio = (self.area[i] / self.area[j]).min(self.area[j] / self.area[i]);
                    let score = dot(self.normal[i], self.normal[j]) * ratio.max(0.);
                    pairs.push((score, i as u32, j as u32));
                }
            }
        }
        pairs.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
        let mut parent = vec![NONE; n];
        let mut count = 0_u32;
        for (_, i, j) in pairs {
            if parent[i as usize] == NONE && parent[j as usize] == NONE {
                parent[i as usize] = count;
                parent[j as usize] = count;
                count += 1;
            }
        }
        for p in &mut parent {
            if *p == NONE {
                *p = count;
                count += 1;
            }
        }
        let m = count as usize;
        if m as f64 > 0.85 * n as f64 || m < 2 {
            return None;
        }
        let mut pos = vec![[0.; 3]; m];
        let mut normal = vec![[0.; 3]; m];
        let mut area = vec![0.; m];
        let mut spacing = vec![0.; m];
        let mut guide = vec![([0.; 3], 0.); m];
        let mut pins = vec![Pin::Free; m];
        for (v, &c) in parent.iter().enumerate() {
            let c = c as usize;
            let a = self.area[v].max(1e-300);
            area[c] += a;
            pos[c] = add(pos[c], scale(self.pos[v], a));
            normal[c] = add(normal[c], scale(self.normal[v], a));
            spacing[c] += self.spacing[v] * a;
        }
        for c in 0..m {
            pos[c] = scale(pos[c], 1. / area[c]);
            spacing[c] /= area[c];
            normal[c] = normalize(normal[c]);
        }
        for (v, &c) in parent.iter().enumerate() {
            let c = c as usize;
            if length2(normal[c]) == 0. {
                normal[c] = self.normal[v];
            }
        }
        for (v, &c) in parent.iter().enumerate() {
            let c = c as usize;
            let nc = normal[c];
            let share = self.area[v].max(1e-300) / area[c];
            let (dir, weight) = self.guide[v];
            if weight > 0. {
                let d = tangent(dir, nc);
                if length2(d) > 0. {
                    let (dir, weight) = guide[c];
                    guide[c] = if weight > 0. {
                        let (a, b) = compat_orientation(dir, nc, d, nc);
                        (
                            tangent(add(scale(a, weight), scale(b, self.guide[v].1 * share)), nc),
                            weight + self.guide[v].1 * share,
                        )
                    } else {
                        (d, self.guide[v].1 * share)
                    };
                }
            }
            // Coarse clusters keep line directions; lattice pins act on the
            // finest level only.
            if let Pin::Line(d) = self.pins[v] {
                let d = tangent(d, nc);
                if length2(d) > 0. {
                    pins[c] = match pins[c] {
                        Pin::Line(e) => {
                            let (a, b) = compat_orientation(e, nc, d, nc);
                            Pin::Line(tangent(add(a, b), nc))
                        }
                        _ => Pin::Line(d),
                    };
                }
            }
        }
        let mut edges: Vec<(u32, u32, f64)> = Vec::new();
        for i in 0..n {
            for (j, w) in self.neighbours(i) {
                let (a, b) = (parent[i], parent[j]);
                if a != b {
                    edges.push((a, b, w));
                }
            }
        }
        edges.sort_unstable_by_key(|e| (e.0, e.1));
        let mut start = vec![0_u32; m + 1];
        let mut list = Vec::with_capacity(edges.len());
        let mut weight: Vec<f64> = Vec::with_capacity(edges.len());
        let mut last = None;
        for (a, b, w) in edges {
            if last == Some((a, b)) {
                *weight.last_mut().unwrap() += w;
                continue;
            }
            last = Some((a, b));
            list.push(b);
            weight.push(w);
            start[a as usize + 1] += 1;
        }
        for i in 0..m {
            start[i + 1] += start[i];
        }
        self.parent = parent;
        let mut level = Level {
            pos,
            normal,
            area,
            start,
            list,
            weight,
            pins,
            guide,
            spacing,
            colors: Vec::new(),
            parent: Vec::new(),
        };
        level.color();
        Some(level)
    }
}

/// Coarse levels are cheap: give them many sweeps to settle the global layout.
fn sweeps(level: &Level) -> usize {
    match level.pos.len() {
        0..20_000 => 40,
        20_000..200_000 => 16,
        _ => 10,
    }
}

fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().min(16))
}

/// Run `update` for every vertex of every colour, in parallel within a colour.
fn sweep(level: &Level, values: &mut [P], update: impl Fn(usize, &[P]) -> P + Sync) {
    for group in &level.colors {
        let threads = threads();
        if threads == 1 || group.len() < 4096 {
            for &v in group {
                values[v as usize] = update(v as usize, values);
            }
            continue;
        }
        let chunk = group.len().div_ceil(threads);
        let updated: Vec<Vec<P>> = std::thread::scope(|scope| {
            let read: &[P] = values;
            let update = &update;
            let handles: Vec<_> = group
                .chunks(chunk)
                .map(|part| {
                    scope.spawn(move || part.iter().map(|&v| update(v as usize, read)).collect())
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for (part, new) in group.chunks(chunk).zip(updated) {
            for (&v, value) in part.iter().zip(new) {
                values[v as usize] = value;
            }
        }
    }
}

fn orientation_update(level: &Level, v: usize, q: &[P]) -> P {
    let n = level.normal[v];
    if let Pin::Line(d) = level.pins[v] {
        let d = tangent(d, n);
        if length2(d) > 0. {
            return d;
        }
    }
    let mut sum = q[v];
    let mut total = 0.;
    for (j, w) in level.neighbours(v) {
        let (a, b) = compat_orientation(sum, n, q[j], level.normal[j]);
        let next = tangent(add(scale(a, total), scale(b, w)), n);
        total += w;
        if length2(next) > 0. {
            sum = next;
        }
    }
    let (dir, strength) = level.guide[v];
    if strength > 0. && total > 0. {
        let (a, b) = compat_orientation(sum, n, dir, n);
        let next = tangent(add(scale(a, total), scale(b, strength * total)), n);
        if length2(next) > 0. {
            sum = next;
        }
    }
    sum
}

fn position_update(level: &Level, finest: bool, q: &[P], factor: f64, v: usize, o: &[P]) -> P {
    let (p, n, qv) = (level.pos[v], level.normal[v], q[v]);
    if finest && level.pins[v] == Pin::Point {
        return p;
    }
    let mut sum = o[v];
    let mut total = 0.;
    for (j, w) in level.neighbours(v) {
        let s = 0.5 * (level.spacing[v] + level.spacing[j]) * factor;
        let (i0, i1, _) = compat_position_index(
            (p, n, qv, sum),
            (level.pos[j], level.normal[j], q[j], o[j]),
            s,
        );
        let a = lattice_point(sum, qv, cross(n, qv), i0, s);
        let b = lattice_point(o[j], q[j], cross(level.normal[j], q[j]), i1, s);
        sum = scale(add(scale(a, total), scale(b, w)), 1. / (total + w));
        total += w;
        sum = sub(sum, scale(n, dot(n, sub(sum, p))));
    }
    if finest && let Pin::Line(_) = level.pins[v] {
        // The cross is pinned along the line, so `q` runs along it and the
        // lattice line through the vertex is the one across `t`.
        let t = cross(n, qv);
        sum = sub(sum, scale(t, dot(t, sub(sum, p))));
    }
    round_to_lattice(sum, qv, n, p, level.spacing[v] * factor)
}

/// The cross field on a hierarchy, ready to place lattices at any spacing.
pub(super) struct Solver {
    levels: Vec<Level>,
    /// Each level's cross field.
    crosses: Vec<Vec<P>>,
}

impl Solver {
    /// Build the hierarchy and solve the cross field. `cancelled` is polled
    /// between sweeps.
    pub(super) fn new(input: &Input<'_>, cancelled: &dyn Fn() -> bool) -> Option<Self> {
        let n = input.pos.len();
        let mut start = vec![0_u32; n + 1];
        let mut list = Vec::with_capacity(input.graph.list.len());
        for v in 0..n {
            list.extend(
                input
                    .graph
                    .of(v)
                    .iter()
                    .copied()
                    .filter(|&j| j as usize != v),
            );
            start[v + 1] = list.len() as u32;
        }
        let weight = vec![1.; list.len()];
        let mut finest = Level {
            pos: input.pos.to_vec(),
            normal: input.normal.to_vec(),
            area: input.area.iter().map(|a| a.max(1e-300)).collect(),
            start,
            list,
            weight,
            pins: input.pins.to_vec(),
            guide: input.guide.to_vec(),
            spacing: input.spacing.to_vec(),
            colors: Vec::new(),
            parent: Vec::new(),
        };
        finest.color();
        let mut levels = vec![finest];
        while levels.last().unwrap().pos.len() > 64 {
            let Some(next) = levels.last_mut().unwrap().coarsen() else {
                break;
            };
            levels.push(next);
        }
        // Coarse to fine; every level keeps its own solution for positions.
        let mut crosses: Vec<Vec<P>> = vec![Vec::new(); levels.len()];
        for index in (0..levels.len()).rev() {
            let level = &levels[index];
            let mut q: Vec<P> = if index + 1 == levels.len() {
                (0..level.pos.len())
                    .map(|v| match level.pins[v] {
                        Pin::Line(d) if length2(tangent(d, level.normal[v])) > 0. => {
                            tangent(d, level.normal[v])
                        }
                        _ => any_tangent(level.normal[v]),
                    })
                    .collect()
            } else {
                let coarse = &crosses[index + 1];
                (0..level.pos.len())
                    .map(|v| {
                        let t = tangent(coarse[level.parent[v] as usize], level.normal[v]);
                        if length2(t) > 0. {
                            t
                        } else {
                            any_tangent(level.normal[v])
                        }
                    })
                    .collect()
            };
            for _ in 0..sweeps(level) {
                if cancelled() {
                    return None;
                }
                sweep(level, &mut q, |v, q| orientation_update(level, v, q));
            }
            crosses[index] = q;
        }
        Some(Self { levels, crosses })
    }

    /// Solve the position field with every lattice spacing multiplied by
    /// `factor`. Returns the fields and the spacing used per vertex.
    pub(super) fn positions(
        &self,
        factor: f64,
        cancelled: &dyn Fn() -> bool,
    ) -> Option<(Fields, Vec<f64>)> {
        let mut o: Vec<P> = Vec::new();
        for index in (0..self.levels.len()).rev() {
            let level = &self.levels[index];
            let q = &self.crosses[index];
            let spacing = |v: usize| level.spacing[v] * factor;
            o = if index + 1 == self.levels.len() {
                level.pos.clone()
            } else {
                (0..level.pos.len())
                    .map(|v| {
                        let (p, n) = (level.pos[v], level.normal[v]);
                        let up = o[level.parent[v] as usize];
                        let up = sub(up, scale(n, dot(n, sub(up, p))));
                        round_to_lattice(up, q[v], n, p, spacing(v))
                    })
                    .collect()
            };
            for _ in 0..sweeps(level) + 10 {
                if cancelled() {
                    return None;
                }
                sweep(level, &mut o, |v, o| {
                    position_update(level, index == 0, q, factor, v, o)
                });
            }
        }
        let spacing = self.levels[0].spacing.iter().map(|s| s * factor).collect();
        Some((
            Fields {
                q: self.crosses[0].clone(),
                o,
            },
            spacing,
        ))
    }
}

/// Lattice steps from vertex `i`'s lattice point to vertex `j`'s, in `i`'s
/// frame: `[0, 0]` means the same output vertex, one unit step an edge.
pub(super) fn offset(
    fields: &Fields,
    pos: &[P],
    normal: &[P],
    spacing: &[f64],
    i: usize,
    j: usize,
) -> [i32; 2] {
    let (qi, qj) = compat_orientation(fields.q[i], normal[i], fields.q[j], normal[j]);
    let s = 0.5 * (spacing[i] + spacing[j]);
    let (a, b, _) = compat_position_index(
        (pos[i], normal[i], qi, fields.o[i]),
        (pos[j], normal[j], qj, fields.o[j]),
        s,
    );
    [(a[0] - b[0]) as i32, (a[1] - b[1]) as i32]
}

/// Principal curvature per vertex: the direction of greatest normal curvature
/// and the two principal curvatures. The curvature tensor is fitted to the
/// normal curvature along each edge, then smoothed over neighbours.
/// `skip(i, j)` excludes edges such as creases from the fit. Vertices that are
/// not `trusted` (on creases, where the normal averages two faces) are not
/// fitted; they take their neighbours' curvature.
pub(super) fn principal_curvature(
    pos: &[P],
    normal: &[P],
    graph: &Graph,
    skip: impl Fn(usize, usize) -> bool,
    trusted: &[bool],
    smoothing: usize,
) -> Vec<(P, f64, f64)> {
    let n = pos.len();
    // World-space tensors T = sum of k * d d^T, kept in the tangent plane.
    let mut tensor: Vec<[f64; 6]> = (0..n)
        .map(|v| {
            if !trusted[v] {
                return [0.; 6];
            }
            let nv = normal[v];
            let e1 = any_tangent(nv);
            let e2 = cross(nv, e1);
            let mut m = [0.; 6]; // normal equations for a, b, c
            let mut rhs = [0.; 3];
            let mut samples = 0;
            for &j in graph.of(v) {
                let j = j as usize;
                if j == v || skip(v, j) {
                    continue;
                }
                let d = sub(pos[j], pos[v]);
                let len2 = length2(d);
                if len2 <= 0. {
                    continue;
                }
                let k = -2. * dot(nv, d) / len2;
                let (x, y) = (dot(d, e1), dot(d, e2));
                let r = (x * x + y * y).sqrt();
                if r <= 0. {
                    continue;
                }
                let (c, s) = (x / r, y / r);
                let row = [c * c, 2. * c * s, s * s];
                m[0] += row[0] * row[0];
                m[1] += row[0] * row[1];
                m[2] += row[0] * row[2];
                m[3] += row[1] * row[1];
                m[4] += row[1] * row[2];
                m[5] += row[2] * row[2];
                for (r, value) in rhs.iter_mut().zip(row) {
                    *r += value * k;
                }
                samples += 1;
            }
            if samples < 3 {
                return [0.; 6];
            }
            let Some([a, b, c]) = solve3(m, rhs) else {
                return [0.; 6];
            };
            // T = a e1e1 + b (e1e2 + e2e1) + c e2e2, stored as xx xy xz yy yz zz.
            let t = |i: usize, j: usize| {
                a * e1[i] * e1[j] + b * (e1[i] * e2[j] + e2[i] * e1[j]) + c * e2[i] * e2[j]
            };
            [t(0, 0), t(0, 1), t(0, 2), t(1, 1), t(1, 2), t(2, 2)]
        })
        .collect();
    for _ in 0..smoothing.max(1) {
        tensor = (0..n)
            .map(|v| {
                let (mut sum, mut count) = if trusted[v] {
                    (tensor[v], 1.)
                } else {
                    ([0.; 6], 0.)
                };
                for &j in graph.of(v) {
                    let j = j as usize;
                    if j != v && trusted[j] && !skip(v, j) {
                        for (s, t) in sum.iter_mut().zip(tensor[j]) {
                            *s += t;
                        }
                        count += 1.;
                    }
                }
                if count > 0. {
                    sum.map(|s| s / count)
                } else {
                    sum
                }
            })
            .collect();
    }
    (0..n)
        .map(|v| {
            let nv = normal[v];
            let e1 = any_tangent(nv);
            let e2 = cross(nv, e1);
            let t = tensor[v];
            let apply = |x: P| {
                [
                    t[0] * x[0] + t[1] * x[1] + t[2] * x[2],
                    t[1] * x[0] + t[3] * x[1] + t[4] * x[2],
                    t[2] * x[0] + t[4] * x[1] + t[5] * x[2],
                ]
            };
            let (a, b, c) = (dot(e1, apply(e1)), dot(e1, apply(e2)), dot(e2, apply(e2)));
            let mean = 0.5 * (a + c);
            let radius = (0.25 * (a - c) * (a - c) + b * b).sqrt();
            let angle = 0.5 * (2. * b).atan2(a - c);
            let dir = add(scale(e1, angle.cos()), scale(e2, angle.sin()));
            (dir, mean + radius, mean - radius)
        })
        .collect()
}

fn solve3(m: [f64; 6], r: [f64; 3]) -> Option<[f64; 3]> {
    let a = [[m[0], m[1], m[2]], [m[1], m[3], m[4]], [m[2], m[4], m[5]]];
    let det = |a: [[f64; 3]; 3]| {
        a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1])
            - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
            + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0])
    };
    let d = det(a);
    let scale_of = m.iter().fold(0_f64, |s, v| s.max(v.abs()));
    if d.abs() <= 1e-12 * scale_of.powi(3) || !d.is_finite() {
        return None;
    }
    let mut out = [0.; 3];
    for (col, value) in out.iter_mut().enumerate() {
        let mut b = a;
        for row in 0..3 {
            b[row][col] = r[row];
        }
        *value = det(b) / d;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A flat grid of points with spacing `h`, in the XY plane.
    fn grid(size: usize, h: f64) -> (Vec<P>, Graph) {
        let mut pos = Vec::new();
        for y in 0..size {
            for x in 0..size {
                pos.push([x as f64 * h, y as f64 * h, 0.]);
            }
        }
        let mut start = vec![0];
        let mut list = Vec::new();
        for y in 0..size as i64 {
            for x in 0..size as i64 {
                for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1)] {
                    let (u, v) = (x + dx, y + dy);
                    if (0..size as i64).contains(&u) && (0..size as i64).contains(&v) {
                        list.push((v * size as i64 + u) as u32);
                    }
                }
                start.push(list.len() as u32);
            }
        }
        (pos, Graph { start, list })
    }

    #[test]
    fn compat_orientation_finds_the_matching_arm() {
        let n = [0., 0., 1.];
        let (a, b) = compat_orientation([1., 0., 0.], n, [0., 1., 0.], n);
        assert!(dot(a, b) > 0.999);
        let (a, b) = compat_orientation([1., 0., 0.], n, normalize([-0.9, 0.1, 0.]), n);
        assert!(dot(a, b) > 0.98);
    }

    #[test]
    fn fields_align_to_a_pinned_line_and_form_a_lattice() {
        let (pos, graph) = grid(40, 0.1);
        let n = pos.len();
        let normal = vec![[0., 0., 1.]; n];
        // A diagonal pin through the middle row: the field must turn 30 degrees.
        let dir = [30_f64.to_radians().cos(), 30_f64.to_radians().sin(), 0.];
        let pins: Vec<Pin> = (0..n)
            .map(|v| {
                if v / 40 == 20 {
                    Pin::Line(dir)
                } else {
                    Pin::Free
                }
            })
            .collect();
        let input = Input {
            pos: &pos,
            normal: &normal,
            area: &vec![0.01; n],
            graph: &graph,
            pins: &pins,
            guide: &vec![([0.; 3], 0.); n],
            spacing: &vec![0.25; n],
        };
        let (fields, _) = Solver::new(&input, &|| false)
            .unwrap()
            .positions(1., &|| false)
            .unwrap();
        assert_eq!(fields.q.len(), n);
        for (v, &q) in fields.q.iter().enumerate() {
            let (a, _) = compat_orientation(dir, [0., 0., 1.], q, [0., 0., 1.]);
            let aligned = dot(a, q).abs().max(dot(cross([0., 0., 1.], a), q).abs());
            assert!(aligned > 0.99, "vertex {v}: {q:?}");
        }
        // Neighbouring lattices agree: offsets are whole steps, most of them
        // zero or one, and points sharing a lattice point are close together.
        let spacing = vec![0.25; n];
        let mut collapsed = 0;
        for v in 0..n {
            for &j in graph.of(v) {
                let d = offset(&fields, &pos, &normal, &spacing, v, j as usize);
                assert!(d[0].abs() <= 1 && d[1].abs() <= 1, "{d:?}");
                if d == [0, 0] {
                    collapsed += 1;
                    assert!(length2(sub(fields.o[v], fields.o[j as usize])) < 0.01);
                }
            }
        }
        assert!(collapsed > 0);
    }

    #[test]
    fn cylinder_curvature_points_around_the_axis() {
        // A cylinder of radius 1 around Y: the strongest bend is around it.
        let (rings, segments) = (12, 48);
        let mut pos = Vec::new();
        let mut normal = Vec::new();
        for r in 0..rings {
            for s in 0..segments {
                let a = std::f64::consts::TAU * s as f64 / segments as f64;
                pos.push([a.cos(), r as f64 * 0.13, a.sin()]);
                normal.push([a.cos(), 0., a.sin()]);
            }
        }
        let mut start = vec![0];
        let mut list = Vec::new();
        for r in 0..rings as i64 {
            for s in 0..segments as i64 {
                for (dr, ds) in [(0, 1), (0, -1), (1, 0), (-1, 0), (1, 1), (-1, -1)] {
                    let (u, v) = (r + dr, (s + ds).rem_euclid(segments as i64));
                    if (0..rings as i64).contains(&u) {
                        list.push((u * segments as i64 + v) as u32);
                    }
                }
                start.push(list.len() as u32);
            }
        }
        let graph = Graph { start, list };
        let curvature = principal_curvature(
            &pos,
            &normal,
            &graph,
            |_, _| false,
            &vec![true; pos.len()],
            1,
        );
        let v = 5 * segments + 7;
        let (dir, k1, k2) = curvature[v];
        assert!(dir[1].abs() < 0.1, "{dir:?}");
        assert!((k1.abs().max(k2.abs()) - 1.).abs() < 0.15, "{k1} {k2}");
        assert!(k1.abs().min(k2.abs()) < 0.15, "{k1} {k2}");
    }
}
