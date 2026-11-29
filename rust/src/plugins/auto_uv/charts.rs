//! Cut a mesh into charts that flatten well.
//!
//! Charts never cross open borders, material borders, sharp edges or (when
//! asked) the model's existing UV seams. Within those, charts grow from the
//! flattest faces outwards while each face stays within the chart angle of the
//! chart's average direction, and while the chart stays a topological disc
//! (one boundary loop, no holes or handles): only a disc flattens without
//! being cut. Each chart is then flattened (see [`super::flatten`]); one that
//! folds, crosses itself or stretches too much is grown again more tightly,
//! or halved. Finally neighbouring charts are merged wherever the union still
//! flattens cleanly, which removes seams across developable areas such as the
//! side of a cylinder.

use super::flatten::{self, Flat, P2, P3, Patch, cross, dot, length, normalize, sub};
use super::unwrap::{Control, Failure, Params};
use crate::rebuilt::Mesh;
use std::{
    cmp::Ordering as CmpOrdering,
    collections::{BinaryHeap, HashMap},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

const NONE: u32 = u32::MAX;
/// Owner of a polygon no chart has taken yet.
const FREE: u32 = u32::MAX;
/// Owner of a polygon left out of charting.
const OUTSIDE: u32 = u32::MAX - 1;

/// Charts that stretch more than this on average are cut again.
const MAX_STRETCH: f64 = 1.12;
/// Neighbouring charts are merged when their union stretches less than this.
const MERGE_STRETCH: f64 = 1.06;
/// Charts that fill less of their convex hull than this, such as the ring
/// around the top of a torus, are halved: they would pack poorly.
const MIN_FILL: f64 = 0.6;
/// A face already joined to a chart on half its sides or more fills a notch
/// in the outline; it may lean this much further than the chart angle.
const NOTCH: f64 = 1.5;
/// Largest union a merge is tried for, in polygons.
const MERGE_LIMIT: usize = 50_000;

/// The mesh's polygons over welded vertices, and which neighbours a chart may
/// grow across.
pub(super) struct Topology {
    pub(super) points: Vec<P3>,
    /// Welded vertex at each polygon corner.
    pub(super) faces: Vec<[u32; 4]>,
    pub(super) sides: Vec<u8>,
    pub(super) normal: Vec<P3>,
    pub(super) area: Vec<f64>,
    /// Across each side, the polygon a chart may grow into, or `NONE`.
    link: Vec<[u32; 4]>,
    /// No area or repeated corners: left out of charts.
    pub(super) degenerate: Vec<bool>,
}

impl Topology {
    pub(super) fn new(mesh: &Mesh, params: &Params) -> Self {
        let mut ids: HashMap<[u32; 3], u32> = HashMap::with_capacity(mesh.positions.len());
        let mut points: Vec<P3> = Vec::with_capacity(mesh.positions.len());
        let weld: Vec<u32> = mesh
            .positions
            .iter()
            .map(|p| {
                // +0.0 folds negative zero into positive zero so they weld.
                let key = p.map(|v| (v + 0.).to_bits());
                *ids.entry(key).or_insert_with(|| {
                    points.push(p.map(f64::from));
                    points.len() as u32 - 1
                })
            })
            .collect();
        let (mut min, mut max) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for p in &points {
            for i in 0..3 {
                min[i] = min[i].min(p[i]);
                max[i] = max[i].max(p[i]);
            }
        }
        let diagonal = dot(sub(max, min), sub(max, min)).max(1e-300);
        let n = mesh.polygons.len();
        let (mut faces, mut sides) = (Vec::with_capacity(n), Vec::with_capacity(n));
        let (mut normal, mut area) = (Vec::with_capacity(n), Vec::with_capacity(n));
        let mut degenerate = Vec::with_capacity(n);
        for polygon in &mesh.polygons {
            let count = polygon.sides as usize;
            let mut face = [0_u32; 4];
            for (f, &v) in face.iter_mut().zip(polygon.vertices()) {
                *f = weld[v as usize];
            }
            // Newell's area vector: exact for triangles and planar quads.
            let mut vector = [0.; 3];
            for i in 0..count {
                let m = cross(
                    points[face[i] as usize],
                    points[face[(i + 1) % count] as usize],
                );
                vector = [vector[0] + m[0], vector[1] + m[1], vector[2] + m[2]];
            }
            let a = 0.5 * length(vector);
            let repeated = (0..count).any(|i| (i + 1..count).any(|j| face[i] == face[j]));
            faces.push(face);
            sides.push(polygon.sides);
            normal.push(normalize(vector));
            area.push(a);
            degenerate.push(repeated || a <= 1e-14 * diagonal);
        }
        let mut edges: Vec<(u64, u32)> = Vec::with_capacity(n * 4);
        for (p, face) in faces.iter().enumerate() {
            if degenerate[p] {
                continue;
            }
            let count = sides[p] as usize;
            for i in 0..count {
                let (a, b) = (face[i], face[(i + 1) % count]);
                let key = (u64::from(a.min(b)) << 32) | u64::from(a.max(b));
                edges.push((key, (p as u32) << 2 | i as u32));
            }
        }
        edges.sort_unstable();
        let sharp = params.sharp_angle.map(|a| f64::from(a).to_radians().cos());
        let mut link = vec![[NONE; 4]; n];
        let mut run = 0;
        while run < edges.len() {
            let end = (run..edges.len())
                .find(|&k| edges[k].0 != edges[run].0)
                .unwrap_or(edges.len());
            // Only edges shared by exactly two consistently wound polygons.
            if end - run == 2 {
                let (p, i) = ((edges[run].1 >> 2) as usize, (edges[run].1 & 3) as usize);
                let (q, j) = (
                    (edges[run + 1].1 >> 2) as usize,
                    (edges[run + 1].1 & 3) as usize,
                );
                let (sp, sq) = (sides[p] as usize, sides[q] as usize);
                let opposite =
                    faces[p][i] == faces[q][(j + 1) % sq] && faces[p][(i + 1) % sp] == faces[q][j];
                let (a, b) = (&mesh.polygons[p], &mesh.polygons[q]);
                let seam = a.material != b.material
                    || sharp.is_some_and(|cos| dot(normal[p], normal[q]) < cos)
                    || (params.keep_seams && {
                        let differ = |x: [f32; 2], y: [f32; 2]| {
                            (x[0] - y[0]).abs() > 1e-6 || (x[1] - y[1]).abs() > 1e-6
                        };
                        differ(a.corners[i].uv, b.corners[(j + 1) % sq].uv)
                            || differ(a.corners[(i + 1) % sp].uv, b.corners[j].uv)
                    });
                if opposite && !seam {
                    link[p][i] = q as u32;
                    link[q][j] = p as u32;
                }
            }
            run = end;
        }
        Self {
            points,
            faces,
            sides,
            normal,
            area,
            link,
            degenerate,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.faces.len()
    }

    fn corners(&self, p: usize) -> &[u32] {
        &self.faces[p][..self.sides[p] as usize]
    }

    fn links(&self, p: usize) -> &[u32] {
        &self.link[p][..self.sides[p] as usize]
    }

    /// Polygon `p` as triangles of the given corner numbers; a quad is split
    /// along its shorter diagonal.
    fn triangulate(&self, p: usize, local: [u32; 4], out: &mut Vec<[u32; 3]>) {
        let corners = self.corners(p);
        if corners.len() == 3 {
            out.push([local[0], local[1], local[2]]);
            return;
        }
        let at = |i: usize| self.points[corners[i] as usize];
        let (d02, d13) = (sub(at(0), at(2)), sub(at(1), at(3)));
        if dot(d02, d02) <= dot(d13, d13) {
            out.extend([
                [local[0], local[1], local[2]],
                [local[0], local[2], local[3]],
            ]);
        } else {
            out.extend([
                [local[0], local[1], local[3]],
                [local[1], local[2], local[3]],
            ]);
        }
    }
}

/// Cut a flattened chart across its length until no piece is longer than
/// `longest`, so one long strip does not limit how large every chart can be
/// packed. Pieces of a flat chart are flat already and keep its UVs.
pub(super) fn shorten(topo: &Topology, chart: Chart, longest: f64) -> Vec<Chart> {
    let mut out = Vec::new();
    let mut stack = vec![chart];
    while let Some(chart) = stack.pop() {
        let (axis, length) = super::pack::long_axis(&chart.flat.uvs);
        if length <= longest || chart.polys.len() < 2 {
            out.push(chart);
            continue;
        }
        let local: HashMap<u32, u32> = chart
            .verts
            .iter()
            .enumerate()
            .map(|(i, &v)| (v, i as u32))
            .collect();
        let along = |p: u32| {
            let corners = topo.corners(p as usize);
            corners
                .iter()
                .map(|v| {
                    let uv = chart.flat.uvs[local[v] as usize];
                    uv[0] * axis[0] + uv[1] * axis[1]
                })
                .sum::<f64>()
                / corners.len() as f64
        };
        let (low, high) = chart
            .polys
            .iter()
            .map(|&p| along(p))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), a| {
                (l.min(a), h.max(a))
            });
        let middle = 0.5 * (low + high);
        let (first, second): (Vec<u32>, Vec<u32>) =
            chart.polys.iter().partition(|&&p| along(p) < middle);
        if first.is_empty() || second.is_empty() {
            out.push(chart);
            continue;
        }
        for half in [first, second] {
            // A cut across a curved chart can leave a half in several pieces.
            let inside: std::collections::HashSet<u32> = half.iter().copied().collect();
            let mut seen = std::collections::HashSet::new();
            for &seed in &half {
                if !seen.insert(seed) {
                    continue;
                }
                let mut piece = vec![seed];
                let mut next = 0;
                while next < piece.len() {
                    for &q in topo.links(piece[next] as usize) {
                        if q != NONE && inside.contains(&q) && seen.insert(q) {
                            piece.push(q);
                        }
                    }
                    next += 1;
                }
                let mut verts = Vec::new();
                let mut index: HashMap<u32, u32> = HashMap::new();
                let mut triangles = Vec::new();
                for &p in &piece {
                    let mut corners = [0_u32; 4];
                    for (c, &v) in corners.iter_mut().zip(topo.corners(p as usize)) {
                        *c = *index.entry(v).or_insert_with(|| {
                            verts.push(v);
                            verts.len() as u32 - 1
                        });
                    }
                    topo.triangulate(p as usize, corners, &mut triangles);
                }
                let uvs = verts
                    .iter()
                    .map(|v| chart.flat.uvs[local[v] as usize])
                    .collect();
                let area = piece.iter().map(|&p| topo.area[p as usize]).sum();
                stack.push(Chart {
                    polys: piece,
                    verts,
                    triangles,
                    flat: Flat {
                        uvs,
                        stretch: chart.flat.stretch,
                        folded: false,
                        area,
                        fill: chart.flat.fill,
                    },
                });
            }
        }
    }
    out
}

/// A chart and its flattening.
pub(super) struct Chart {
    pub(super) polys: Vec<u32>,
    /// Welded vertex of each of the chart's own vertices.
    pub(super) verts: Vec<u32>,
    /// The chart's polygons split into triangles of its own vertices.
    pub(super) triangles: Vec<[u32; 3]>,
    pub(super) flat: Flat,
}

#[derive(Clone, Copy)]
enum Limit {
    /// Faces within this cosine of the chart's average direction.
    Angle(f64),
    /// Any faces, nearest first, up to this many.
    Count(usize),
}

/// A polygon waiting to join a chart; the lowest key joins first.
struct Candidate {
    key: f64,
    poly: u32,
}

impl PartialEq for Candidate {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == CmpOrdering::Equal
    }
}
impl Eq for Candidate {}
impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}
impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        other
            .key
            .total_cmp(&self.key)
            .then(other.poly.cmp(&self.poly))
    }
}

/// Two charts that may merge, longest shared border first.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Pair {
    shared: u32,
    a: u32,
    b: u32,
    versions: (u32, u32),
}

struct Segmenter<'a> {
    topo: &'a Topology,
    /// Chart of each polygon, or `FREE` / `OUTSIDE`.
    owner: Vec<u32>,
    /// The chart being grown that holds each vertex.
    stamp: Vec<u32>,
    next: u32,
    /// Scratch marks for polygons and vertices, valid while equal to `token`.
    marks: Vec<u32>,
    vertex_marks: Vec<u32>,
    local: Vec<u32>,
    /// A vertex's index in the other chart of a merge.
    other: Vec<u32>,
    token: u32,
    /// Largest angle to a neighbour, as 1 − cos; charts start in flat areas.
    roughness: Vec<f64>,
}

impl<'a> Segmenter<'a> {
    fn new(topo: &'a Topology) -> Self {
        let roughness = (0..topo.len())
            .map(|p| {
                topo.links(p)
                    .iter()
                    .filter(|&&q| q != NONE)
                    .map(|&q| 1. - dot(topo.normal[p], topo.normal[q as usize]))
                    .fold(0., f64::max)
            })
            .collect();
        Self {
            topo,
            owner: vec![OUTSIDE; topo.len()],
            stamp: vec![NONE; topo.points.len()],
            next: 0,
            marks: vec![0; topo.len()],
            vertex_marks: vec![0; topo.points.len()],
            local: vec![0; topo.points.len()],
            other: vec![0; topo.points.len()],
            token: 0,
            roughness,
        }
    }

    fn release(&mut self, polys: &[u32]) {
        for &p in polys {
            self.owner[p as usize] = FREE;
        }
    }

    fn deviation(&self, p: usize, direction: P3) -> f64 {
        if self.topo.area[p] <= 0. {
            return 0.;
        }
        1. - dot(self.topo.normal[p], normalize(direction))
    }

    /// Share of `p`'s sides not yet joined to chart `id`.
    fn open(&self, p: usize, id: u32) -> f64 {
        let links = self.topo.links(p);
        let joined = links
            .iter()
            .filter(|&&q| q != NONE && self.owner[q as usize] == id)
            .count();
        (links.len() - joined) as f64 / links.len() as f64
    }

    /// Whether chart `id` stays a disc with `p` added: `p` must meet it along
    /// one unbroken run of edges, and touch it nowhere else.
    fn stays_disc(&self, p: usize, id: u32) -> bool {
        let links = self.topo.links(p);
        let corners = self.topo.corners(p);
        let n = links.len();
        let joined: Vec<bool> = links
            .iter()
            .map(|&q| q != NONE && self.owner[q as usize] == id)
            .collect();
        let count = joined.iter().filter(|&&j| j).count();
        if count == 0 || count == n {
            return false;
        }
        let Some(start) = (0..n).find(|&i| !joined[i] && joined[(i + 1) % n]) else {
            return false;
        };
        let first = (start + 1) % n;
        if (0..count).any(|k| !joined[(first + k) % n]) {
            return false;
        }
        // The run covers corners first ..= first + count; the rest must be new.
        (count + 1..n).all(|k| self.stamp[corners[(first + k) % n] as usize] != id)
    }

    fn take(&mut self, p: usize, id: u32, polys: &mut Vec<u32>, direction: &mut P3) {
        self.owner[p] = id;
        for &v in self.topo.corners(p) {
            self.stamp[v as usize] = id;
        }
        let (n, a) = (self.topo.normal[p], self.topo.area[p]);
        *direction = [
            direction[0] + n[0] * a,
            direction[1] + n[1] * a,
            direction[2] + n[2] * a,
        ];
        polys.push(p as u32);
    }

    fn key(&self, p: usize, id: u32, limit: Limit, direction: P3, order: &mut f64) -> f64 {
        match limit {
            // Prefer faces that fill in the chart's outline, so charts stay round.
            Limit::Angle(cos) => self.deviation(p, direction) + 0.2 * (1. - cos) * self.open(p, id),
            Limit::Count(_) => {
                *order += 1.;
                *order
            }
        }
    }

    fn grow(&mut self, seed: u32, limit: Limit) -> Vec<u32> {
        let id = self.next;
        self.next += 1;
        let topo = self.topo;
        let (mut polys, mut direction) = (Vec::new(), [0.; 3]);
        let mut heap = BinaryHeap::new();
        let mut order = 0.;
        let mut joined = Some(seed as usize);
        self.take(seed as usize, id, &mut polys, &mut direction);
        loop {
            if let Some(p) = joined.take() {
                for &q in topo.links(p) {
                    if q != NONE && self.owner[q as usize] == FREE {
                        let key = self.key(q as usize, id, limit, direction, &mut order);
                        heap.push(Candidate { key, poly: q });
                    }
                }
            }
            let Some(Candidate { key, poly }) = heap.pop() else {
                break;
            };
            let p = poly as usize;
            if self.owner[p] != FREE {
                continue;
            }
            match limit {
                Limit::Count(cap) => {
                    if polys.len() >= cap {
                        break;
                    }
                }
                Limit::Angle(cos) => {
                    let notch = self.open(p, id) <= 0.5;
                    let slack = (1. - cos) * if notch { NOTCH } else { 1. };
                    if self.deviation(p, direction) > slack {
                        continue;
                    }
                    // The chart turned or grew since this was queued.
                    let now = self.key(p, id, limit, direction, &mut order);
                    if now > key + 1e-12 {
                        heap.push(Candidate { key: now, poly });
                        continue;
                    }
                }
            }
            if self.stays_disc(p, id) {
                self.take(p, id, &mut polys, &mut direction);
                joined = Some(p);
            }
        }
        polys
    }

    /// Charts over the free polygons of `subset`, flattest seeds first.
    fn grow_all(&mut self, subset: &[u32], limit: Limit) -> Vec<Vec<u32>> {
        let mut seeds = subset.to_vec();
        seeds.sort_by(|&a, &b| {
            let (a, b) = (a as usize, b as usize);
            self.roughness[a]
                .total_cmp(&self.roughness[b])
                .then(self.topo.area[b].total_cmp(&self.topo.area[a]))
                .then(a.cmp(&b))
        });
        let mut charts = Vec::new();
        for seed in seeds {
            if self.owner[seed as usize] == FREE {
                charts.push(self.grow(seed, limit));
            }
        }
        charts
    }

    /// Split free `polys` in two discs or more: half grown from the polygon
    /// farthest from the first, the rest grown from what remains.
    fn halve(&mut self, polys: &[u32]) -> Vec<Vec<u32>> {
        self.token += 1;
        let token = self.token;
        let mut queue = std::collections::VecDeque::from([polys[0]]);
        self.marks[polys[0] as usize] = token;
        let mut far = polys[0];
        while let Some(p) = queue.pop_front() {
            far = p;
            for &q in self.topo.links(p as usize) {
                if q != NONE && self.owner[q as usize] == FREE && self.marks[q as usize] != token {
                    self.marks[q as usize] = token;
                    queue.push_back(q);
                }
            }
        }
        let mut parts = vec![self.grow(far, Limit::Count((polys.len() / 2).max(1)))];
        let rest: Vec<u32> = polys
            .iter()
            .copied()
            .filter(|&p| self.owner[p as usize] == FREE)
            .collect();
        parts.extend(self.grow_all(&rest, Limit::Count(usize::MAX)));
        parts
    }

    /// The polygons as a patch with its own vertex numbering, and the welded
    /// vertex of each of its vertices.
    fn patch(&mut self, polys: &[u32]) -> (Patch, Vec<u32>) {
        let topo = self.topo;
        self.token += 1;
        let token = self.token;
        for &p in polys {
            self.marks[p as usize] = token;
        }
        let mut verts = Vec::new();
        let mut triangles = Vec::with_capacity(polys.len() * 2);
        let mut boundary = Vec::new();
        let mut normal = [0.; 3];
        for &p in polys {
            let p = p as usize;
            let mut local = [0_u32; 4];
            for (l, &v) in local.iter_mut().zip(topo.corners(p)) {
                let v = v as usize;
                if self.vertex_marks[v] != token {
                    self.vertex_marks[v] = token;
                    self.local[v] = verts.len() as u32;
                    verts.push(v as u32);
                }
                *l = self.local[v];
            }
            topo.triangulate(p, local, &mut triangles);
            let n = topo.corners(p).len();
            for (i, &q) in topo.links(p).iter().enumerate() {
                if q == NONE || self.marks[q as usize] != token {
                    boundary.push([local[i], local[(i + 1) % n]]);
                }
            }
            let (m, a) = (topo.normal[p], topo.area[p]);
            normal = [
                normal[0] + m[0] * a,
                normal[1] + m[1] * a,
                normal[2] + m[2] * a,
            ];
        }
        let points = verts.iter().map(|&v| topo.points[v as usize]).collect();
        (
            Patch {
                points,
                triangles,
                boundary,
                normal,
            },
            verts,
        )
    }

    /// Edges of chart `index` on its boundary.
    fn boundary_edges(&self, polys: &[u32], index: u32) -> u32 {
        polys
            .iter()
            .flat_map(|&p| self.topo.links(p as usize))
            .filter(|&&q| q == NONE || self.owner[q as usize] != index)
            .count() as u32
    }

    /// Edges each neighbouring chart shares with chart `index`.
    fn neighbours(&self, polys: &[u32], index: u32) -> HashMap<u32, u32> {
        let mut shared = HashMap::new();
        for &p in polys {
            for &q in self.topo.links(p as usize) {
                if q != NONE {
                    let other = self.owner[q as usize];
                    if other != index && other < OUTSIDE {
                        *shared.entry(other).or_insert(0) += 1;
                    }
                }
            }
        }
        shared
    }

    /// A start for flattening `first` and `second` together as the patch
    /// over `verts`: `first` as it lies, `second` turned onto it where they
    /// meet. Merged charts are close to this already.
    fn joined(&mut self, first: &Chart, second: &Chart, verts: &[u32]) -> Option<Vec<P2>> {
        self.token += 1;
        let token = self.token;
        for (j, &v) in second.verts.iter().enumerate() {
            self.vertex_marks[v as usize] = token;
            self.other[v as usize] = j as u32;
        }
        let pairs: Vec<(P2, P2)> = first
            .verts
            .iter()
            .enumerate()
            .filter(|&(_, &v)| self.vertex_marks[v as usize] == token)
            .map(|(i, &v)| {
                (
                    second.flat.uvs[self.other[v as usize] as usize],
                    first.flat.uvs[i],
                )
            })
            .collect();
        let n = pairs.len() as f64;
        let mean = |pick: fn(&(P2, P2)) -> P2| {
            pairs
                .iter()
                .map(pick)
                .fold([0.; 2], |m, p| [m[0] + p[0] / n, m[1] + p[1] / n])
        };
        let (from, to) = (mean(|p| p.0), mean(|p| p.1));
        // Least squares similarity, as a complex factor s: to = s * from.
        let (mut re, mut im, mut norm) = (0., 0., 0.);
        for (b, a) in &pairs {
            let (b, a) = (
                [b[0] - from[0], b[1] - from[1]],
                [a[0] - to[0], a[1] - to[1]],
            );
            re += a[0] * b[0] + a[1] * b[1];
            im += a[1] * b[0] - a[0] * b[1];
            norm += b[0] * b[0] + b[1] * b[1];
        }
        let (re, im) = if norm > 0. {
            (re / norm, im / norm)
        } else {
            (1., 0.)
        };
        verts
            .iter()
            .enumerate()
            .map(|(k, &v)| match first.verts.get(k) {
                Some(&own) => (own == v).then_some(first.flat.uvs[k]),
                None => {
                    let b = second.flat.uvs[self.other[v as usize] as usize];
                    let b = [b[0] - from[0], b[1] - from[1]];
                    Some([re * b[0] - im * b[1] + to[0], im * b[0] + re * b[1] + to[1]])
                }
            })
            .collect()
    }

    /// Merge neighbouring charts whose union still flattens cleanly, longest
    /// shared border first, trying several disjoint pairs at once.
    fn merge(&mut self, charts: &mut [Option<Chart>], control: &Control) -> Result<(), Failure> {
        let count = charts.len();
        let mut boundary: Vec<u32> = (0..count)
            .map(|i| {
                let polys = &charts[i].as_ref().expect("all charts present").polys;
                self.boundary_edges(polys, i as u32)
            })
            .collect();
        let mut versions = vec![0_u32; count];
        let mut heap = BinaryHeap::new();
        for (a, chart) in charts.iter().enumerate() {
            let polys = &chart.as_ref().expect("all charts present").polys;
            for (b, shared) in self.neighbours(polys, a as u32) {
                if (a as u32) < b {
                    heap.push(Pair {
                        shared,
                        a: a as u32,
                        b,
                        versions: (0, 0),
                    });
                }
            }
        }
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let budget = 4 * count + 64;
        let mut attempts = 0;
        let mut busy = vec![false; count];
        while attempts < budget && !heap.is_empty() {
            let mut batch = Vec::new();
            let mut deferred = Vec::new();
            let mut looked = 0;
            while batch.len() < 2 * threads && looked < 16 * threads {
                let Some(pair) = heap.pop() else {
                    break;
                };
                looked += 1;
                let (a, b) = (pair.a as usize, pair.b as usize);
                if versions[a] != pair.versions.0 || versions[b] != pair.versions.1 {
                    continue;
                }
                if busy[a] || busy[b] {
                    deferred.push(pair);
                    continue;
                }
                let (Some(first), Some(second)) = (&charts[a], &charts[b]) else {
                    continue;
                };
                let e = pair.shared;
                // Sharing every boundary edge would close the surface up.
                if e >= boundary[a] || e >= boundary[b] {
                    continue;
                }
                if first.polys.len() + second.polys.len() > MERGE_LIMIT {
                    continue;
                }
                // Two discs glued along one unbroken run make a disc: that run
                // has one more vertex than edges, and they share nothing else.
                self.token += 1;
                let token = self.token;
                for &v in &first.verts {
                    self.vertex_marks[v as usize] = token;
                }
                let common = second
                    .verts
                    .iter()
                    .filter(|&&v| self.vertex_marks[v as usize] == token)
                    .count();
                if common != e as usize + 1 {
                    continue;
                }
                let union: Vec<u32> = first.polys.iter().chain(&second.polys).copied().collect();
                let (patch, verts) = self.patch(&union);
                let start = self.joined(first, second, &verts);
                busy[a] = true;
                busy[b] = true;
                batch.push((a, b, e, union, patch, verts, start));
            }
            heap.extend(deferred);
            if batch.is_empty() {
                continue;
            }
            attempts += batch.len();
            let jobs: Vec<(&Patch, Option<&Vec<P2>>)> = batch
                .iter()
                .map(|item| (&item.4, item.6.as_ref()))
                .collect();
            let flats = flatten_all(&jobs, control)?;
            for ((a, b, e, union, patch, verts, _), flat) in batch.into_iter().zip(flats) {
                busy[a] = false;
                busy[b] = false;
                let Some(flat) = flat else {
                    continue;
                };
                if flat.folded || flat.stretch > MERGE_STRETCH || flat.fill < MIN_FILL {
                    continue;
                }
                let second = charts[b].take().expect("merged charts are present");
                for &p in &second.polys {
                    self.owner[p as usize] = a as u32;
                }
                boundary[a] = boundary[a] + boundary[b] - 2 * e;
                versions[a] += 1;
                versions[b] += 1;
                for (other, shared) in self.neighbours(&union, a as u32) {
                    let (x, y) = (a.min(other as usize), a.max(other as usize));
                    heap.push(Pair {
                        shared,
                        a: x as u32,
                        b: y as u32,
                        versions: (versions[x], versions[y]),
                    });
                }
                charts[a] = Some(Chart {
                    polys: union,
                    verts,
                    triangles: patch.triangles,
                    flat,
                });
            }
            control.report(
                0.55 + 0.25 * (attempts as f32 / budget as f32).min(1.),
                "Merging charts",
            );
        }
        Ok(())
    }
}

/// Flatten every patch, largest first, on all cores, each from its start
/// when it has one.
fn flatten_all(
    jobs: &[(&Patch, Option<&Vec<P2>>)],
    control: &Control,
) -> Result<Vec<Option<Flat>>, Failure> {
    let mut order: Vec<usize> = (0..jobs.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(jobs[i].0.triangles.len()));
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<Flat>>> = Mutex::new((0..jobs.len()).map(|_| None).collect());
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(order.len().max(1));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&i) = order.get(k) else {
                        break;
                    };
                    let (patch, start) = jobs[i];
                    let flat = flatten::flatten_from(patch, start.cloned(), control.cancel);
                    if let Ok(mut results) = results.lock() {
                        results[i] = flat;
                    }
                }
            });
        }
    });
    control.check()?;
    Ok(results.into_inner().unwrap_or_default())
}

/// Cut the mesh into charts and flatten each one.
pub(super) fn segment(
    topo: &Topology,
    params: &Params,
    control: &Control,
) -> Result<Vec<Chart>, Failure> {
    let mut s = Segmenter::new(topo);
    let all: Vec<u32> = (0..topo.len() as u32)
        .filter(|&p| !topo.degenerate[p as usize])
        .collect();
    s.release(&all);
    control.report(0.08, "Finding charts");
    let angle = f64::from(params.chart_angle);
    let mut pending: Vec<(Vec<u32>, f64)> = s
        .grow_all(&all, Limit::Angle(angle.to_radians().cos()))
        .into_iter()
        .map(|polys| (polys, angle))
        .collect();
    let mut charts = Vec::new();
    let mut settled = 0;
    while !pending.is_empty() {
        control.check()?;
        let patches: Vec<(Patch, Vec<u32>)> =
            pending.iter().map(|(polys, _)| s.patch(polys)).collect();
        let jobs: Vec<(&Patch, Option<&Vec<P2>>)> =
            patches.iter().map(|(patch, _)| (patch, None)).collect();
        let flats = flatten_all(&jobs, control)?;
        let mut next = Vec::new();
        for (((polys, angle), (patch, verts)), flat) in pending.into_iter().zip(patches).zip(flats)
        {
            let flattens = flat
                .as_ref()
                .is_some_and(|f| !f.folded && f.stretch <= MAX_STRETCH);
            let hollow = flat.as_ref().is_some_and(|f| f.fill < MIN_FILL);
            if (flattens && !hollow) || polys.len() == 1 {
                let flat = flat
                    .filter(|f| !f.folded)
                    .unwrap_or_else(|| flatten::project(&patch));
                settled += polys.len();
                charts.push(Chart {
                    polys,
                    verts,
                    triangles: patch.triangles,
                    flat,
                });
                continue;
            }
            // Grow it again more tightly, or halve it when that changes nothing
            // or the chart is only hollow: a tighter ring is still a ring.
            s.release(&polys);
            let tighter = if flattens { angle } else { angle * 0.6 };
            let mut parts = if !flattens && tighter >= 3. {
                s.grow_all(&polys, Limit::Angle(tighter.to_radians().cos()))
            } else {
                Vec::new()
            };
            if parts.len() <= 1 {
                s.release(&polys);
                parts = s.halve(&polys);
            }
            next.extend(parts.into_iter().map(|part| (part, tighter)));
        }
        pending = next;
        control.report(
            0.1 + 0.45 * settled as f32 / all.len().max(1) as f32,
            "Flattening charts",
        );
    }
    for (index, chart) in charts.iter().enumerate() {
        for &p in &chart.polys {
            s.owner[p as usize] = index as u32;
        }
    }
    let mut charts: Vec<Option<Chart>> = charts.into_iter().map(Some).collect();
    s.merge(&mut charts, control)?;
    Ok(charts.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::auto_uv::unwrap::tests::{mesh_of, params};
    use crate::plugins::retopology::remesh::tests::{cube, torus, uv_sphere};
    use std::sync::atomic::AtomicBool;

    fn charts(mesh: &Mesh, params: &Params) -> Vec<Chart> {
        let topo = Topology::new(mesh, params);
        let cancel = AtomicBool::new(false);
        segment(&topo, params, &Control::quiet(&cancel)).unwrap()
    }

    /// Euler characteristic of a chart's polygons: 1 for a disc.
    fn euler(topo: &Topology, chart: &Chart) -> i64 {
        let mut edges = std::collections::HashSet::new();
        for &p in &chart.polys {
            let c = topo.corners(p as usize);
            for i in 0..c.len() {
                let (a, b) = (c[i], c[(i + 1) % c.len()]);
                edges.insert((a.min(b), a.max(b)));
            }
        }
        chart.verts.len() as i64 - edges.len() as i64 + chart.polys.len() as i64
    }

    #[test]
    fn a_cube_unfolds_into_its_six_faces() {
        let mesh = mesh_of(&cube(4));
        let params = params();
        let charts = charts(&mesh, &params);
        assert_eq!(charts.len(), 6);
        let topo = Topology::new(&mesh, &params);
        for chart in &charts {
            assert_eq!(chart.polys.len(), 16);
            assert!(chart.flat.stretch < 1.001 && !chart.flat.folded);
            assert_eq!(euler(&topo, chart), 1);
        }
    }

    #[test]
    fn closed_curved_surfaces_become_discs_with_little_stretch() {
        for (name, triangles) in [
            ("sphere", uv_sphere(24, 48, 1.)),
            ("torus", torus(1., 0.35, 48, 24)),
        ] {
            let mesh = mesh_of(&triangles);
            let params = params();
            let topo = Topology::new(&mesh, &params);
            let charts = charts(&mesh, &params);
            assert!(
                charts.len() > 1,
                "{name}: one chart cannot hold a closed surface"
            );
            assert!(charts.len() < 60, "{name}: {} charts", charts.len());
            let taken: usize = charts.iter().map(|c| c.polys.len()).sum();
            assert_eq!(
                taken,
                (0..topo.len()).filter(|&p| !topo.degenerate[p]).count()
            );
            for chart in &charts {
                assert_eq!(euler(&topo, chart), 1, "{name}");
                assert!(!chart.flat.folded, "{name}");
                assert!(
                    chart.flat.stretch <= MAX_STRETCH,
                    "{name}: {}",
                    chart.flat.stretch
                );
            }
        }
    }

    #[test]
    fn material_borders_and_existing_seams_are_cut() {
        // A flat strip of quads: one chart, unless its materials or UVs differ.
        let mut strip = String::new();
        for i in 0..=8 {
            strip += &format!("v {i} 0 0\nv {i} 1 0\n");
        }
        for i in 0..8 {
            let a = 2 * i + 1;
            strip += &format!("f {a} {} {} {}\n", a + 2, a + 3, a + 1);
        }
        let doc = crate::document::Document::obj(&strip, "Strip".into()).unwrap();
        let mut mesh = mesh_of(&doc.triangles);
        assert_eq!(charts(&mesh, &params()).len(), 1);
        for polygon in &mut mesh.polygons[4..] {
            polygon.material = 1;
        }
        assert_eq!(charts(&mesh, &params()).len(), 2);
        for polygon in &mut mesh.polygons {
            polygon.material = 0;
        }
        for polygon in &mut mesh.polygons[..2] {
            for corner in &mut polygon.corners {
                corner.uv[0] += 5.;
            }
        }
        assert_eq!(charts(&mesh, &params()).len(), 1);
        let keep = Params {
            keep_seams: true,
            ..params()
        };
        assert_eq!(charts(&mesh, &keep).len(), 2);
    }
}
