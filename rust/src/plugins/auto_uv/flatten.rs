//! Flatten one chart with least squares conformal maps (Lévy et al. 2002) and
//! measure the result: stretch, folded triangles and a self-crossing boundary.
//!
//! The conformal energy of a piecewise linear map is a sparse quadratic form
//! in the vertices' UVs. Pinning two vertices removes the similarity it leaves
//! free, and the rest is solved by preconditioned conjugate gradients from a
//! planar projection, which is already close for the gently curved charts the
//! segmenter makes. Which two vertices are pinned does not matter beyond
//! that similarity, so they are simply far apart.

use std::sync::atomic::{AtomicBool, Ordering};

pub(super) type P3 = [f64; 3];
pub(super) type P2 = [f64; 2];

pub(super) fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(super) fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(super) fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub(super) fn length(a: P3) -> f64 {
    dot(a, a).sqrt()
}

pub(super) fn normalize(a: P3) -> P3 {
    let l = length(a);
    if l > 1e-300 {
        a.map(|v| v / l)
    } else {
        [0.; 3]
    }
}

/// Twice the signed area of the 2D triangle `a b c`.
pub(super) fn orient(a: P2, b: P2, c: P2) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// Convex hull, counter-clockwise (Andrew's monotone chain).
pub(super) fn hull(points: &[P2]) -> Vec<P2> {
    let mut sorted = points.to_vec();
    sorted.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    sorted.dedup();
    if sorted.len() < 3 {
        return sorted;
    }
    let chain = |points: &mut dyn Iterator<Item = P2>| {
        let mut out: Vec<P2> = Vec::new();
        for p in points {
            while out.len() >= 2 && orient(out[out.len() - 2], out[out.len() - 1], p) <= 0. {
                out.pop();
            }
            out.push(p);
        }
        out.pop();
        out
    };
    let mut lower = chain(&mut sorted.iter().copied());
    lower.extend(chain(&mut sorted.iter().rev().copied()));
    lower
}

/// Two unit vectors spanning the plane across `normal`.
fn basis(normal: P3) -> (P3, P3) {
    let n = normalize(normal);
    let n = if dot(n, n) > 0.5 { n } else { [0., 0., 1.] };
    let helper = if n[0].abs() < 0.6 {
        [1., 0., 0.]
    } else {
        [0., 1., 0.]
    };
    let t = normalize(cross(helper, n));
    (t, cross(n, t))
}

/// A chart's surface with its own vertex numbering.
pub(super) struct Patch {
    pub(super) points: Vec<P3>,
    pub(super) triangles: Vec<[u32; 3]>,
    /// The chart's boundary edges, for the overlap check.
    pub(super) boundary: Vec<[u32; 2]>,
    /// Area-weighted average normal of its faces.
    pub(super) normal: P3,
}

pub(super) struct Flat {
    /// One per vertex of the patch, in scene units: the chart keeps its area.
    pub(super) uvs: Vec<P2>,
    /// Area-weighted mean of each triangle's larger stretch or compression;
    /// 1 when lengths are kept exactly.
    pub(super) stretch: f64,
    /// Whether a triangle folded over or the boundary crossed itself.
    pub(super) folded: bool,
    /// Surface area of the chart.
    pub(super) area: f64,
    /// How much of its convex hull the flat chart fills: hollow shapes such
    /// as rings waste the space they enclose when packed.
    pub(super) fill: f64,
}

fn fill(uvs: &[P2], area: f64) -> f64 {
    let outline = hull(uvs);
    let enclosed: f64 = (1..outline.len().saturating_sub(1))
        .map(|i| 0.5 * orient(outline[0], outline[i], outline[i + 1]))
        .sum();
    if enclosed > 0. {
        (area / enclosed).min(1.)
    } else {
        1.
    }
}

/// A triangle in its own plane: corner 0 at the origin, corner 1 on +x.
struct Local {
    corners: [u32; 3],
    /// Corner 1's x, corner 2's x and y.
    x1: f64,
    x2: f64,
    y2: f64,
    area: f64,
}

fn locals(patch: &Patch) -> (Vec<Local>, f64) {
    let mut total = 0.;
    let locals = patch
        .triangles
        .iter()
        .filter_map(|&corners| {
            let [a, b, c] = corners.map(|v| patch.points[v as usize]);
            let (e1, e2) = (sub(b, a), sub(c, a));
            let n = cross(e1, e2);
            let area = 0.5 * length(n);
            let x1 = length(e1);
            if area <= 1e-300 || x1 <= 1e-300 {
                return None;
            }
            let x = e1.map(|v| v / x1);
            let y = normalize(cross(n, e1));
            total += area;
            Some(Local {
                corners,
                x1,
                x2: dot(e2, x),
                y2: dot(e2, y),
                area,
            })
        })
        .collect();
    (locals, total)
}

/// Gradients of the three corners' hat functions.
fn gradients(t: &Local) -> [P2; 3] {
    let q = [[0., 0.], [t.x1, 0.], [t.x2, t.y2]];
    let twice = 2. * t.area;
    std::array::from_fn(|j| {
        let (from, to) = (q[(j + 1) % 3], q[(j + 2) % 3]);
        [-(to[1] - from[1]) / twice, (to[0] - from[0]) / twice]
    })
}

/// The conformal energy as 2×2 blocks per vertex pair, each `[[c, e], [-e, c]]`
/// acting on `(u, v)`, in compressed rows.
struct System {
    start: Vec<usize>,
    columns: Vec<u32>,
    blocks: Vec<[f64; 2]>,
    diagonal: Vec<f64>,
}

impl System {
    fn new(vertices: usize, triangles: &[Local]) -> Self {
        let mut entries: Vec<(u32, u32, [f64; 2])> = Vec::with_capacity(triangles.len() * 9);
        for t in triangles {
            let g = gradients(t);
            for k in 0..3 {
                for j in 0..3 {
                    let c = t.area * (g[j][0] * g[k][0] + g[j][1] * g[k][1]);
                    let e = t.area * (g[j][0] * g[k][1] - g[j][1] * g[k][0]);
                    entries.push((t.corners[k], t.corners[j], [c, e]));
                }
            }
        }
        entries.sort_unstable_by_key(|&(row, column, _)| (row, column));
        let mut start = vec![0; vertices + 1];
        let mut columns = Vec::with_capacity(entries.len() / 2);
        let mut blocks: Vec<[f64; 2]> = Vec::with_capacity(entries.len() / 2);
        let mut last = None;
        for (row, column, block) in entries {
            if last == Some((row, column)) {
                let b = blocks.last_mut().expect("merged into an existing block");
                b[0] += block[0];
                b[1] += block[1];
            } else {
                start[row as usize + 1] += 1;
                columns.push(column);
                blocks.push(block);
                last = Some((row, column));
            }
        }
        for i in 0..vertices {
            start[i + 1] += start[i];
        }
        let diagonal = (0..vertices)
            .map(|i| {
                (start[i]..start[i + 1])
                    .find(|&k| columns[k] as usize == i)
                    .map_or(0., |k| blocks[k][0])
            })
            .collect();
        Self {
            start,
            columns,
            blocks,
            diagonal,
        }
    }

    /// `out = (M + shift·I) x`, with `x` and `out` as interleaved `(u, v)`.
    fn apply(&self, x: &[f64], shift: f64, out: &mut [f64]) {
        for i in 0..self.diagonal.len() {
            let (mut u, mut v) = (shift * x[2 * i], shift * x[2 * i + 1]);
            for k in self.start[i]..self.start[i + 1] {
                let j = self.columns[k] as usize;
                let [c, e] = self.blocks[k];
                let (xu, xv) = (x[2 * j], x[2 * j + 1]);
                u += c * xu + e * xv;
                v += c * xv - e * xu;
            }
            out[2 * i] = u;
            out[2 * i + 1] = v;
        }
    }
}

/// Two vertices far apart along the projection's main direction.
fn pins(init: &[P2]) -> Option<[usize; 2]> {
    let n = init.len() as f64;
    let mean = init
        .iter()
        .fold([0.; 2], |m, p| [m[0] + p[0] / n, m[1] + p[1] / n]);
    let (mut xx, mut xy, mut yy) = (0., 0., 0.);
    for p in init {
        let (x, y) = (p[0] - mean[0], p[1] - mean[1]);
        xx += x * x;
        xy += x * y;
        yy += y * y;
    }
    let angle = 0.5 * (2. * xy).atan2(xx - yy);
    let axis = [angle.cos(), angle.sin()];
    let along = |p: &P2| p[0] * axis[0] + p[1] * axis[1];
    let low = (0..init.len()).min_by(|&a, &b| along(&init[a]).total_cmp(&along(&init[b])))?;
    let high = (0..init.len()).max_by(|&a, &b| along(&init[a]).total_cmp(&along(&init[b])))?;
    (low != high && along(&init[high]) - along(&init[low]) > 0.).then_some([low, high])
}

/// Least squares conformal map of the patch, starting from `init` and keeping
/// the two pinned vertices where `init` puts them. `None` if cancelled.
fn conformal(
    vertices: usize,
    triangles: &[Local],
    init: &[P2],
    cancel: &AtomicBool,
) -> Option<Vec<P2>> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let system = System::new(vertices, triangles);
    let mut x: Vec<f64> = init.iter().flatten().copied().collect();
    let Some(pinned) = pins(init) else {
        return Some(init.to_vec());
    };
    // A tiny pull towards the projection keeps vertices that only touch
    // degenerate triangles determined.
    let mean = system.diagonal.iter().sum::<f64>() / vertices as f64;
    let shift = 1e-10 * mean.max(1e-300);
    let fixed = |dof: usize| dof / 2 == pinned[0] || dof / 2 == pinned[1];
    let precondition: Vec<f64> = (0..2 * vertices)
        .map(|dof| {
            let d = system.diagonal[dof / 2] + shift;
            if fixed(dof) || d <= 0. { 0. } else { 1. / d }
        })
        .collect();
    let mut r = vec![0.; 2 * vertices];
    system.apply(&x, shift, &mut r);
    for (dof, r) in r.iter_mut().enumerate() {
        *r = if fixed(dof) { 0. } else { shift * x[dof] - *r };
    }
    let mut z: Vec<f64> = r.iter().zip(&precondition).map(|(r, m)| r * m).collect();
    let mut p = z.clone();
    let mut q = vec![0.; 2 * vertices];
    let mut rz: f64 = r.iter().zip(&z).map(|(a, b)| a * b).sum();
    // Converge relative to the pull of the pinned vertices rather than to
    // the first residual, so a start that is already close (a merge of two
    // flattened charts) takes only a few iterations.
    let pins_only: Vec<f64> = (0..2 * vertices)
        .map(|dof| if fixed(dof) { x[dof] } else { 0. })
        .collect();
    system.apply(&pins_only, 0., &mut q);
    let load = (0..2 * vertices)
        .filter(|&dof| !fixed(dof))
        .map(|dof| q[dof] * q[dof])
        .sum::<f64>()
        .sqrt();
    // Conjugate gradients on a mesh Laplacian need about √n iterations.
    let limit = 2000 + 40 * (vertices as f64).sqrt() as usize;
    for iteration in 0..limit {
        let norm = r.iter().map(|v| v * v).sum::<f64>().sqrt();
        if norm <= 1e-9 * load || norm <= 1e-300 {
            break;
        }
        if iteration % 64 == 63 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        system.apply(&p, shift, &mut q);
        for (dof, q) in q.iter_mut().enumerate() {
            if fixed(dof) {
                *q = 0.;
            }
        }
        let pq: f64 = p.iter().zip(&q).map(|(a, b)| a * b).sum();
        if pq <= 0. || !pq.is_finite() {
            break;
        }
        let alpha = rz / pq;
        for i in 0..x.len() {
            x[i] += alpha * p[i];
            r[i] -= alpha * q[i];
            z[i] = r[i] * precondition[i];
        }
        let next: f64 = r.iter().zip(&z).map(|(a, b)| a * b).sum();
        let beta = next / rz;
        rz = next;
        for i in 0..p.len() {
            p[i] = z[i] + beta * p[i];
        }
    }
    x.iter()
        .all(|v| v.is_finite())
        .then(|| x.as_chunks::<2>().0.to_vec())
        .or_else(|| Some(init.to_vec()))
}

/// Singular values of a 2×2 matrix, largest first.
fn singular_values(a: f64, b: f64, c: f64, d: f64) -> (f64, f64) {
    let e = a * a + b * b + c * c + d * d;
    let det = (a * d - b * c).abs();
    let disc = (e * e - 4. * det * det).max(0.).sqrt();
    (((e + disc) / 2.).sqrt(), ((e - disc) / 2.).max(0.).sqrt())
}

/// Whether two boundary edges with no shared vertex cross.
fn boundary_crosses(uvs: &[P2], boundary: &[[u32; 2]]) -> bool {
    if boundary.len() < 4 {
        return false;
    }
    let (mut min, mut max) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    let mut total = 0.;
    for e in boundary {
        let (a, b) = (uvs[e[0] as usize], uvs[e[1] as usize]);
        total += ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        for p in [a, b] {
            for i in 0..2 {
                min[i] = min[i].min(p[i]);
                max[i] = max[i].max(p[i]);
            }
        }
    }
    let extent = (max[0] - min[0]).max(max[1] - min[1]);
    if extent.is_nan() || extent <= 0. {
        return false;
    }
    let cell = (2. * total / boundary.len() as f64).max(extent / 2048.);
    let columns = ((max[0] - min[0]) / cell) as i64 + 1;
    let index = |p: P2| {
        (
            ((p[0] - min[0]) / cell) as i64,
            ((p[1] - min[1]) / cell) as i64,
        )
    };
    let mut cells: Vec<(i64, u32)> = Vec::with_capacity(boundary.len() * 2);
    for (i, e) in boundary.iter().enumerate() {
        let (a, b) = (index(uvs[e[0] as usize]), index(uvs[e[1] as usize]));
        for y in a.1.min(b.1)..=a.1.max(b.1) {
            for x in a.0.min(b.0)..=a.0.max(b.0) {
                cells.push((y * columns + x, i as u32));
            }
        }
    }
    cells.sort_unstable();
    let crosses = |i: u32, j: u32| {
        let ([a, b], [c, d]) = (boundary[i as usize], boundary[j as usize]);
        if a == c || a == d || b == c || b == d {
            return false;
        }
        let [a, b, c, d] = [a, b, c, d].map(|v| uvs[v as usize]);
        let (d1, d2) = (orient(a, b, c), orient(a, b, d));
        let (d3, d4) = (orient(c, d, a), orient(c, d, b));
        d1 * d2 < 0. && d3 * d4 < 0.
    };
    let mut run = 0;
    while run < cells.len() {
        let end = (run..cells.len())
            .find(|&k| cells[k].0 != cells[run].0)
            .unwrap_or(cells.len());
        for i in run..end {
            for j in i + 1..end {
                if crosses(cells[i].1, cells[j].1) {
                    return true;
                }
            }
        }
        run = end;
    }
    false
}

/// The patch projected onto its average plane, scaled to keep its area: the
/// fallback for a single polygon the solver cannot flatten.
pub(super) fn project(patch: &Patch) -> Flat {
    let (s, t) = basis(patch.normal);
    let mut uvs: Vec<P2> = patch
        .points
        .iter()
        .map(|&p| [dot(p, s), dot(p, t)])
        .collect();
    let (triangles, area) = locals(patch);
    let signed: f64 = triangles
        .iter()
        .map(|t| {
            let [a, b, c] = t.corners.map(|v| uvs[v as usize]);
            0.5 * orient(a, b, c).abs()
        })
        .sum();
    if signed > 0. && area > 0. {
        let scale = (area / signed).sqrt();
        for uv in &mut uvs {
            *uv = [uv[0] * scale, uv[1] * scale];
        }
    }
    Flat {
        fill: fill(&uvs, area),
        uvs,
        stretch: 1.,
        folded: false,
        area,
    }
}

/// Flatten `patch`, or `None` if cancelled or it has no area.
#[cfg(test)]
fn flatten(patch: &Patch, cancel: &AtomicBool) -> Option<Flat> {
    flatten_from(patch, None, cancel)
}

/// Flatten `patch` starting from `start` (one UV per vertex) when given,
/// else from its projection onto its average plane.
pub(super) fn flatten_from(
    patch: &Patch,
    start: Option<Vec<P2>>,
    cancel: &AtomicBool,
) -> Option<Flat> {
    let (triangles, area) = locals(patch);
    if triangles.is_empty() || area.is_nan() || area <= 0. {
        return None;
    }
    let init = start
        .filter(|start| start.len() == patch.points.len())
        .unwrap_or_else(|| {
            let (s, t) = basis(patch.normal);
            patch
                .points
                .iter()
                .map(|&p| [dot(p, s), dot(p, t)])
                .collect()
        });
    let mut uvs = conformal(patch.points.len(), &triangles, &init, cancel)?;
    let signed: f64 = triangles
        .iter()
        .map(|t| {
            let [a, b, c] = t.corners.map(|v| uvs[v as usize]);
            0.5 * orient(a, b, c)
        })
        .sum();
    if signed.is_nan() || signed <= 0. {
        return None;
    }
    let scale = (area / signed).sqrt();
    for uv in &mut uvs {
        *uv = [uv[0] * scale, uv[1] * scale];
    }
    let mut folded = false;
    let mut weighted = 0.;
    for t in &triangles {
        let [a, b, c] = t.corners.map(|v| uvs[v as usize]);
        if orient(a, b, c) < -1e-9 * t.area {
            folded = true;
        }
        // Jacobian from the triangle's plane to UV: W · Q⁻¹.
        let (w1, w2) = ([b[0] - a[0], b[1] - a[1]], [c[0] - a[0], c[1] - a[1]]);
        let det = t.x1 * t.y2;
        let (j00, j01) = (w1[0] / t.x1, (w2[0] - w1[0] * t.x2 / t.x1) / t.y2);
        let (j10, j11) = (w1[1] / t.x1, (w2[1] - w1[1] * t.x2 / t.x1) / t.y2);
        let (most, least) = if det > 0. {
            singular_values(j00, j01, j10, j11)
        } else {
            (1., 1.)
        };
        let stretch = most.max(1. / least.max(0.1)).min(10.);
        weighted += t.area * stretch;
    }
    folded |= boundary_crosses(&uvs, &patch.boundary);
    Some(Flat {
        fill: fill(&uvs, area),
        uvs,
        stretch: weighted / area,
        folded,
        area,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grid over `f(u, v)` with boundary edges, as the segmenter builds.
    fn grid(n: usize, f: impl Fn(f64, f64) -> P3) -> Patch {
        let mut points = Vec::new();
        for j in 0..=n {
            for i in 0..=n {
                points.push(f(i as f64 / n as f64, j as f64 / n as f64));
            }
        }
        let at = |i: usize, j: usize| (j * (n + 1) + i) as u32;
        let mut triangles = Vec::new();
        for j in 0..n {
            for i in 0..n {
                triangles.push([at(i, j), at(i + 1, j), at(i + 1, j + 1)]);
                triangles.push([at(i, j), at(i + 1, j + 1), at(i, j + 1)]);
            }
        }
        let mut boundary = Vec::new();
        for i in 0..n {
            boundary.push([at(i, 0), at(i + 1, 0)]);
            boundary.push([at(n, i), at(n, i + 1)]);
            boundary.push([at(i + 1, n), at(i, n)]);
            boundary.push([at(0, i + 1), at(0, i)]);
        }
        let normal = triangles.iter().fold([0.; 3], |n, t| {
            let [a, b, c] = t.map(|v| points[v as usize]);
            let m = cross(sub(b, a), sub(c, a));
            [n[0] + m[0], n[1] + m[1], n[2] + m[2]]
        });
        Patch {
            points,
            triangles,
            boundary,
            normal,
        }
    }

    #[test]
    fn a_bent_sheet_flattens_without_stretch() {
        // Half a cylinder: developable, but its normals turn through 180°.
        let half = grid(24, |u, v| {
            let a = u * std::f64::consts::PI;
            [a.cos(), 2. * v, a.sin()]
        });
        let flat = flatten(&half, &AtomicBool::new(false)).unwrap();
        assert!(!flat.folded);
        assert!(flat.stretch < 1.01, "stretch {}", flat.stretch);
        // Lengths are kept: the unrolled sheet is π (less the chords) by 2.
        let distance = |a: usize, b: usize| {
            let (p, q) = (flat.uvs[a], flat.uvs[b]);
            ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)).sqrt()
        };
        let chords = 48. * (std::f64::consts::PI / 48.).sin();
        assert!(
            (distance(0, 24) - chords).abs() < 1e-3,
            "{}",
            distance(0, 24)
        );
        assert!(
            (distance(0, 24 * 25) - 2.).abs() < 1e-3,
            "{}",
            distance(0, 24 * 25)
        );
    }

    #[test]
    fn a_dome_stretches_and_a_crossing_boundary_is_found() {
        let dome = grid(16, |u, v| {
            let (x, y) = (2. * u - 1., 2. * v - 1.);
            [x, y, 1.5 * (1. - 0.5 * (x * x + y * y))]
        });
        let flat = flatten(&dome, &AtomicBool::new(false)).unwrap();
        assert!(!flat.folded);
        assert!(flat.stretch > 1.05, "stretch {}", flat.stretch);
        // An hourglass boundary crosses itself.
        let uvs = [[0., 0.], [1., 1.], [1., 0.], [0., 1.]];
        assert!(boundary_crosses(&uvs, &[[0, 1], [1, 2], [2, 3], [3, 0]]));
        assert!(!boundary_crosses(&uvs, &[[0, 2], [2, 1], [1, 3], [3, 0]]));
    }

    #[test]
    fn cancelling_stops_the_solver() {
        let sheet = grid(40, |u, v| [u, v, 0.3 * (6. * u).sin()]);
        assert!(flatten(&sheet, &AtomicBool::new(true)).is_none());
    }
}
