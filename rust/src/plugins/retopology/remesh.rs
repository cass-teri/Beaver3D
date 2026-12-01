//! Feature-preserving remeshing into triangles or all quads, with edge loops
//! that follow the shape, curvature-adaptive density and mirror symmetry.
//!
//! The triangle stage follows Botsch & Kobbelt, "A Remeshing Approach to
//! Multiresolution Modeling" (2004): split long edges, collapse short ones,
//! flip toward regular valence, relax tangentially and project back onto the
//! source. Open borders, non-manifold edges, material borders, UV seams and
//! (optionally) sharp creases are constrained feature lines: their vertices
//! only slide along the original line, and line corners never move.
//!
//! Edge lengths follow a sizing field. With adaptive density it comes from the
//! surface's principal curvatures, measured on the work mesh itself and
//! refined over rounds, so small curved details get smaller faces; the field
//! is normalised so the face count still meets the target.
//!
//! Quads with guided flow follow "Instant Field-Aligned Meshes" (see
//! `field.rs`): on a dense isotropic mesh, a cross field aligned to feature
//! lines and principal curvature and a position field are solved. Edges whose
//! ends share a lattice point collapse, flips turn the rest toward lattice
//! steps, and triangle pairs that form one lattice square become quads.
//! Without guided flow, triangles are greedily paired into well-shaped quads.
//! Either way one Catmull–Clark style topological split then turns every
//! remaining triangle and quad into quads, followed by further relaxation.
//!
//! With symmetry the model is cut at its mirror plane, one half is rebuilt and
//! mirrored, and the mirrored half is fitted to the real surface on its side.
//!
//! Each pass rebuilds adjacency and edits faces in an independent set (a
//! vertex changed by one edit is locked until the next pass), which keeps the
//! bookkeeping simple and the result manifold wherever the source was.

use super::field::{self, Pin};
use super::spatial::{
    P, SegmentTree, SurfaceHit, TriangleTree, add, cross, dot, length, length2, normalize, scale,
    sub, wide,
};
pub(crate) use super::symmetry::Plane;
use crate::document::Triangle;
pub(crate) use crate::rebuilt::{Binding, Corner, Mesh, Polygon};
use std::collections::{BinaryHeap, HashMap};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};

/// Multiply-rotate hash for integer keys (vertex pairs, quantized points).
/// The default SipHash dominates welding and feature lookups on dense meshes.
#[derive(Clone, Copy, Default)]
struct FastHash(u64);

impl Hasher for FastHash {
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.write_u64(u64::from_le_bytes(word));
        }
    }
    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    fn write_u32(&mut self, value: u32) {
        self.write_u64(u64::from(value));
    }
    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHash>>;

const DEAD: u32 = u32::MAX;
/// Final quads per coarse triangle: most triangles pair into quads (4 children
/// per pair), a few stay triangles (3 children each).
const QUADS_PER_TRIANGLE: f64 = 2.1;
/// Coarse-scale turning angle above which a feature line keeps a fixed corner.
const CORNER_COS: f64 = 0.766; // 40 degrees
/// Edges are split above this multiple of the local target length...
const HIGH: f64 = 4. / 3.;
/// ...and collapsed below this one.
const LOW: f64 = 0.8;
/// Near-equilateral triangles per unit area at unit edge length.
const TRIANGLE_DENSITY: f64 = 2.309_401_076_758_503; // 4 / sqrt(3)
/// Strength of the pull toward principal curvature at full edge flow,
/// relative to all of a vertex's neighbours together.
const GUIDE_STRENGTH: f64 = 0.7;
/// Largest ratio between the biggest and smallest faces' edge lengths at full
/// adaptivity.
const ADAPTIVE_RANGE: f64 = 6.;
/// How fast the target edge length may grow per unit of distance.
const GRADATION: f64 = 0.3;
/// Curvature times edge length below which a surface counts as flat.
const FLAT: f64 = 0.03;
/// Guided extraction falls back to plain pairing when fewer of its faces than
/// this come from whole lattice squares.
const GUIDED_MINIMUM: f64 = 0.35;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Params {
    pub(crate) target_faces: usize,
    pub(crate) quads: bool,
    /// Dihedral angle in degrees above which an edge is a sharp crease.
    pub(crate) sharp_angle: Option<f32>,
    pub(crate) keep_uv_seams: bool,
    pub(crate) iterations: usize,
    /// Tangential relaxation step, 0 to 1.
    pub(crate) smoothing: f32,
    /// Quads only: guide edge loops with a cross field aligned to borders and
    /// creases, pulled toward principal curvature with this strength (0 to 1).
    /// `None` pairs triangles into quads without a field.
    pub(crate) flow: Option<f32>,
    /// How much face size follows curvature, 0 (uniform) to 1.
    pub(crate) adaptivity: f32,
    /// Candidate mirror planes; the one the model is most symmetric about is
    /// used. Empty for no symmetry.
    pub(crate) symmetry: Vec<Plane>,
}

#[derive(Debug)]
pub(crate) enum Failure {
    Cancelled,
    Invalid(String),
}

pub(crate) struct Control<'a> {
    pub(crate) cancel: &'a AtomicBool,
    pub(crate) progress: &'a (dyn Fn(f32, &str) + Sync),
}

impl Control<'_> {
    fn step(&self, fraction: f64, label: &str) -> Result<(), Failure> {
        if self.cancelled() {
            return Err(Failure::Cancelled);
        }
        (self.progress)(fraction.clamp(0., 1.) as f32, label);
        Ok(())
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// Maps a sub-task's progress (0 to 1) into part of the whole.
#[derive(Clone, Copy)]
struct Span(f64, f64);

impl Span {
    fn at(self, fraction: f64) -> f64 {
        self.0 + (self.1 - self.0) * fraction.clamp(0., 1.)
    }
}

pub(crate) struct Remeshed {
    pub(crate) mesh: Mesh,
    /// The mirror plane used and how far the model is from symmetric about it,
    /// as a fraction of its size.
    pub(crate) mirror: Option<(Plane, f64)>,
    /// Quads followed a guiding field (false if guided flow was off or fell
    /// back to plain pairing).
    pub(crate) guided: bool,
    /// Sharp edges were ignored because the surface is too noisy for them.
    pub(crate) noisy: bool,
}

fn key(a: u32, b: u32) -> u64 {
    let (x, y) = if a < b { (a, b) } else { (b, a) };
    (u64::from(x) << 32) | u64::from(y)
}

fn ends(key: u64) -> (u32, u32) {
    ((key >> 32) as u32, key as u32)
}

fn third(face: [u32; 3], a: u32, b: u32) -> u32 {
    face.into_iter().find(|&v| v != a && v != b).unwrap_or(DEAD)
}

fn face_area_vector(pos: &[P], face: &[u32]) -> P {
    // Newell normal: twice the area vector for triangles and planar quads.
    let mut n = [0.; 3];
    for i in 0..face.len() {
        let a = pos[face[i] as usize];
        let b = pos[face[(i + 1) % face.len()] as usize];
        n = add(n, cross(a, b));
    }
    scale(n, 0.5)
}

struct UnionFind(Vec<u32>);

impl UnionFind {
    fn new(n: usize) -> Self {
        Self((0..n as u32).collect())
    }
    fn find(&mut self, mut x: u32) -> u32 {
        while self.0[x as usize] != x {
            let parent = self.0[x as usize];
            self.0[x as usize] = self.0[parent as usize];
            x = parent;
        }
        x
    }
    fn union(&mut self, a: u32, b: u32) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.0[a.max(b) as usize] = a.min(b);
        }
    }
}

/// The original surface, split into patches bounded by feature lines.
struct Source {
    patches: Vec<TriangleTree>,
    /// One tree per feature chain (a run of feature edges between corners).
    chains: Vec<SegmentTree>,
}

impl Source {
    fn surface(&self, patch: u32, p: P) -> Option<SurfaceHit> {
        self.patches.get(patch as usize)?.closest(p)
    }
    fn project(&self, patch: u32, p: P) -> P {
        self.surface(patch, p).map_or(p, |hit| hit.point)
    }
    fn project_chain(&self, chain: u32, p: P) -> P {
        self.chains
            .get(chain as usize)
            .and_then(|tree| tree.closest(p))
            .unwrap_or(p)
    }
}

/// A lattice per work vertex while guided quads are extracted.
struct Lattice {
    fields: field::Fields,
    normal: Vec<P>,
    spacing: Vec<f64>,
}

/// Working triangle mesh. Dead faces are `[DEAD; 3]` until compaction.
struct Work {
    pos: Vec<P>,
    corner: Vec<bool>,
    faces: Vec<[u32; 3]>,
    patch: Vec<u32>,
    /// Constrained edges and the feature chain each belongs to.
    features: FastMap<u64, u32>,
    /// Target edge length at each vertex.
    size: Vec<f64>,
    lattice: Option<Lattice>,
}

/// Vertex-to-face lists, valid for every vertex not locked in the current pass.
struct Adjacency {
    start: Vec<u32>,
    faces: Vec<u32>,
}

impl Adjacency {
    fn new<const N: usize>(vertices: usize, faces: &[[u32; N]]) -> Self {
        let mut start = vec![0_u32; vertices + 1];
        for face in faces {
            if face[0] != DEAD {
                for &v in face {
                    start[v as usize + 1] += 1;
                }
            }
        }
        for i in 0..vertices {
            start[i + 1] += start[i];
        }
        let mut cursor = start.clone();
        let mut list = vec![0_u32; start[vertices] as usize];
        for (f, face) in faces.iter().enumerate() {
            if face[0] != DEAD {
                for &v in face {
                    list[cursor[v as usize] as usize] = f as u32;
                    cursor[v as usize] += 1;
                }
            }
        }
        Self { start, faces: list }
    }

    fn of(&self, v: u32) -> &[u32] {
        let v = v as usize;
        if v + 1 >= self.start.len() {
            return &[];
        }
        &self.faces[self.start[v] as usize..self.start[v + 1] as usize]
    }
}

/// How a collapse pass picks edges.
#[derive(Clone, Copy)]
enum Shrink<'a> {
    /// Edges shorter than the local target length.
    Short,
    /// Edges whose ends share a lattice point; survivors move onto it.
    Lattice(&'a Source),
    /// Edges far shorter than a lattice step: slivers left where a region is
    /// not a whole number of steps wide.
    Sliver(&'a Source),
}

/// Lattice edges shorter than this fraction of a step are slivers.
const SLIVER: f64 = 0.4;

/// Lattice-step cost of an edge: unit steps are best, then diagonals.
fn step_cost(d: [i32; 2]) -> i32 {
    let (x, y) = (d[0].abs(), d[1].abs());
    x + y + if x > 1 || y > 1 { 2 } else { 0 }
}

impl Work {
    fn ring(&self, adj: &Adjacency, v: u32, out: &mut Vec<u32>) {
        out.clear();
        for &f in adj.of(v) {
            let face = self.faces[f as usize];
            if face[0] == DEAD || !face.contains(&v) {
                continue;
            }
            for u in face {
                if u != v && !out.contains(&u) {
                    out.push(u);
                }
            }
        }
    }

    fn edge_faces(&self, adj: &Adjacency, a: u32, b: u32, out: &mut Vec<u32>) {
        out.clear();
        for &f in adj.of(a) {
            let face = self.faces[f as usize];
            if face[0] != DEAD && face.contains(&a) && face.contains(&b) && !out.contains(&f) {
                out.push(f);
            }
        }
    }

    fn feature_degree(&self, v: u32, ring: &[u32]) -> usize {
        ring.iter()
            .filter(|&&u| self.features.contains_key(&key(v, u)))
            .count()
    }

    /// Unique edges with the number of faces using each.
    fn edges(&self) -> Vec<(u64, u32)> {
        let mut keys: Vec<u64> = self
            .faces
            .iter()
            .filter(|face| face[0] != DEAD)
            .flat_map(|f| (0..3).map(move |i| key(f[i], f[(i + 1) % 3])))
            .collect();
        keys.sort_unstable();
        let mut out: Vec<(u64, u32)> = Vec::with_capacity(keys.len() / 2 + 1);
        for k in keys {
            match out.last_mut() {
                Some(last) if last.0 == k => last.1 += 1,
                _ => out.push((k, 1)),
            }
        }
        out
    }

    fn length2(&self, k: u64) -> f64 {
        let (a, b) = ends(k);
        length2(sub(self.pos[a as usize], self.pos[b as usize]))
    }

    /// Target length of the edge between `a` and `b`.
    fn edge_size(&self, a: u32, b: u32) -> f64 {
        0.5 * (self.size[a as usize] + self.size[b as usize])
    }

    fn offset(&self, a: u32, b: u32) -> [i32; 2] {
        match &self.lattice {
            Some(l) => field::offset(
                &l.fields, &self.pos, &l.normal, &l.spacing, a as usize, b as usize,
            ),
            None => [9, 9],
        }
    }

    fn compact(&mut self) {
        let mut map = vec![DEAD; self.pos.len()];
        let mut next = 0_u32;
        let mut faces = Vec::with_capacity(self.faces.len());
        let mut patch = Vec::with_capacity(self.faces.len());
        for (f, face) in self.faces.iter().enumerate() {
            if face[0] == DEAD {
                continue;
            }
            faces.push(face.map(|v| {
                if map[v as usize] == DEAD {
                    map[v as usize] = next;
                    next += 1;
                }
                map[v as usize]
            }));
            patch.push(self.patch[f]);
        }
        let reorder = |values: &[P]| -> Vec<P> {
            let mut out = vec![[0.; 3]; next as usize];
            for (old, &new) in map.iter().enumerate() {
                if new != DEAD {
                    out[new as usize] = values[old];
                }
            }
            out
        };
        let mut corner = vec![false; next as usize];
        let mut size = vec![0.; next as usize];
        for (old, &new) in map.iter().enumerate() {
            if new != DEAD {
                corner[new as usize] = self.corner[old];
                size[new as usize] = self.size[old];
            }
        }
        if let Some(lattice) = &mut self.lattice {
            lattice.fields.q = reorder(&lattice.fields.q);
            lattice.fields.o = reorder(&lattice.fields.o);
            lattice.normal = reorder(&lattice.normal);
            let mut spacing = vec![0.; next as usize];
            for (old, &new) in map.iter().enumerate() {
                if new != DEAD {
                    spacing[new as usize] = lattice.spacing[old];
                }
            }
            lattice.spacing = spacing;
        }
        self.features = self
            .features
            .iter()
            .filter_map(|(&k, &chain)| {
                let (a, b) = ends(k);
                let (a, b) = (map[a as usize], map[b as usize]);
                (a != DEAD && b != DEAD).then(|| (key(a, b), chain))
            })
            .collect();
        self.pos = reorder(&self.pos);
        self.corner = corner;
        self.size = size;
        self.faces = faces;
        self.patch = patch;
    }

    /// Split long edges at their midpoint, or with `lattice`, edges spanning
    /// two lattice steps at the lattice point between them.
    fn split_pass(&mut self, source: &Source, lattice: bool) -> usize {
        let mut candidates: Vec<(f64, u64)> = self
            .faces
            .iter()
            .filter(|face| face[0] != DEAD)
            .flat_map(|f| (0..3).map(move |i| key(f[i], f[(i + 1) % 3])))
            .filter_map(|k| {
                let (a, b) = ends(k);
                if lattice {
                    let d = self.offset(a, b);
                    let (x, y) = (d[0].abs(), d[1].abs());
                    return (x.max(y) == 2 && x.min(y) == 0).then(|| (self.length2(k), k));
                }
                let limit = HIGH * self.edge_size(a, b);
                let ratio = self.length2(k) / (limit * limit);
                (ratio > 1.).then_some((ratio, k))
            })
            .collect();
        if candidates.is_empty() {
            return 0;
        }
        candidates.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        candidates.dedup_by_key(|c| c.1);
        let adj = Adjacency::new(self.pos.len(), &self.faces);
        let mut locked = vec![false; self.pos.len()];
        let mut ef = Vec::new();
        let mut count = 0;
        for (_, k) in candidates {
            let (a, b) = ends(k);
            if locked[a as usize] || locked[b as usize] {
                continue;
            }
            self.edge_faces(&adj, a, b, &mut ef);
            if ef.is_empty()
                || ef
                    .iter()
                    .any(|&f| locked[third(self.faces[f as usize], a, b) as usize])
            {
                continue;
            }
            let (ia, ib) = (a as usize, b as usize);
            let mid = match &self.lattice {
                Some(l) if lattice => scale(add(l.fields.o[ia], l.fields.o[ib]), 0.5),
                _ => scale(add(self.pos[ia], self.pos[ib]), 0.5),
            };
            let chain = self.features.get(&k).copied();
            let projected = match chain {
                Some(chain) => source.project_chain(chain, mid),
                None => source.project(self.patch[ef[0] as usize], mid),
            };
            // A lattice point can lie off the edge: each new face, the old one
            // with an end of the edge moved there, must not fold over.
            let folds = ef.iter().any(|&f| {
                let face = self.faces[f as usize];
                let p = face.map(|v| self.pos[v as usize]);
                let normal = |p: [P; 3]| cross(sub(p[1], p[0]), sub(p[2], p[0]));
                (0..3).filter(|&i| face[i] == a || face[i] == b).any(|i| {
                    let mut moved = p;
                    moved[i] = projected;
                    dot(normal(moved), normal(p)) <= 0.
                })
            });
            if folds {
                continue;
            }
            let m = self.pos.len() as u32;
            self.pos.push(projected);
            self.corner.push(false);
            self.size.push(self.edge_size(a, b));
            if let Some(l) = &mut self.lattice {
                let normal = normalize(add(l.normal[ia], l.normal[ib]));
                let q = l.fields.q[ia];
                let q = normalize(sub(q, scale(normal, dot(normal, q))));
                l.fields.q.push(q);
                l.fields.o.push(mid);
                l.normal.push(normal);
                l.spacing.push(0.5 * (l.spacing[ia] + l.spacing[ib]));
            }
            for &f in &ef {
                let face = self.faces[f as usize];
                let i = (0..3)
                    .find(|&i| {
                        let (p, q) = (face[i], face[(i + 1) % 3]);
                        (p == a && q == b) || (p == b && q == a)
                    })
                    .unwrap();
                let (p, q, o) = (face[i], face[(i + 1) % 3], face[(i + 2) % 3]);
                self.faces[f as usize] = [p, m, o];
                self.faces.push([m, q, o]);
                self.patch.push(self.patch[f as usize]);
                locked[o as usize] = true;
            }
            if let Some(chain) = chain {
                self.features.remove(&k);
                self.features.insert(key(a, m), chain);
                self.features.insert(key(m, b), chain);
            }
            locked[a as usize] = true;
            locked[b as usize] = true;
            count += 1;
        }
        self.compact();
        count
    }

    fn collapse_pass(&mut self, mode: Shrink<'_>) -> usize {
        let adj = Adjacency::new(self.pos.len(), &self.faces);
        let mut candidates: Vec<(f64, u64)> = match mode {
            Shrink::Short => self
                .edges()
                .into_iter()
                .filter_map(|(k, _)| {
                    let (a, b) = ends(k);
                    let limit = LOW * self.edge_size(a, b);
                    let ratio = self.length2(k) / (limit * limit);
                    (ratio < 1.).then_some((ratio, k))
                })
                .collect(),
            Shrink::Lattice(_) => self
                .edges()
                .into_iter()
                .filter(|&(k, _)| {
                    let (a, b) = ends(k);
                    self.offset(a, b) == [0, 0]
                })
                .map(|(k, _)| (self.length2(k), k))
                .collect(),
            Shrink::Sliver(_) => {
                let spacing = &self.lattice.as_ref().unwrap().spacing;
                self.edges()
                    .into_iter()
                    .filter_map(|(k, _)| {
                        let (a, b) = ends(k);
                        let limit = SLIVER * spacing[a as usize].min(spacing[b as usize]);
                        let d = self.length2(k);
                        (d < limit * limit).then_some((d, k))
                    })
                    .collect()
            }
        };
        candidates.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut locked = vec![false; self.pos.len()];
        let (mut ring_a, mut ring_b, mut ef) = (Vec::new(), Vec::new(), Vec::new());
        let mut count = 0;
        'edges: for (_, k) in candidates {
            let (a, b) = ends(k);
            if locked[a as usize] || locked[b as usize] {
                continue;
            }
            self.edge_faces(&adj, a, b, &mut ef);
            if ef.is_empty() || ef.len() > 2 {
                continue;
            }
            self.ring(&adj, a, &mut ring_a);
            self.ring(&adj, b, &mut ring_b);
            let feature = self.features.get(&k).copied();
            let removable = |v: u32, ring: &[u32]| {
                let degree = self.feature_degree(v, ring);
                !self.corner[v as usize] && (degree == 0 || (feature.is_some() && degree == 2))
            };
            let (pa, pb) = (self.pos[a as usize], self.pos[b as usize]);
            let (keep, remove, target) = match (removable(a, &ring_a), removable(b, &ring_b)) {
                (true, true) => {
                    let target = match mode {
                        Shrink::Short => scale(add(pa, pb), 0.5),
                        Shrink::Sliver(source) => {
                            let point = scale(add(pa, pb), 0.5);
                            match feature {
                                Some(chain) => source.project_chain(chain, point),
                                None => source.project(self.patch[ef[0] as usize], point),
                            }
                        }
                        Shrink::Lattice(source) => {
                            let o = &self.lattice.as_ref().unwrap().fields.o;
                            let point = scale(add(o[a as usize], o[b as usize]), 0.5);
                            match feature {
                                Some(chain) => source.project_chain(chain, point),
                                None => source.project(self.patch[ef[0] as usize], point),
                            }
                        }
                    };
                    (a, b, target)
                }
                (false, true) => (a, b, pa),
                (true, false) => (b, a, pb),
                (false, false) => continue,
            };
            // Link condition: the endpoints may only share the vertices opposite the edge.
            let opposite: Vec<u32> = ef
                .iter()
                .map(|&f| third(self.faces[f as usize], a, b))
                .collect();
            if opposite.len() == 2 && opposite[0] == opposite[1] {
                continue;
            }
            let common = ring_a.iter().filter(|v| ring_b.contains(v)).count();
            if common != opposite.len() {
                continue;
            }
            let local = |u: u32| match (mode, &self.lattice) {
                // Room for a lattice diagonal stretched by a merged sliver.
                (Shrink::Lattice(_) | Shrink::Sliver(_), Some(l)) => {
                    2.2 * 0.5 * (l.spacing[keep as usize] + l.spacing[u as usize])
                }
                _ => HIGH * self.edge_size(keep, u),
            };
            for &u in ring_a.iter().chain(&ring_b) {
                if u != a && u != b && length2(sub(target, self.pos[u as usize])) > local(u).powi(2)
                {
                    continue 'edges;
                }
            }
            let tiny = 1e-14 * local(keep).powi(4);
            let normal = |p: [P; 3]| cross(sub(p[1], p[0]), sub(p[2], p[0]));
            let around = adj
                .of(a)
                .iter()
                .chain(adj.of(b))
                .map(|&f| self.faces[f as usize])
                .filter(|face| face[0] != DEAD && (face.contains(&a) || face.contains(&b)))
                .fold([0.; 3], |sum, face| {
                    add(sum, normalize(normal(face.map(|v| self.pos[v as usize]))))
                });
            // Surviving faces must not fold over or degenerate. Each collapse
            // may turn a face a little, so also hold it to the surface around
            // the edge, or faces turned by earlier collapses fold over.
            let mut kept_faces: Vec<[u32; 3]> = Vec::new();
            let mut moved_faces: Vec<[u32; 3]> = Vec::new();
            for &f in adj.of(a).iter().chain(adj.of(b)) {
                let face = self.faces[f as usize];
                if face[0] == DEAD || ef.contains(&f) || !(face.contains(&a) || face.contains(&b)) {
                    continue;
                }
                let before = normal(face.map(|v| self.pos[v as usize]));
                let after = normal(face.map(|v| {
                    if v == a || v == b {
                        target
                    } else {
                        self.pos[v as usize]
                    }
                }));
                if length2(after) <= tiny
                    || dot(normalize(after), normalize(before)) < 0.2
                    || dot(after, around) <= 0.
                {
                    continue 'edges;
                }
                let mut sorted = face.map(|v| if v == remove { keep } else { v });
                sorted.sort_unstable();
                if face.contains(&remove) {
                    if moved_faces.contains(&sorted) {
                        continue 'edges;
                    }
                    moved_faces.push(sorted);
                } else if !kept_faces.contains(&sorted) {
                    kept_faces.push(sorted);
                }
            }
            if moved_faces.iter().any(|f| kept_faces.contains(f)) {
                continue;
            }
            if matches!(mode, Shrink::Short) && target != self.pos[keep as usize] {
                self.size[keep as usize] = self.edge_size(a, b);
            }
            self.pos[keep as usize] = target;
            for &f in &ef {
                self.faces[f as usize] = [DEAD; 3];
            }
            for &f in adj.of(remove) {
                let face = &mut self.faces[f as usize];
                if face[0] != DEAD {
                    for v in face.iter_mut() {
                        if *v == remove {
                            *v = keep;
                        }
                    }
                }
            }
            if feature.is_some() {
                self.features.remove(&k);
            }
            let removed_ring = if remove == a { &ring_a } else { &ring_b };
            for &u in removed_ring {
                if u != keep
                    && let Some(chain) = self.features.remove(&key(remove, u))
                {
                    self.features.insert(key(keep, u), chain);
                }
            }
            locked[keep as usize] = true;
            locked[remove as usize] = true;
            count += 1;
        }
        self.compact();
        count
    }

    /// Flip edges between two faces of one patch. `gain` scores a flip of
    /// edge `a`–`b` to `c`–`d` (positive is better) or rejects it.
    fn flip_pass(&mut self, gain: impl Fn(&Self, [u32; 4], &[i32]) -> Option<i32>) -> usize {
        let adj = Adjacency::new(self.pos.len(), &self.faces);
        let edges = self.edges();
        let mut valence = vec![0_i32; self.pos.len()];
        let mut boundary = vec![false; self.pos.len()];
        for &(k, faces) in &edges {
            let (a, b) = ends(k);
            valence[a as usize] += 1;
            valence[b as usize] += 1;
            if faces == 1 {
                boundary[a as usize] = true;
                boundary[b as usize] = true;
            }
        }
        let mut locked = vec![false; self.pos.len()];
        let (mut ef, mut ring) = (Vec::new(), Vec::new());
        let mut count = 0;
        for (k, faces) in edges {
            if faces != 2 || self.features.contains_key(&k) {
                continue;
            }
            let (mut a, mut b) = ends(k);
            if locked[a as usize] || locked[b as usize] {
                continue;
            }
            self.edge_faces(&adj, a, b, &mut ef);
            if ef.len() != 2 || self.patch[ef[0] as usize] != self.patch[ef[1] as usize] {
                continue;
            }
            let directed = |face: [u32; 3], from: u32, to: u32| {
                (0..3).any(|i| face[i] == from && face[(i + 1) % 3] == to)
            };
            let (mut f1, mut f2) = (ef[0], ef[1]);
            if !directed(self.faces[f1 as usize], a, b) {
                std::mem::swap(&mut f1, &mut f2);
            }
            if !directed(self.faces[f1 as usize], a, b) {
                std::mem::swap(&mut a, &mut b);
            }
            if !directed(self.faces[f1 as usize], a, b) || !directed(self.faces[f2 as usize], b, a)
            {
                continue;
            }
            let c = third(self.faces[f1 as usize], a, b);
            let d = third(self.faces[f2 as usize], a, b);
            if c == d || locked[c as usize] || locked[d as usize] {
                continue;
            }
            let floor = |v: u32| if boundary[v as usize] { 2 } else { 3 };
            if valence[a as usize] - 1 < floor(a) || valence[b as usize] - 1 < floor(b) {
                continue;
            }
            let delta = [
                valence[a as usize] - if boundary[a as usize] { 4 } else { 6 },
                valence[b as usize] - if boundary[b as usize] { 4 } else { 6 },
                valence[c as usize] - if boundary[c as usize] { 4 } else { 6 },
                valence[d as usize] - if boundary[d as usize] { 4 } else { 6 },
            ];
            if gain(self, [a, b, c, d], &delta).is_none_or(|g| g <= 0) {
                continue;
            }
            self.ring(&adj, c, &mut ring);
            if ring.contains(&d) {
                continue;
            }
            let p = |v: u32| self.pos[v as usize];
            let normal = |x: u32, y: u32, z: u32| cross(sub(p(y), p(x)), sub(p(z), p(x)));
            let average = add(normalize(normal(a, b, c)), normalize(normal(b, a, d)));
            let (n1, n2) = (normal(a, d, c), normal(d, b, c));
            let tiny = 1e-14 * self.length2(k).powi(2);
            if length2(n1) <= tiny
                || length2(n2) <= tiny
                || dot(n1, average) <= 0.
                || dot(n2, average) <= 0.
                || dot(normalize(n1), normalize(n2)) < 0.5
            {
                continue;
            }
            self.faces[f1 as usize] = [a, d, c];
            self.faces[f2 as usize] = [d, b, c];
            valence[a as usize] -= 1;
            valence[b as usize] -= 1;
            valence[c as usize] += 1;
            valence[d as usize] += 1;
            for v in [a, b, c, d] {
                locked[v as usize] = true;
            }
            count += 1;
        }
        count
    }

    /// Flip toward regular valence (6 inside, 4 on borders).
    fn valence_flips(&mut self) -> usize {
        self.flip_pass(|_, _, delta| {
            let before: i32 = delta.iter().map(|d| d * d).sum();
            let after = (delta[0] - 1).pow(2)
                + (delta[1] - 1).pow(2)
                + (delta[2] + 1).pow(2)
                + (delta[3] + 1).pow(2);
            Some(before - after)
        })
    }

    /// Flip toward edges that are single lattice steps or square diagonals.
    fn lattice_flips(&mut self) -> usize {
        self.flip_pass(|work, [a, b, c, d], _| {
            Some(step_cost(work.offset(a, b)) - step_cost(work.offset(c, d)))
        })
    }

    /// Move vertices onto their lattice points where no face folds over.
    fn snap_to_lattice(&mut self, source: &Source) {
        let Some(lattice) = &self.lattice else {
            return;
        };
        let adj = Adjacency::new(self.pos.len(), &self.faces);
        let mut chain_of = vec![None; self.pos.len()];
        let mut degree = vec![0_u8; self.pos.len()];
        for (&k, &chain) in &self.features {
            let (a, b) = ends(k);
            for v in [a, b] {
                degree[v as usize] = degree[v as usize].saturating_add(1);
                chain_of[v as usize] = Some(chain);
            }
        }
        let targets: Vec<Option<P>> = (0..self.pos.len())
            .map(|v| {
                if self.corner[v] || adj.of(v as u32).is_empty() {
                    return None;
                }
                let o = lattice.fields.o[v];
                Some(match (degree[v], chain_of[v]) {
                    (0, _) => {
                        let f = adj.of(v as u32)[0];
                        source.project(self.patch[f as usize], o)
                    }
                    (2, Some(chain)) => source.project_chain(chain, o),
                    _ => return None,
                })
            })
            .collect();
        for (v, target) in targets.into_iter().enumerate() {
            let Some(target) = target else { continue };
            let limit = 0.5 * lattice.spacing[v];
            if length2(sub(target, self.pos[v])) > limit * limit {
                continue;
            }
            let ok = adj.of(v as u32).iter().all(|&f| {
                let face = self.faces[f as usize];
                if face[0] == DEAD {
                    return true;
                }
                let p = face.map(|u| self.pos[u as usize]);
                let moved = face.map(|u| {
                    if u as usize == v {
                        target
                    } else {
                        self.pos[u as usize]
                    }
                });
                let before = cross(sub(p[1], p[0]), sub(p[2], p[0]));
                let after = cross(sub(moved[1], moved[0]), sub(moved[2], moved[0]));
                // Each move of a face's corners turns it a little; together
                // they can fold it over, so it must also face the surface's way.
                length2(after) > 1e-12 * length2(before)
                    && dot(normalize(after), normalize(before)) > 0.3
                    && dot(after, lattice.normal[v]) > 0.
            });
            if ok {
                self.pos[v] = target;
            }
        }
    }
}

/// One-ring neighbours and normals of a polygon mesh.
struct Rings {
    start: Vec<u32>,
    list: Vec<u32>,
    normal: Vec<P>,
    area: Vec<f64>,
    patch: Vec<u32>,
}

impl Rings {
    fn new<const N: usize>(pos: &[P], faces: &[[u32; N]], patch: &[u32]) -> Self {
        let n = pos.len();
        let mut normal = vec![[0.; 3]; n];
        let mut area = vec![0.; n];
        let mut vertex_patch = vec![DEAD; n];
        let mut count = vec![0_u32; n + 1];
        for (f, face) in faces.iter().enumerate() {
            let vector = face_area_vector(pos, face);
            let share = length(vector) / N as f64;
            for &v in face {
                let v = v as usize;
                normal[v] = add(normal[v], vector);
                area[v] += share;
                vertex_patch[v] = patch[f];
                count[v + 1] += 2;
            }
        }
        for i in 0..n {
            count[i + 1] += count[i];
        }
        let mut cursor = count.clone();
        let mut raw = vec![0_u32; count[n] as usize];
        for face in faces {
            for i in 0..N {
                let (u, v) = (face[i], face[(i + 1) % N]);
                raw[cursor[u as usize] as usize] = v;
                cursor[u as usize] += 1;
                raw[cursor[v as usize] as usize] = u;
                cursor[v as usize] += 1;
            }
        }
        let mut start = vec![0_u32; n + 1];
        let mut list = Vec::with_capacity(raw.len() / 2);
        for v in 0..n {
            let mut ring = raw[count[v] as usize..count[v + 1] as usize].to_vec();
            ring.sort_unstable();
            ring.dedup();
            list.extend(ring);
            start[v + 1] = list.len() as u32;
        }
        Self {
            start,
            list,
            normal,
            area,
            patch: vertex_patch,
        }
    }

    fn of(&self, v: usize) -> &[u32] {
        &self.list[self.start[v] as usize..self.start[v + 1] as usize]
    }

    fn graph(&self) -> field::Graph {
        field::Graph {
            start: self.start.clone(),
            list: self.list.clone(),
        }
    }
}

fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().min(16))
}

/// Tangential relaxation followed by projection onto the source. Neighbours
/// weigh by the inverse of their target edge length, so spacing follows the
/// sizing field.
fn relax(
    pos: &mut [P],
    size: &[f64],
    corner: &[bool],
    features: &FastMap<u64, u32>,
    rings: &Rings,
    source: &Source,
    lambda: f64,
) {
    let old = pos.to_vec();
    let chunk = pos.len().div_ceil(threads()).max(1);
    std::thread::scope(|scope| {
        for (index, part) in pos.chunks_mut(chunk).enumerate() {
            let old = &old;
            scope.spawn(move || {
                for (offset, out) in part.iter_mut().enumerate() {
                    let v = index * chunk + offset;
                    let ring = rings.of(v);
                    if corner[v] || ring.is_empty() {
                        continue;
                    }
                    let p = old[v];
                    let weight = |u: u32| 2. / (size[v] + size[u as usize]).max(1e-300);
                    let mut feature = [DEAD; 2];
                    let mut degree = 0;
                    let mut chain = DEAD;
                    for &u in ring {
                        if let Some(&c) = features.get(&key(v as u32, u)) {
                            if degree < 2 {
                                feature[degree] = u;
                            }
                            degree += 1;
                            chain = c;
                        }
                    }
                    *out = match degree {
                        0 => {
                            let (sum, total) = ring.iter().fold(([0.; 3], 0.), |(s, t), &u| {
                                let w = weight(u);
                                (add(s, scale(old[u as usize], w)), t + w)
                            });
                            let centroid = scale(sum, 1. / total);
                            let n = normalize(rings.normal[v]);
                            let d = sub(centroid, p);
                            let tangent = sub(d, scale(n, dot(n, d)));
                            source.project(rings.patch[v], add(p, scale(tangent, lambda)))
                        }
                        2 => {
                            let (w0, w1) = (weight(feature[0]), weight(feature[1]));
                            let mid = scale(
                                add(
                                    scale(old[feature[0] as usize], w0),
                                    scale(old[feature[1] as usize], w1),
                                ),
                                1. / (w0 + w1),
                            );
                            source.project_chain(chain, add(p, scale(sub(mid, p), lambda)))
                        }
                        _ => p,
                    };
                }
            });
        }
    });
}

/// UV keys of a source corner, rounded so float noise does not split seams.
fn uv_key(t: &Triangle, corner: usize) -> [i64; 4] {
    let q = |v: f32| (f64::from(v) * 1e5).round() as i64;
    let uv1 = t.uv1.map_or([i64::MIN; 2], |uv| uv[corner].map(q));
    [q(t.uv[corner][0]), q(t.uv[corner][1]), uv1[0], uv1[1]]
}

/// Whether two faces sharing a vertex disagree on its UVs.
fn uv_differs(t: &Triangle, tf: [u32; 3], u: &Triangle, uf: [u32; 3], v: u32) -> bool {
    match (
        tf.iter().position(|&x| x == v),
        uf.iter().position(|&x| x == v),
    ) {
        (Some(i), Some(j)) => uv_key(t, i) != uv_key(u, j),
        _ => true,
    }
}

/// The source as a connected surface: coincident corners welded together.
struct Welded {
    pos: Vec<P>,
    faces: Vec<[u32; 3]>,
    /// Source triangle of each face.
    origin: Vec<u32>,
    area: f64,
}

fn weld(triangles: &[Triangle]) -> Result<Welded, Failure> {
    // Weld corners that coincide to within a millionth of the model size, so
    // triangle soups and trigonometric round-off become a connected surface.
    let finite = |t: &&Triangle| t.positions.iter().flatten().all(|v| v.is_finite());
    let (low, high) = triangles
        .iter()
        .filter(finite)
        .flat_map(|t| t.positions)
        .fold(
            ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]),
            |(low, high), p| {
                (
                    std::array::from_fn(|i| low[i].min(f64::from(p[i]))),
                    std::array::from_fn(|i| high[i].max(f64::from(p[i]))),
                )
            },
        );
    let tolerance = (length(sub(high, low)) * 1e-6).max(1e-30);
    let mut ids: FastMap<[i64; 3], u32> =
        FastMap::with_capacity_and_hasher(triangles.len(), Default::default());
    let mut pos: Vec<P> = Vec::new();
    let mut faces: Vec<[u32; 3]> = Vec::new();
    let mut origin: Vec<u32> = Vec::new();
    for (index, triangle) in triangles.iter().enumerate() {
        if !finite(&triangle) {
            continue;
        }
        let face = triangle.positions.map(|p| {
            *ids.entry(p.map(|v| (f64::from(v) / tolerance).round() as i64))
                .or_insert_with(|| {
                    pos.push(wide(p));
                    (pos.len() - 1) as u32
                })
        });
        if face[0] == face[1] || face[1] == face[2] || face[0] == face[2] {
            continue;
        }
        if length2(face_area_vector(&pos, &face)) <= 0. {
            continue;
        }
        faces.push(face);
        origin.push(index as u32);
    }
    if faces.is_empty() {
        return Err(Failure::Invalid(
            "The model has no surface triangles to retopologize.".into(),
        ));
    }
    let area: f64 = faces
        .iter()
        .map(|f| length(face_area_vector(&pos, f)))
        .sum();
    if !(area.is_finite() && area > 0.) {
        return Err(Failure::Invalid(
            "The model has no measurable surface area.".into(),
        ));
    }
    Ok(Welded {
        pos,
        faces,
        origin,
        area,
    })
}

/// Patches of the welded surface bounded by feature lines, and those lines.
struct Classified {
    patch: Vec<u32>,
    patches: usize,
    feature_edges: Vec<u64>,
    /// Creases branched like surface noise and were ignored.
    noisy: bool,
}

/// Seam state of an edge between two faces.
#[derive(Clone, Copy)]
enum Seam {
    No,
    Yes,
    /// UVs differ at this end only: a seam unless the end is a singularity.
    AtEnd(u32),
}

/// Patches and feature lines of the welded source. Creases (edges sharper
/// than the crease angle) only count where they form lines at least
/// `min_crease` long, so surface noise does not become a web of features.
/// If more than `max_branches` crease points still join three or more
/// lines, the creases are noise (a scan or a rough sculpt) and are ignored.
fn classify(
    triangles: &[Triangle],
    welded: &Welded,
    params: &Params,
    min_crease: f64,
    max_branches: usize,
) -> Classified {
    let Welded {
        pos, faces, origin, ..
    } = welded;
    // Classify edges: anything that must survive becomes a feature line.
    let normals: Vec<P> = faces
        .iter()
        .map(|f| normalize(face_area_vector(pos, f)))
        .collect();
    let sharp = params
        .sharp_angle
        .map(|degrees| f64::from(degrees).to_radians().cos());
    let mut corners: Vec<(u64, u32)> = faces
        .iter()
        .enumerate()
        .flat_map(|(f, face)| {
            (0..3).map(move |i| (key(face[i], face[(i + 1) % 3]), (f * 3 + i) as u32))
        })
        .collect();
    corners.sort_unstable();
    let mut patches = UnionFind::new(faces.len());
    let mut feature_edges: Vec<u64> = Vec::new();
    // Edges whose UVs differ at one end only: a seam, unless that end is a
    // mapping singularity such as a sphere pole (decided below).
    let mut one_sided: Vec<(u64, u32, u32, u32)> = Vec::new();
    let mut creases: Vec<(u64, u32, u32, Seam)> = Vec::new();
    let mut noisy = false;
    for group in corners.chunk_by(|a, b| a.0 == b.0) {
        let k = group[0].0;
        if group.len() != 2 {
            feature_edges.push(k);
            continue;
        }
        let (f, i) = ((group[0].1 / 3) as usize, (group[0].1 % 3) as usize);
        let (g, j) = ((group[1].1 / 3) as usize, (group[1].1 % 3) as usize);
        let (t, u) = (
            &triangles[origin[f] as usize],
            &triangles[origin[g] as usize],
        );
        let (a, b) = ends(k);
        if faces[f][i] == faces[g][j] || t.material != u.material {
            feature_edges.push(k);
            continue;
        }
        let seam = if params.keep_uv_seams {
            match [a, b].map(|v| uv_differs(t, faces[f], u, faces[g], v)) {
                [true, true] => Seam::Yes,
                [true, false] => Seam::AtEnd(a),
                [false, true] => Seam::AtEnd(b),
                [false, false] => Seam::No,
            }
        } else {
            Seam::No
        };
        if sharp.is_some_and(|cos| dot(normals[f], normals[g]) < cos) {
            creases.push((k, f as u32, g as u32, seam));
            continue;
        }
        match seam {
            Seam::Yes => feature_edges.push(k),
            Seam::AtEnd(v) => one_sided.push((k, f as u32, g as u32, v)),
            Seam::No => patches.union(f as u32, g as u32),
        }
    }
    // Keep crease lines that are long enough to show at the output scale.
    if !creases.is_empty() {
        let mut lines: FastMap<u32, u32> = FastMap::default();
        let mut parent: Vec<u32> = Vec::new();
        let mut index = |v: u32, parent: &mut Vec<u32>| {
            *lines.entry(v).or_insert_with(|| {
                parent.push(parent.len() as u32);
                (parent.len() - 1) as u32
            })
        };
        let ids: Vec<(u32, u32)> = creases
            .iter()
            .map(|&(k, ..)| {
                let (a, b) = ends(k);
                (index(a, &mut parent), index(b, &mut parent))
            })
            .collect();
        let mut lines = UnionFind(parent);
        for &(a, b) in &ids {
            lines.union(a, b);
        }
        let mut length: FastMap<u32, f64> = FastMap::default();
        for (&(k, ..), &(a, _)) in creases.iter().zip(&ids) {
            let (x, y) = ends(k);
            *length.entry(lines.find(a)).or_default() +=
                self::length(sub(pos[x as usize], pos[y as usize]));
        }
        let long: Vec<bool> = ids
            .iter()
            .map(|&(a, _)| length[&lines.find(a)] >= min_crease)
            .collect();
        let mut degree: FastMap<u32, u32> = FastMap::default();
        for (&(k, ..), _) in creases.iter().zip(&long).filter(|(_, l)| **l) {
            let (a, b) = ends(k);
            *degree.entry(a).or_default() += 1;
            *degree.entry(b).or_default() += 1;
        }
        let branches = degree.values().filter(|&&d| d > 2).count();
        noisy = branches > max_branches;
        for ((k, f, g, seam), long) in creases.into_iter().zip(long) {
            if long && !noisy {
                feature_edges.push(k);
                continue;
            }
            match seam {
                Seam::Yes => feature_edges.push(k),
                Seam::AtEnd(v) => one_sided.push((k, f, g, v)),
                Seam::No => patches.union(f, g),
            }
        }
    }
    drop(corners);
    if !one_sided.is_empty() {
        // A vertex is singular when every face around it has its own UV there.
        let mut wedges: FastMap<u32, Vec<[i64; 4]>> = one_sided
            .iter()
            .map(|&(_, _, _, v)| (v, Vec::new()))
            .collect();
        for (f, face) in faces.iter().enumerate() {
            for (i, v) in face.iter().enumerate() {
                if let Some(list) = wedges.get_mut(v) {
                    list.push(uv_key(&triangles[origin[f] as usize], i));
                }
            }
        }
        let singular: FastMap<u32, bool> = wedges
            .into_iter()
            .map(|(v, mut list)| {
                let faces = list.len();
                list.sort_unstable();
                list.dedup();
                (v, faces >= 3 && list.len() == faces)
            })
            .collect();
        for (k, f, g, v) in one_sided {
            if singular[&v] {
                patches.union(f, g);
            } else {
                feature_edges.push(k);
            }
        }
    }
    let mut patch_ids: HashMap<u32, u32> = HashMap::new();
    let patch: Vec<u32> = (0..faces.len() as u32)
        .map(|f| {
            let root = patches.find(f);
            let next = patch_ids.len() as u32;
            *patch_ids.entry(root).or_insert(next)
        })
        .collect();
    Classified {
        patch,
        patches: patch_ids.len(),
        feature_edges,
        noisy,
    }
}

fn patch_trees(
    triangles: &[Triangle],
    welded: &Welded,
    classified: &Classified,
) -> Vec<TriangleTree> {
    let mut per_patch: Vec<Vec<([[f32; 3]; 3], u32)>> = vec![Vec::new(); classified.patches];
    for (f, &p) in classified.patch.iter().enumerate() {
        let index = welded.origin[f];
        per_patch[p as usize].push((triangles[index as usize].positions, index));
    }
    per_patch.into_iter().map(TriangleTree::new).collect()
}

struct Prepared {
    work: Work,
    source: Source,
    area: f64,
    noisy: bool,
}

/// Weld and classify the source, and start the work mesh from it.
/// `corner_scale` gives, for the surface area, the edge length at which
/// feature line corners are judged.
fn prepare(
    triangles: &[Triangle],
    params: &Params,
    corner_scale: impl Fn(f64) -> f64,
) -> Result<Prepared, Failure> {
    let welded = weld(triangles)?;
    let corner_scale = corner_scale(welded.area);
    // A hard-surface model has a few crease junctions per part; noise has
    // them everywhere.
    let max_branches = 16 + params.target_faces / 20;
    let classified = classify(triangles, &welded, params, 1.5 * corner_scale, max_branches);
    let pos = &welded.pos;
    let feature_edges = &classified.feature_edges;

    // Feature graph: per-vertex feature neighbours.
    let mut degree = vec![0_u32; pos.len()];
    let mut neighbours = vec![[DEAD; 2]; pos.len()];
    for &k in feature_edges {
        let (a, b) = ends(k);
        for (v, other) in [(a, b), (b, a)] {
            if degree[v as usize] < 2 {
                neighbours[v as usize][degree[v as usize] as usize] = other;
            }
            degree[v as usize] += 1;
        }
    }
    // Walk a chain from `from` through `next` for `radius` of arc length, so
    // corners are judged at the output scale rather than on triangulation zigzag.
    // `None` means the walk closed a loop shorter than the radius.
    let walk = |from: u32, mut next: u32, radius: f64| -> Option<P> {
        let mut previous = from;
        let mut travelled = 0.;
        for _ in 0..4096 {
            if next == from {
                return None;
            }
            travelled += length(sub(pos[next as usize], pos[previous as usize]));
            if travelled >= radius || degree[next as usize] != 2 {
                break;
            }
            let [x, y] = neighbours[next as usize];
            let after = if x == previous { y } else { x };
            previous = next;
            next = after;
        }
        Some(pos[next as usize])
    };
    let corner: Vec<bool> = (0..pos.len())
        .map(|v| match degree[v] {
            0 => false,
            2 => {
                let [x, y] = neighbours[v];
                let p = pos[v];
                match (
                    walk(v as u32, x, 0.5 * corner_scale),
                    walk(v as u32, y, 0.5 * corner_scale),
                ) {
                    (Some(back), Some(ahead)) => {
                        dot(normalize(sub(p, back)), normalize(sub(ahead, p))) < CORNER_COS
                    }
                    _ => false,
                }
            }
            _ => true,
        })
        .collect();

    // Chains: runs of feature edges between corners (or closed loops).
    let mut chain_of: FastMap<u64, u32> =
        FastMap::with_capacity_and_hasher(feature_edges.len(), Default::default());
    let mut segments: Vec<Vec<([f32; 3], [f32; 3])>> = Vec::new();
    let mut by_vertex: FastMap<u32, Vec<u32>> = FastMap::default();
    for &k in feature_edges {
        let (a, b) = ends(k);
        by_vertex.entry(a).or_default().push(b);
        by_vertex.entry(b).or_default().push(a);
    }
    let narrow = |p: P| p.map(|v| v as f32);
    for &start in feature_edges {
        if chain_of.contains_key(&start) {
            continue;
        }
        let id = segments.len() as u32;
        let mut run = Vec::new();
        let mut stack = vec![start];
        while let Some(k) = stack.pop() {
            if chain_of.contains_key(&k) {
                continue;
            }
            chain_of.insert(k, id);
            let (a, b) = ends(k);
            run.push((narrow(pos[a as usize]), narrow(pos[b as usize])));
            for v in [a, b] {
                // Chains continue only through regular (non-corner) line vertices.
                if corner[v as usize] || degree[v as usize] != 2 {
                    continue;
                }
                for &u in &by_vertex[&v] {
                    let next = key(v, u);
                    if !chain_of.contains_key(&next) {
                        stack.push(next);
                    }
                }
            }
        }
        segments.push(run);
    }
    drop(by_vertex);

    let source = Source {
        patches: patch_trees(triangles, &welded, &classified),
        chains: segments.into_iter().map(SegmentTree::new).collect(),
    };
    let Welded {
        pos, faces, area, ..
    } = welded;
    let n = pos.len();
    Ok(Prepared {
        work: Work {
            pos,
            corner,
            faces,
            patch: classified.patch,
            features: chain_of,
            size: vec![0.; n],
            lattice: None,
        },
        source,
        area,
        noisy: classified.noisy,
    })
}

fn clone_work(work: &Work) -> Work {
    Work {
        pos: work.pos.clone(),
        corner: work.corner.clone(),
        faces: work.faces.clone(),
        patch: work.patch.clone(),
        features: work.features.clone(),
        size: work.size.clone(),
        lattice: None,
    }
}

/// Split and collapse until edge lengths match the sizing field.
fn resample(
    work: &mut Work,
    source: &Source,
    control: &Control<'_>,
    span: Span,
) -> Result<(), Failure> {
    let goal: f64 = target_count(work).max(4.);
    let initial = work.faces.len() as f64;
    let range = (initial / goal).ln().abs().max(1e-6);
    for pass in 0..200 {
        let faces = work.faces.len() as f64;
        let done = 1. - (faces / goal).ln().abs() / range;
        control.step(
            span.at(done),
            &format!("Resampling surface · {} faces", work.faces.len()),
        )?;
        let split = work.split_pass(source, false);
        control.step(span.at(done), "Resampling surface")?;
        let collapsed = work.collapse_pass(Shrink::Short);
        if split + collapsed == 0 || (pass > 100 && collapsed == 0) {
            break;
        }
    }
    Ok(())
}

/// Triangles the sizing field asks for, from the work mesh's own areas.
fn target_count(work: &Work) -> f64 {
    work.faces
        .iter()
        .map(|f| {
            let size = f.iter().map(|&v| work.size[v as usize]).sum::<f64>() / 3.;
            length(face_area_vector(&work.pos, f)) * TRIANGLE_DENSITY / size.max(1e-300).powi(2)
        })
        .sum()
}

/// Set target edge lengths from curvature measured on the work mesh, so the
/// mesh holds `budget` triangles. `adaptivity` (0 to 1) sets how strongly
/// size follows curvature; `base` is the uniform edge length for the budget.
fn adapt_sizes(work: &mut Work, adaptivity: f64, budget: f64, base: f64) {
    let rings = Rings::new(&work.pos, &work.faces, &work.patch);
    let normal: Vec<P> = rings.normal.iter().map(|&n| normalize(n)).collect();
    let graph = rings.graph();
    let features = &work.features;
    let mut trusted = vec![true; work.pos.len()];
    for &k in features.keys() {
        let (a, b) = ends(k);
        trusted[a as usize] = false;
        trusted[b as usize] = false;
    }
    let curvature = field::principal_curvature(
        &work.pos,
        &normal,
        &graph,
        |a, b| features.contains_key(&key(a as u32, b as u32)),
        &trusted,
        2,
    );
    let n = work.pos.len();
    // Relative size: curvature^(-adaptivity / 2) keeps the chord error even at
    // full adaptivity, bounded to a range around the median.
    let raw: Vec<f64> = curvature
        .iter()
        .map(|&(_, k1, k2)| {
            // Below a few degrees of turn per edge the surface counts as flat.
            let k = k1.abs().max(k2.abs()) * base;
            k.max(FLAT).powf(-0.5 * adaptivity)
        })
        .collect();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_unstable_by(|&a, &b| raw[a].total_cmp(&raw[b]));
    let total_area: f64 = rings.area.iter().sum();
    let mut acc = 0.;
    let mut median = 1.;
    for &v in &order {
        acc += rings.area[v];
        if acc >= 0.5 * total_area {
            median = raw[v];
            break;
        }
    }
    let range = (1. + (ADAPTIVE_RANGE - 1.) * adaptivity).sqrt();
    let relative: Vec<f64> = raw
        .iter()
        .map(|&r| (r / median).clamp(1. / range, range))
        .collect();
    let scale_for = |sizes: &dyn Fn(usize) -> f64| -> f64 {
        let demand: f64 = (0..n)
            .map(|v| rings.area[v] * TRIANGLE_DENSITY / sizes(v).powi(2))
            .sum();
        (demand / budget).sqrt()
    };
    let c = scale_for(&|v| relative[v]);
    let mut size: Vec<f64> = relative.iter().map(|r| r * c).collect();
    // Limit gradation: size may grow by GRADATION per unit of distance.
    let mut heap: BinaryHeap<(std::cmp::Reverse<u64>, u32)> = size
        .iter()
        .enumerate()
        .map(|(v, s)| (std::cmp::Reverse(s.to_bits()), v as u32))
        .collect();
    while let Some((std::cmp::Reverse(bits), v)) = heap.pop() {
        let s = f64::from_bits(bits);
        if s > size[v as usize] {
            continue;
        }
        for &u in rings.of(v as usize) {
            let limit = s + GRADATION * length(sub(work.pos[u as usize], work.pos[v as usize]));
            if limit < size[u as usize] {
                size[u as usize] = limit;
                heap.push((std::cmp::Reverse(limit.to_bits()), u));
            }
        }
    }
    let k = scale_for(&|v| size[v]);
    for s in &mut size {
        *s = (*s * k).clamp(base / range / range, base * range * range);
    }
    work.size = size;
}

/// The cross field over the dense work mesh, aligned to feature lines and
/// pulled toward principal curvature.
struct Guide {
    solver: field::Solver,
    normal: Vec<P>,
}

fn guide(work: &Work, flow: f64, control: &Control<'_>) -> Result<Guide, Failure> {
    let rings = Rings::new(&work.pos, &work.faces, &work.patch);
    let normal: Vec<P> = rings.normal.iter().map(|&n| normalize(n)).collect();
    let graph = rings.graph();
    let n = work.pos.len();
    let mut neighbours = vec![Vec::new(); n];
    for &k in work.features.keys() {
        let (a, b) = ends(k);
        neighbours[a as usize].push(b);
        neighbours[b as usize].push(a);
    }
    let pins: Vec<Pin> = (0..n)
        .map(|v| match neighbours[v].as_slice() {
            _ if work.corner[v] => Pin::Point,
            [] => Pin::Free,
            [a, b] => Pin::Line(normalize(sub(work.pos[*b as usize], work.pos[*a as usize]))),
            _ => Pin::Point,
        })
        .collect();
    let features = &work.features;
    let mut trusted = vec![true; work.pos.len()];
    for &k in features.keys() {
        let (a, b) = ends(k);
        trusted[a as usize] = false;
        trusted[b as usize] = false;
    }
    let curvature = field::principal_curvature(
        &work.pos,
        &normal,
        &graph,
        |a, b| features.contains_key(&key(a as u32, b as u32)),
        &trusted,
        2,
    );
    // Trust the principal direction where the surface bends clearly more one
    // way than the other at the scale of a face.
    let guide: Vec<(P, f64)> = curvature
        .iter()
        .enumerate()
        .map(|(v, &(dir, k1, k2))| {
            let confidence = ((k1 - k2).abs() * work.size[v] / 0.12).clamp(0., 1.);
            (dir, flow * GUIDE_STRENGTH * confidence)
        })
        .collect();
    let spacing: Vec<f64> = work.size.iter().map(|s| 2. * s).collect();
    let solver = field::Solver::new(
        &field::Input {
            pos: &work.pos,
            normal: &normal,
            area: &rings.area,
            graph: &graph,
            pins: &pins,
            guide: &guide,
            spacing: &spacing,
        },
        &|| control.cancelled(),
    )
    .ok_or(Failure::Cancelled)?;
    Ok(Guide { solver, normal })
}

/// Place a lattice at every vertex, `factor` times the nominal spacing.
fn place(
    work: &mut Work,
    guide: &Guide,
    factor: f64,
    control: &Control<'_>,
) -> Result<(), Failure> {
    let (fields, spacing) = guide
        .solver
        .positions(factor, &|| control.cancelled())
        .ok_or(Failure::Cancelled)?;
    work.lattice = Some(Lattice {
        fields,
        normal: guide.normal.clone(),
        spacing,
    });
    Ok(())
}

/// Turn the dense work mesh into one vertex per lattice point.
fn extract(
    work: &mut Work,
    source: &Source,
    control: &Control<'_>,
    span: Span,
) -> Result<(), Failure> {
    for round in 0..4 {
        let mut changed = 0;
        for pass in 0..40 {
            control.step(
                span.at((round as f64 + pass as f64 / 12.) / 4.),
                "Extracting edge loops",
            )?;
            let collapsed = work.collapse_pass(Shrink::Lattice(source));
            changed += collapsed;
            if collapsed == 0 {
                break;
            }
        }
        work.snap_to_lattice(source);
        // Fill lattice points the dense mesh missed, and close slivers.
        changed += work.split_pass(source, true);
        for _ in 0..10 {
            let merged = work.collapse_pass(Shrink::Sliver(source));
            changed += merged;
            if merged == 0 {
                break;
            }
        }
        for _ in 0..6 {
            if work.lattice_flips() == 0 {
                break;
            }
        }
        if changed == 0 {
            break;
        }
    }
    Ok(())
}

/// Pair triangles into quads, then split every polygon into quads. With a
/// lattice, pairs forming one lattice square go first. Returns the quads,
/// their patches and the share of faces that came from lattice squares.
fn quadrangulate(work: &mut Work, source: &Source) -> (Vec<[u32; 4]>, Vec<u32>, f64) {
    let adj = Adjacency::new(work.pos.len(), &work.faces);
    let mut ef = Vec::new();
    let mut candidates: Vec<(f64, u32, u32, [u32; 4])> = Vec::new();
    for (k, faces) in work.edges() {
        if faces != 2 || work.features.contains_key(&k) {
            continue;
        }
        let (a, b) = ends(k);
        work.edge_faces(&adj, a, b, &mut ef);
        if ef.len() != 2 || work.patch[ef[0] as usize] != work.patch[ef[1] as usize] {
            continue;
        }
        let directed = |face: [u32; 3], from: u32, to: u32| {
            (0..3).any(|i| face[i] == from && face[(i + 1) % 3] == to)
        };
        let (f1, f2) = if directed(work.faces[ef[0] as usize], a, b) {
            (ef[0], ef[1])
        } else {
            (ef[1], ef[0])
        };
        if !directed(work.faces[f1 as usize], a, b) || !directed(work.faces[f2 as usize], b, a) {
            continue;
        }
        let c = third(work.faces[f1 as usize], a, b);
        let d = third(work.faces[f2 as usize], a, b);
        let quad = [a, d, b, c];
        let p = quad.map(|v| work.pos[v as usize]);
        let n1 = normalize(cross(sub(p[2], p[0]), sub(p[3], p[0])));
        let n2 = normalize(cross(sub(p[1], p[0]), sub(p[2], p[0])));
        let planarity = dot(n1, n2);
        if planarity < 0.3 {
            continue;
        }
        let average = add(n1, n2);
        let mut quality: f64 = 1.;
        for i in 0..4 {
            let (prev, here, next) = (p[(i + 3) % 4], p[i], p[(i + 1) % 4]);
            let (u, w) = (normalize(sub(prev, here)), normalize(sub(next, here)));
            if dot(cross(w, u), average) <= 0. {
                quality = -1.;
                break;
            }
            let angle = dot(u, w).clamp(-1., 1.).acos();
            quality = quality.min(
                1. - (angle - std::f64::consts::FRAC_PI_2).abs() / std::f64::consts::FRAC_PI_2,
            );
        }
        if quality <= 0.3 {
            continue;
        }
        // A lattice square: unit steps around, a diagonal across.
        let square = work.lattice.is_some() && {
            let diagonal = work.offset(a, b);
            diagonal[0].abs() == 1
                && diagonal[1].abs() == 1
                && [(a, d), (d, b), (b, c), (c, a)]
                    .iter()
                    .all(|&(x, y)| step_cost(work.offset(x, y)) == 1)
        };
        let score = quality * planarity + if square { 2. } else { 0. };
        candidates.push((score, f1, f2, quad));
    }
    candidates.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
    let mut paired = vec![false; work.faces.len()];
    let mut polygons: Vec<([u32; 4], usize, u32)> = Vec::with_capacity(work.faces.len());
    let mut squares = 0;
    for (score, f1, f2, quad) in candidates {
        if paired[f1 as usize] || paired[f2 as usize] {
            continue;
        }
        paired[f1 as usize] = true;
        paired[f2 as usize] = true;
        if score >= 2. {
            squares += 1;
        }
        polygons.push((quad, 4, work.patch[f1 as usize]));
    }
    for (f, face) in work.faces.iter().enumerate() {
        if !paired[f] {
            polygons.push(([face[0], face[1], face[2], DEAD], 3, work.patch[f]));
        }
    }
    let share = squares as f64 / polygons.len().max(1) as f64;

    // Topological Catmull–Clark split; new points are projected, not smoothed.
    // Every edge is halved, and so is every target length.
    for s in &mut work.size {
        *s *= 0.5;
    }
    let mut edge_points: FastMap<u64, u32> = FastMap::default();
    let mut quads = Vec::with_capacity(polygons.len() * 4);
    let mut patches = Vec::with_capacity(polygons.len() * 4);
    for (vertices, sides, patch) in polygons {
        let v = &vertices[..sides];
        let centroid = scale(
            v.iter().fold([0.; 3], |s, &x| add(s, work.pos[x as usize])),
            1. / sides as f64,
        );
        let size = v.iter().map(|&x| work.size[x as usize]).sum::<f64>() / sides as f64;
        let face_point = work.pos.len() as u32;
        work.pos.push(source.project(patch, centroid));
        work.corner.push(false);
        work.size.push(size);
        let mut mids = [DEAD; 4];
        for i in 0..sides {
            let (a, b) = (v[i], v[(i + 1) % sides]);
            let k = key(a, b);
            mids[i] = *edge_points.entry(k).or_insert_with(|| {
                let mid = scale(add(work.pos[a as usize], work.pos[b as usize]), 0.5);
                let projected = match work.features.get(&k) {
                    Some(&chain) => source.project_chain(chain, mid),
                    None => source.project(patch, mid),
                };
                work.pos.push(projected);
                work.corner.push(false);
                work.size
                    .push(0.5 * (work.size[a as usize] + work.size[b as usize]));
                (work.pos.len() - 1) as u32
            });
        }
        for i in 0..sides {
            quads.push([v[i], mids[i], face_point, mids[(i + sides - 1) % sides]]);
            patches.push(patch);
        }
    }
    for (k, m) in edge_points {
        if let Some(chain) = work.features.remove(&k) {
            let (a, b) = ends(k);
            work.features.insert(key(a, m), chain);
            work.features.insert(key(m, b), chain);
        }
    }
    (quads, patches, share)
}

fn mix_color(colors: [u32; 3], weights: [f64; 3]) -> u32 {
    (0..4).fold(0, |packed, byte| {
        let shift = byte * 8;
        let value: f64 = (0..3)
            .map(|i| f64::from((colors[i] >> shift) & 255) * weights[i])
            .sum();
        packed | ((value.round().clamp(0., 255.) as u32) << shift)
    })
}

/// Attributes of source triangle `index` at `p`. Weights come from projecting
/// `p` onto the triangle's plane, so a point on a seam takes the value of the
/// side the triangle is on.
fn sample(triangles: &[Triangle], index: u32, p: P, fallback: [f64; 3]) -> (Corner, usize) {
    let t = &triangles[index as usize];
    let [a, b, c] = t.positions.map(wide);
    let (e0, e1, e2) = (sub(b, a), sub(c, a), sub(p, a));
    let (d00, d01, d11) = (dot(e0, e0), dot(e0, e1), dot(e1, e1));
    let denominator = d00 * d11 - d01 * d01;
    let w = if denominator.abs() > 1e-12 * d00.max(d11).powi(2) {
        let v = (d11 * dot(e2, e0) - d01 * dot(e2, e1)) / denominator;
        let w = (d00 * dot(e2, e1) - d01 * dot(e2, e0)) / denominator;
        [1. - v - w, v, w]
    } else {
        fallback
    };
    let mix2 = |values: [[f32; 2]; 3]| -> [f32; 2] {
        std::array::from_fn(|c| (0..3).map(|i| f64::from(values[i][c]) * w[i]).sum::<f64>() as f32)
    };
    let clamped = {
        let w = w.map(|x| x.max(0.));
        let sum = w.iter().sum::<f64>().max(1e-12);
        w.map(|x| x / sum)
    };
    (
        Corner {
            normal: [0.; 3],
            uv: mix2(t.uv),
            uv1: t.uv1.map(mix2),
            color: t.colors.map(|c| mix_color(c, clamped)),
        },
        t.material,
    )
}

/// Corner attributes and material of a polygon, sampled from the source patch
/// under each corner. Corners are looked up from just inside the polygon, so
/// corners on a UV seam read the polygon's side of it.
fn attributes(
    pos: &[P],
    vertices: &[u32],
    patch: u32,
    source: &Source,
    triangles: &[Triangle],
) -> ([Corner; 4], usize) {
    let centroid = scale(
        vertices
            .iter()
            .fold([0.; 3], |s, &v| add(s, pos[v as usize])),
        1. / vertices.len() as f64,
    );
    let mut corners = [Corner::default(); 4];
    let mut material = None;
    for (i, &v) in vertices.iter().enumerate() {
        let p = pos[v as usize];
        let inside = add(p, scale(sub(centroid, p), 0.02));
        if let Some(hit) = source.surface(patch, inside) {
            let (corner, m) = sample(triangles, hit.triangle, p, hit.barycentric);
            corners[i] = corner;
            material.get_or_insert(m);
        }
    }
    (corners, material.unwrap_or(triangles[0].material))
}

/// A rebuilt surface before attributes: positions and polygons with patches.
struct Built {
    pos: Vec<P>,
    polygons: Vec<([u32; 4], u8)>,
    patch: Vec<u32>,
    source: Source,
    guided: bool,
    /// Sharp edges were ignored because the surface is too noisy for them.
    noisy: bool,
}

fn assemble(
    pos: &[P],
    polygons: &[([u32; 4], u8)],
    sampled: Vec<([Corner; 4], usize)>,
    sharp: Option<f64>,
) -> Mesh {
    let normals = crate::rebuilt::corner_normals(pos, polygons, sharp);
    Mesh {
        positions: pos.iter().map(|p| p.map(|v| v as f32)).collect(),
        polygons: polygons
            .iter()
            .zip(sampled)
            .zip(normals)
            .map(|((&(vertices, sides), (mut corners, material)), normals)| {
                for (corner, normal) in corners.iter_mut().zip(normals) {
                    corner.normal = normal;
                }
                Polygon {
                    vertices,
                    sides,
                    corners,
                    material,
                }
            })
            .collect(),
    }
}

/// Rebuild `triangles` without symmetry, reporting progress within `span`.
fn build(
    triangles: &[Triangle],
    params: &Params,
    control: &Control<'_>,
    span: Span,
) -> Result<Built, Failure> {
    control.step(span.at(0.), "Analyzing surface")?;
    let target = params.target_faces.max(4) as f64;
    let guided_flow = params.flow.filter(|_| params.quads).map(f64::from);
    // Triangles the work mesh should hold before quads are made.
    let coarse = match (params.quads, guided_flow) {
        (false, _) => target,
        (true, None) => target / QUADS_PER_TRIANGLE,
        (true, Some(_)) => target * TRIANGLE_DENSITY,
    }
    .max(4.);
    // Corners are judged at the edge length before the quad split.
    let Prepared {
        mut work,
        source,
        area,
        noisy,
    } = prepare(triangles, params, |area| {
        let uniform = (TRIANGLE_DENSITY * area / coarse).sqrt();
        if guided_flow.is_some() {
            2. * uniform
        } else {
            uniform
        }
    })?;
    let uniform = (TRIANGLE_DENSITY * area / coarse).sqrt();
    work.size.fill(uniform);
    let lambda = f64::from(params.smoothing.clamp(0.05, 1.));
    let adaptivity = f64::from(params.adaptivity.clamp(0., 1.));
    let at = |a: f64, b: f64| Span(span.at(a), span.at(b));

    resample(&mut work, &source, control, at(0.03, 0.3))?;
    if adaptivity > 0. {
        for round in 0..2 {
            control.step(
                span.at(0.3 + 0.05 * round as f64),
                "Adapting density to curvature",
            )?;
            // Measure curvature once the mesh is smooth enough to read it.
            let rings = Rings::new(&work.pos, &work.faces, &work.patch);
            relax(
                &mut work.pos,
                &work.size,
                &work.corner,
                &work.features,
                &rings,
                &source,
                lambda,
            );
            adapt_sizes(&mut work, adaptivity, coarse, uniform);
            resample(
                &mut work,
                &source,
                control,
                at(0.3 + 0.05 * round as f64, 0.35 + 0.05 * round as f64),
            )?;
        }
    }

    let rounds = params.iterations.clamp(1, 50);
    let quad_rounds = if params.quads {
        rounds.div_ceil(2).max(2)
    } else {
        0
    };
    let total = (rounds + quad_rounds) as f64;
    let (relax_end, quad_end) = if guided_flow.is_some() {
        (0.5, 0.95)
    } else {
        (0.4 + 0.5 * rounds as f64 / total, 0.9)
    };
    for round in 0..rounds {
        control.step(
            span.at(0.4 + (relax_end - 0.4) * round as f64 / rounds as f64),
            &format!("Relaxing · pass {} of {}", round + 1, rounds + quad_rounds),
        )?;
        work.split_pass(&source, false);
        work.collapse_pass(Shrink::Short);
        work.valence_flips();
        let rings = Rings::new(&work.pos, &work.faces, &work.patch);
        relax(
            &mut work.pos,
            &work.size,
            &work.corner,
            &work.features,
            &rings,
            &source,
            lambda,
        );
    }

    if !params.quads {
        return Ok(Built {
            pos: work.pos,
            polygons: work
                .faces
                .iter()
                .map(|f| ([f[0], f[1], f[2], DEAD], 3))
                .collect(),
            patch: work.patch,
            source,
            guided: false,
            noisy,
        });
    }

    let mut guided = false;
    let (quads, patches) = match guided_flow {
        Some(flow) => {
            control.step(span.at(relax_end), "Aligning edge loops to the shape")?;
            let dense = clone_work(&work);
            let field = guide(&work, flow, control)?;
            // Defects and feature lines cost faces; if the first extraction
            // misses the target noticeably, rescale the lattice once.
            let mut factor = 1.;
            for attempt in 0..2 {
                if attempt > 0 {
                    work = clone_work(&dense);
                }
                control.step(
                    span.at(relax_end + 0.05 + 0.08 * attempt as f64),
                    "Placing edge loops",
                )?;
                place(&mut work, &field, factor, control)?;
                extract(
                    &mut work,
                    &source,
                    control,
                    at(
                        relax_end + 0.1 + 0.08 * attempt as f64,
                        relax_end + 0.14 + 0.08 * attempt as f64,
                    ),
                )?;
                // Paired triangles become four quads per pair.
                let expected = 2. * work.faces.len() as f64;
                let ratio = expected / target;
                if attempt == 1 || (0.93..1.07).contains(&ratio) {
                    break;
                }
                factor *= ratio.sqrt();
            }
            control.step(span.at(relax_end + 0.27), "Building quads")?;
            let (quads, patches, share) = quadrangulate(&mut work, &source);
            if share < GUIDED_MINIMUM {
                // The field could not be extracted cleanly (very irregular or
                // non-manifold input): pair triangles without it instead.
                drop((dense, work, source));
                let plain = Params {
                    flow: None,
                    ..params.clone()
                };
                return build(triangles, &plain, control, at(relax_end + 0.27, 1.));
            }
            guided = true;
            (quads, patches)
        }
        None => {
            control.step(span.at(relax_end), "Building quads")?;
            let (quads, patches, _) = quadrangulate(&mut work, &source);
            (quads, patches)
        }
    };
    let start = if guided_flow.is_some() {
        relax_end + 0.3
    } else {
        relax_end
    };
    for round in 0..quad_rounds {
        control.step(
            span.at(start + (quad_end - start) * round as f64 / quad_rounds as f64),
            &format!(
                "Relaxing · pass {} of {}",
                rounds + round + 1,
                rounds + quad_rounds
            ),
        )?;
        let rings = Rings::new(&work.pos, &quads, &patches);
        relax(
            &mut work.pos,
            &work.size,
            &work.corner,
            &work.features,
            &rings,
            &source,
            lambda,
        );
    }
    Ok(Built {
        pos: work.pos,
        polygons: quads.into_iter().map(|q| (q, 4)).collect(),
        patch: patches,
        source,
        guided,
        noisy,
    })
}

fn sharp_cos(params: &Params) -> Option<f64> {
    params
        .sharp_angle
        .map(|degrees| f64::from(degrees).to_radians().cos())
}

pub(crate) fn remesh(
    triangles: &[Triangle],
    params: &Params,
    control: &Control<'_>,
) -> Result<Remeshed, Failure> {
    if !params.symmetry.is_empty() {
        return remesh_mirrored(triangles, params, control);
    }
    let built = build(triangles, params, control, Span(0., 0.92))?;
    control.step(0.92, "Transferring UVs and normals")?;
    let sampled = built
        .polygons
        .iter()
        .zip(&built.patch)
        .map(|(&(v, sides), &patch)| {
            attributes(
                &built.pos,
                &v[..sides as usize],
                patch,
                &built.source,
                triangles,
            )
        })
        .collect();
    Ok(Remeshed {
        mesh: assemble(&built.pos, &built.polygons, sampled, sharp_cos(params)),
        mirror: None,
        guided: built.guided,
        noisy: built.noisy,
    })
}

/// The other half of a mirrored model, for fitting and attributes.
struct Mirror {
    source: Source,
    whole: TriangleTree,
    /// Patch of each source triangle (by index), `DEAD` if dropped.
    patch_of: Vec<u32>,
}

impl Mirror {
    fn new(triangles: &[Triangle], params: &Params, min_crease: f64) -> Result<Self, Failure> {
        let welded = weld(triangles)?;
        let classified = classify(
            triangles,
            &welded,
            params,
            min_crease,
            16 + params.target_faces / 20,
        );
        let mut patch_of = vec![DEAD; triangles.len()];
        for (f, &origin) in welded.origin.iter().enumerate() {
            patch_of[origin as usize] = classified.patch[f];
        }
        let whole = TriangleTree::new(
            welded
                .origin
                .iter()
                .map(|&i| (triangles[i as usize].positions, i))
                .collect(),
        );
        Ok(Self {
            source: Source {
                patches: patch_trees(triangles, &welded, &classified),
                chains: Vec::new(),
            },
            whole,
            patch_of,
        })
    }
}

fn remesh_mirrored(
    triangles: &[Triangle],
    params: &Params,
    control: &Control<'_>,
) -> Result<Remeshed, Failure> {
    control.step(0., "Finding the mirror plane")?;
    let Some((plane, asymmetry)) = super::symmetry::choose(triangles, &params.symmetry) else {
        return Err(Failure::Invalid(
            "The model has no surface triangles to retopologize.".into(),
        ));
    };
    let size = {
        let (low, high) = triangles
            .iter()
            .flat_map(|t| t.positions)
            .filter(|p| p.iter().all(|v| v.is_finite()))
            .fold(([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]), |(l, h), p| {
                (
                    std::array::from_fn(|i| l[i].min(f64::from(p[i]))),
                    std::array::from_fn(|i| h[i].max(f64::from(p[i]))),
                )
            });
        length(sub(high, low))
    };
    let (positive, negative) = super::symmetry::split(triangles, &plane, size * 1e-6);
    if positive.is_empty() || negative.is_empty() {
        return Err(Failure::Invalid(
            "The model does not reach across its mirror plane. Turn Symmetry off or pick another axis."
                .into(),
        ));
    }
    let half = Params {
        target_faces: params.target_faces.div_ceil(2).max(4),
        symmetry: Vec::new(),
        ..params.clone()
    };
    let built = build(&positive, &half, control, Span(0.02, 0.85))?;
    control.step(0.86, "Mirroring")?;

    // Vertices on the cut: ends of open edges lying on the plane.
    let mut edge_count: FastMap<u64, u32> = FastMap::default();
    for (v, sides) in &built.polygons {
        let v = &v[..*sides as usize];
        for i in 0..v.len() {
            *edge_count
                .entry(key(v[i], v[(i + 1) % v.len()]))
                .or_default() += 1;
        }
    }
    let mean_edge = {
        let (sum, n) = edge_count.keys().fold((0., 0), |(s, n), &k| {
            let (a, b) = ends(k);
            (
                s + length(sub(built.pos[a as usize], built.pos[b as usize])),
                n + 1,
            )
        });
        sum / f64::from(n.max(1))
    };
    let tolerance = (1e-3 * mean_edge).max(size * 1e-6);
    let mut on_plane = vec![false; built.pos.len()];
    for (&k, &count) in &edge_count {
        let (a, b) = ends(k);
        if count == 1
            && plane.distance(built.pos[a as usize]).abs() <= tolerance
            && plane.distance(built.pos[b as usize]).abs() <= tolerance
        {
            on_plane[a as usize] = true;
            on_plane[b as usize] = true;
        }
    }
    let mut pos = built.pos.clone();
    for (p, &on) in pos.iter_mut().zip(&on_plane) {
        if on {
            *p = plane.snap(*p);
        }
    }
    let half_count = pos.len();
    let other = Mirror::new(&negative, params, 3. * mean_edge)?;
    let mut twin = vec![DEAD; half_count];
    let mut mirrored_plain = Vec::new();
    for v in 0..half_count {
        twin[v] = if on_plane[v] {
            v as u32
        } else {
            let reflected = plane.reflect(pos[v]);
            mirrored_plain.push((pos.len(), reflected));
            pos.push(reflected);
            (pos.len() - 1) as u32
        };
    }
    let mut polygons = built.polygons.clone();
    let mut patch_side: Vec<Option<u32>> = built.patch.iter().map(|&p| Some(p)).collect();
    for &(v, sides) in &built.polygons {
        let mut m = [DEAD; 4];
        for i in 0..sides as usize {
            // Reversed order keeps the mirrored faces facing outward.
            m[i] = twin[v[sides as usize - 1 - i] as usize];
        }
        polygons.push((m, sides));
        patch_side.push(None);
    }
    // Fit the mirrored half to the real surface on its side, unless that
    // would fold a face (a strongly asymmetric spot keeps the mirror image).
    let fitted: Vec<(usize, P)> = mirrored_plain
        .iter()
        .map(|&(v, p)| (v, other.whole.closest(p).map_or(p, |hit| hit.point)))
        .collect();
    let mirrored_faces = built.polygons.len()..polygons.len();
    let normals_before: Vec<P> = polygons[mirrored_faces.clone()]
        .iter()
        .map(|(v, sides)| normalize(face_area_vector(&pos, &v[..*sides as usize])))
        .collect();
    let mut fitted_pos = pos.clone();
    for &(v, p) in &fitted {
        fitted_pos[v] = p;
    }
    let mut keep_mirror = vec![false; pos.len()];
    for (index, (v, sides)) in polygons[mirrored_faces.clone()].iter().enumerate() {
        let after = normalize(face_area_vector(&fitted_pos, &v[..*sides as usize]));
        if dot(after, normals_before[index]) < 0.3 {
            for &u in &v[..*sides as usize] {
                keep_mirror[u as usize] = true;
            }
        }
    }
    for &(v, p) in &fitted {
        if !keep_mirror[v] {
            pos[v] = p;
        }
    }

    control.step(0.92, "Transferring UVs and normals")?;
    let sampled: Vec<([Corner; 4], usize)> = polygons
        .iter()
        .zip(&patch_side)
        .map(|(&(v, sides), side)| {
            let v = &v[..sides as usize];
            match side {
                Some(patch) => attributes(&pos, v, *patch, &built.source, &positive),
                None => {
                    let centroid = scale(
                        v.iter().fold([0.; 3], |s, &x| add(s, pos[x as usize])),
                        1. / v.len() as f64,
                    );
                    let patch = other
                        .whole
                        .closest(centroid)
                        .map_or(0, |hit| other.patch_of[hit.triangle as usize]);
                    attributes(&pos, v, patch, &other.source, &negative)
                }
            }
        })
        .collect();
    Ok(Remeshed {
        mesh: assemble(&pos, &polygons, sampled, sharp_cos(params)),
        mirror: Some((plane, asymmetry)),
        guided: built.guided,
        noisy: built.noisy,
    })
}

/// Bind rebuilt vertices to the original triangles they lie on, so an
/// animation of the original can carry them along.
pub(crate) fn bind(original: &[Triangle], positions: &[[f32; 3]], sharp: Option<f32>) -> Binding {
    let tree = TriangleTree::new(
        original
            .iter()
            .enumerate()
            .filter(|(_, t)| t.positions.iter().flatten().all(|v| v.is_finite()))
            .map(|(i, t)| (t.positions, i as u32))
            .collect(),
    );
    let mut binding = Binding {
        sharp: sharp.map(|degrees| degrees.to_radians().cos()),
        ..Default::default()
    };
    for &p in positions {
        let p = wide(p);
        let (triangle, weights, offset) = match tree.closest(p) {
            Some(hit) => {
                let [a, b, c] = original[hit.triangle as usize].positions.map(wide);
                let normal = normalize(cross(sub(b, a), sub(c, a)));
                (
                    hit.triangle,
                    [hit.barycentric[1] as f32, hit.barycentric[2] as f32],
                    dot(sub(p, hit.point), normal) as f32,
                )
            }
            None => (0, [0.; 2], 0.),
        };
        binding.triangle.push(triangle);
        binding.weights.push(weights);
        binding.offset.push(offset);
    }
    binding
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::document::Document;

    pub(crate) fn run(triangles: &[Triangle], params: &Params) -> Remeshed {
        let cancel = AtomicBool::new(false);
        let progress = |_: f32, _: &str| {};
        remesh(
            triangles,
            params,
            &Control {
                cancel: &cancel,
                progress: &progress,
            },
        )
        .unwrap_or_else(|failure| panic!("{failure:?}"))
    }

    /// Plain parameters: no guiding field, uniform density, no symmetry.
    pub(crate) fn params(target: usize, quads: bool) -> Params {
        Params {
            target_faces: target,
            quads,
            sharp_angle: Some(40.),
            keep_uv_seams: true,
            iterations: 6,
            smoothing: 0.6,
            flow: None,
            adaptivity: 0.,
            symmetry: Vec::new(),
        }
    }

    pub(crate) fn guided(target: usize, flow: f32) -> Params {
        Params {
            flow: Some(flow),
            ..params(target, true)
        }
    }

    fn triangle(positions: [[f32; 3]; 3], material: usize) -> Triangle {
        let n = crate::document::unit(crate::document::cross(
            crate::document::sub(positions[1], positions[0]),
            crate::document::sub(positions[2], positions[0]),
        ));
        Triangle {
            positions,
            normals: [n; 3],
            uv: [[0.; 2]; 3],
            uv1: None,
            colors: None,
            material,
        }
    }

    pub(crate) fn uv_sphere(rings: usize, segments: usize, radius: f32) -> Vec<Triangle> {
        shifted_sphere(rings, segments, radius, [0.; 3])
    }

    fn shifted_sphere(
        rings: usize,
        segments: usize,
        radius: f32,
        center: [f32; 3],
    ) -> Vec<Triangle> {
        let point = |r: usize, s: usize| {
            if r == 0 || r == rings {
                let y = if r == 0 { radius } else { -radius };
                return [center[0], center[1] + y, center[2]];
            }
            let theta = std::f32::consts::PI * r as f32 / rings as f32;
            let phi = std::f32::consts::TAU * (s % segments) as f32 / segments as f32;
            [
                center[0] + radius * theta.sin() * phi.cos(),
                center[1] + radius * theta.cos(),
                center[2] + radius * theta.sin() * phi.sin(),
            ]
        };
        let mut out = Vec::new();
        for r in 0..rings {
            for s in 0..segments {
                let (a, b, c, d) = (
                    point(r, s),
                    point(r + 1, s),
                    point(r + 1, s + 1),
                    point(r, s + 1),
                );
                for tri in [[a, c, b], [a, d, c]] {
                    if tri[0] == tri[1] || tri[1] == tri[2] || tri[0] == tri[2] {
                        continue;
                    }
                    let mut t = triangle(tri, 0);
                    t.normals = tri.map(|p| crate::document::unit(crate::document::sub(p, center)));
                    out.push(t);
                }
            }
        }
        out
    }

    /// Unit cube, two triangles per side, one material per pair of opposite sides.
    pub(crate) fn cube(subdivisions: usize) -> Vec<Triangle> {
        let mut out = Vec::new();
        let n = subdivisions.max(1);
        for axis in 0..3 {
            for side in [-1_f32, 1.] {
                let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                let point = |i: usize, j: usize| {
                    let mut p = [0.; 3];
                    p[axis] = side;
                    p[u] = -1. + 2. * i as f32 / n as f32;
                    p[v] = -1. + 2. * j as f32 / n as f32;
                    p
                };
                let mut normal = [0.; 3];
                normal[axis] = side;
                for i in 0..n {
                    for j in 0..n {
                        let quad = [
                            point(i, j),
                            point(i + 1, j),
                            point(i + 1, j + 1),
                            point(i, j + 1),
                        ];
                        let tris = if side > 0. {
                            [[quad[0], quad[1], quad[2]], [quad[0], quad[2], quad[3]]]
                        } else {
                            [[quad[0], quad[2], quad[1]], [quad[0], quad[3], quad[2]]]
                        };
                        for tri in tris {
                            out.push(Triangle {
                                positions: tri,
                                normals: [normal; 3],
                                uv: tri.map(|p| [p[u] * 0.5 + 0.5, p[v] * 0.5 + 0.5]),
                                uv1: None,
                                colors: None,
                                material: axis,
                            });
                        }
                    }
                }
            }
        }
        out
    }

    /// Torus around Y: major radius `big`, tube radius `small`.
    pub(crate) fn torus(big: f32, small: f32, around: usize, tube: usize) -> Vec<Triangle> {
        let point = |i: usize, j: usize| {
            let u = std::f32::consts::TAU * (i % around) as f32 / around as f32;
            let v = std::f32::consts::TAU * (j % tube) as f32 / tube as f32;
            let r = big + small * v.cos();
            [r * u.cos(), small * v.sin(), r * u.sin()]
        };
        let mut out = Vec::new();
        for i in 0..around {
            for j in 0..tube {
                let (a, b, c, d) = (
                    point(i, j),
                    point(i + 1, j),
                    point(i + 1, j + 1),
                    point(i, j + 1),
                );
                out.push(triangle([a, c, b], 0));
                out.push(triangle([a, d, c], 0));
            }
        }
        out
    }

    /// Open tube around Y from y = 0 to `height`.
    fn tube(radius: f32, height: f32, around: usize, rows: usize) -> Vec<Triangle> {
        let point = |i: usize, j: usize| {
            let u = std::f32::consts::TAU * (i % around) as f32 / around as f32;
            [
                radius * u.cos(),
                height * j as f32 / rows as f32,
                radius * u.sin(),
            ]
        };
        let mut out = Vec::new();
        for i in 0..around {
            for j in 0..rows {
                let (a, b, c, d) = (
                    point(i, j),
                    point(i + 1, j),
                    point(i + 1, j + 1),
                    point(i, j + 1),
                );
                out.push(triangle([a, c, b], 0));
                out.push(triangle([a, d, c], 0));
            }
        }
        out
    }

    pub(crate) fn manifold_report(mesh: &Mesh) -> (usize, usize) {
        let mut counts: HashMap<u64, usize> = HashMap::new();
        for polygon in &mesh.polygons {
            let v = polygon.vertices();
            for i in 0..v.len() {
                *counts.entry(key(v[i], v[(i + 1) % v.len()])).or_default() += 1;
            }
        }
        let open = counts.values().filter(|&&c| c == 1).count();
        let non_manifold = counts.values().filter(|&&c| c > 2).count();
        (open, non_manifold)
    }

    fn valences(mesh: &Mesh) -> Vec<usize> {
        let mut valence = vec![0; mesh.positions.len()];
        for [a, b] in mesh.edges() {
            valence[a as usize] += 1;
            valence[b as usize] += 1;
        }
        valence
    }

    /// Share of edges within 15 degrees of `along(p)` or perpendicular to it
    /// in the surface (normal `normal(p)`).
    fn aligned_share(mesh: &Mesh, along: impl Fn(P) -> P, normal: impl Fn(P) -> P) -> f64 {
        let edges = mesh.edges();
        let aligned = edges
            .iter()
            .filter(|[a, b]| {
                let (p, q) = (
                    wide(mesh.positions[*a as usize]),
                    wide(mesh.positions[*b as usize]),
                );
                let mid = scale(add(p, q), 0.5);
                let n = normalize(normal(mid));
                let e = sub(q, p);
                let e = normalize(sub(e, scale(n, dot(n, e))));
                let d = normalize(along(mid));
                let d = normalize(sub(d, scale(n, dot(n, d))));
                let c = dot(e, d).abs();
                c > 15_f64.to_radians().cos() || c < 15_f64.to_radians().sin()
            })
            .count();
        aligned as f64 / edges.len() as f64
    }

    #[test]
    fn sphere_hits_target_and_stays_on_surface() {
        let source = uv_sphere(48, 96, 1.);
        let result = run(&source, &params(2000, false)).mesh;
        let faces = result.polygons.len() as f64;
        assert!((1300. ..2700.).contains(&faces), "{faces} faces");
        for p in &result.positions {
            let r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
            assert!((r - 1.).abs() < 0.01, "vertex off surface: {r}");
        }
        assert_eq!(manifold_report(&result), (0, 0));
        // Regular result: most vertices have valence 5 to 7.
        let valence = valences(&result);
        let regular = valence.iter().filter(|v| (5..=7).contains(*v)).count();
        assert!(regular as f64 > 0.85 * valence.len() as f64);
        for t in result.triangles() {
            let n = crate::document::unit(crate::document::cross(
                crate::document::sub(t.positions[1], t.positions[0]),
                crate::document::sub(t.positions[2], t.positions[0]),
            ));
            // Outward winding is preserved.
            assert!(crate::document::dot(n, t.positions[0]) > 0.);
            for normal in t.normals {
                assert!(crate::document::dot(normal, n) > 0.8);
            }
        }
    }

    #[test]
    fn quad_mode_is_all_quads_near_target() {
        let source = uv_sphere(40, 80, 2.);
        for p in [params(3000, true), guided(3000, 0.5)] {
            let result = run(&source, &p).mesh;
            assert_eq!(result.quad_count(), result.polygons.len());
            let quads = result.polygons.len() as f64;
            assert!(
                (2000. ..4200.).contains(&quads),
                "{quads} quads ({:?})",
                p.flow
            );
            assert_eq!(manifold_report(&result), (0, 0));
            for p in &result.positions {
                let r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
                assert!((r - 2.).abs() < 0.02, "vertex off surface: {r}");
            }
        }
    }

    #[test]
    fn cube_keeps_corners_creases_and_materials() {
        let source = cube(12);
        for p in [params(1200, true), guided(1200, 0.6)] {
            let result = run(&source, &p).mesh;
            assert_eq!(manifold_report(&result), (0, 0));
            for corner in 0..8 {
                let expected = [0, 1, 2].map(|axis| if corner >> axis & 1 == 1 { 1. } else { -1. });
                assert!(
                    result
                        .positions
                        .iter()
                        .any(|p| (0..3).all(|i| (p[i] - expected[i]).abs() < 1e-5)),
                    "corner {expected:?} lost"
                );
            }
            for polygon in &result.polygons {
                let points: Vec<_> = polygon
                    .vertices()
                    .iter()
                    .map(|&v| result.positions[v as usize])
                    .collect();
                // Every polygon lies flat on one cube side, with that side's material.
                let axis = (0..3)
                    .find(|&axis| {
                        points.iter().all(|p| {
                            (p[axis].abs() - 1.).abs() < 1e-4
                                && p[axis].signum() == points[0][axis].signum()
                        })
                    })
                    .unwrap_or_else(|| panic!("polygon bends over an edge: {points:?}"));
                assert_eq!(polygon.material, axis);
                for corner in &polygon.corners[..polygon.sides as usize] {
                    assert!(
                        (corner.normal[axis].abs() - 1.).abs() < 1e-4,
                        "{:?}",
                        corner.normal
                    );
                }
            }
            // UVs come from the side under each corner.
            for triangle in result.triangles() {
                let axis = triangle.material;
                let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                for (p, uv) in triangle.positions.iter().zip(triangle.uv) {
                    assert!((uv[0] - (p[u] * 0.5 + 0.5)).abs() < 1e-4);
                    assert!((uv[1] - (p[v] * 0.5 + 0.5)).abs() < 1e-4);
                }
            }
        }
    }

    #[test]
    fn guided_cube_is_a_regular_grid() {
        let result = run(&cube(12), &guided(1200, 0.6));
        assert!(result.guided);
        let mesh = &result.mesh;
        // Away from the eight corners every vertex is regular.
        let valence = valences(mesh);
        let regular = valence.iter().filter(|&&v| v == 4).count();
        assert!(
            regular as f64 > 0.97 * valence.len() as f64,
            "{regular} of {} regular",
            valence.len()
        );
        // Edges run along the cube's axes.
        let edges = mesh.edges();
        let straight = edges
            .iter()
            .filter(|[a, b]| {
                let d = sub(
                    wide(mesh.positions[*a as usize]),
                    wide(mesh.positions[*b as usize]),
                );
                let d = normalize(d);
                d.iter().any(|c| c.abs() > 0.995)
            })
            .count();
        assert!(
            straight as f64 > 0.93 * edges.len() as f64,
            "{straight} of {}",
            edges.len()
        );
    }

    #[test]
    fn guided_loops_follow_a_tube_and_a_torus() {
        // Open tube: borders and curvature both ask for rings and columns.
        let source = tube(1., 3., 64, 30);
        let axis = |_: P| [0., 1., 0.];
        let radial = |p: P| [p[0], 0., p[2]];
        let free = run(&source, &params(1500, true)).mesh;
        let follow = run(&source, &guided(1500, 0.8));
        assert!(follow.guided);
        let (free, follow) = (
            aligned_share(&free, axis, radial),
            aligned_share(&follow.mesh, axis, radial),
        );
        assert!(
            follow > 0.9 && follow > free + 0.2,
            "guided {follow}, free {free}"
        );

        // Torus: no feature lines at all, so only curvature guides the loops.
        let source = torus(2., 0.7, 120, 48);
        let around = |p: P| [-p[2], 0., p[0]];
        let normal = |p: P| {
            let ring = scale(normalize([p[0], 0., p[2]]), 2.);
            sub(p, ring)
        };
        let result = run(&source, &guided(2400, 1.));
        assert!(result.guided);
        assert_eq!(manifold_report(&result.mesh), (0, 0));
        let share = aligned_share(&result.mesh, around, normal);
        let free = aligned_share(&run(&source, &params(2400, true)).mesh, around, normal);
        assert!(
            share > 0.85 && share > free + 0.2,
            "guided {share}, free {free}"
        );
    }

    #[test]
    fn adaptive_density_puts_more_faces_on_tight_curves() {
        // A big and a small sphere: uniform density gives faces by area,
        // adaptive density gives the tightly curved small one more.
        let mut source = shifted_sphere(40, 80, 2., [0.; 3]);
        source.extend(shifted_sphere(24, 48, 0.4, [4., 0., 0.]));
        let small_share = |mesh: &Mesh| {
            mesh.polygons
                .iter()
                .filter(|p| mesh.positions[p.vertices[0] as usize][0] > 3.)
                .count() as f64
                / mesh.polygons.len() as f64
        };
        let uniform = run(&source, &params(3000, true)).mesh;
        let adaptive = run(
            &source,
            &Params {
                adaptivity: 1.,
                ..params(3000, true)
            },
        )
        .mesh;
        let total = adaptive.polygons.len() as f64;
        assert!((2000. ..4200.).contains(&total), "{total}");
        assert_eq!(manifold_report(&adaptive), (0, 0));
        let (a, u) = (small_share(&adaptive), small_share(&uniform));
        assert!(a > 2.5 * u, "adaptive {a}, uniform {u}");
        // Guided quads adapt too.
        let guided_adaptive = run(
            &source,
            &Params {
                adaptivity: 1.,
                ..guided(3000, 0.5)
            },
        )
        .mesh;
        assert!(small_share(&guided_adaptive) > 2. * u);
        assert_eq!(manifold_report(&guided_adaptive), (0, 0));
    }

    fn plane_x() -> Plane {
        Plane {
            point: [0.; 3],
            normal: [1., 0., 0.],
        }
    }

    #[test]
    fn symmetry_mirrors_topology_and_welds_the_seam() {
        // An off-centre bump makes the sphere asymmetric across Z but not X.
        let source = uv_sphere(40, 80, 1.);
        for p in [params(1600, true), guided(1600, 0.5), params(1600, false)] {
            let result = run(
                &source,
                &Params {
                    symmetry: vec![plane_x()],
                    ..p.clone()
                },
            );
            let mesh = &result.mesh;
            assert_eq!(manifold_report(mesh), (0, 0), "{:?}", p.flow);
            assert!(result.mirror.is_some_and(|(_, error)| error < 1e-3));
            let count = mesh.polygons.len() as f64;
            assert!((1000. ..2300.).contains(&count), "{count}");
            // Every vertex has a mirror twin.
            let mut keys: Vec<[i64; 3]> = mesh
                .positions
                .iter()
                .map(|p| p.map(|v| (f64::from(v) * 1e4).round() as i64))
                .collect();
            keys.sort_unstable();
            for p in &mesh.positions {
                let twin = [
                    (-p[0] as f64 * 1e4).round() as i64,
                    (p[1] as f64 * 1e4).round() as i64,
                    (p[2] as f64 * 1e4).round() as i64,
                ];
                let near = keys
                    .iter()
                    .any(|k| (0..3).all(|i| (k[i] - twin[i]).abs() <= 1));
                assert!(near, "no twin for {p:?}");
            }
            for t in mesh.triangles() {
                let n = crate::document::unit(crate::document::cross(
                    crate::document::sub(t.positions[1], t.positions[0]),
                    crate::document::sub(t.positions[2], t.positions[0]),
                ));
                assert!(crate::document::dot(n, t.positions[0]) > 0., "inward face");
            }
        }
    }

    /// `triangles` with every vertex moved by a few units in the last place,
    /// the way another platform's `sin` and `cos` change `uv_sphere`.
    fn nudged(triangles: &[Triangle], seed: u64) -> Vec<Triangle> {
        let mut out = triangles.to_vec();
        for p in out.iter_mut().flat_map(|t| &mut t.positions) {
            let mut h = (seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            for v in *p {
                h = (h ^ u64::from(v.to_bits())).wrapping_mul(0x0100_0000_01B3);
            }
            let f = ((h >> 11) as f64 / (1u64 << 53) as f64 * 2. - 1.) as f32;
            *p = p.map(|v| v * (1. + 4e-7 * f));
        }
        out
    }

    #[test]
    fn guided_remeshing_does_not_fold_faces_over() {
        // On Windows each of these left faces facing into the sphere before
        // the fold checks and the concave-quad split.
        let sphere = uv_sphere(40, 80, 1.);
        let mut folded = Vec::new();
        for (seed, mirrored) in [(1, true), (129, true), (139, false)] {
            let params = Params {
                symmetry: if mirrored {
                    vec![plane_x()]
                } else {
                    Vec::new()
                },
                ..guided(1600, 0.5)
            };
            let mesh = run(&nudged(&sphere, seed), &params).mesh;
            let inward = mesh
                .triangles()
                .iter()
                .filter(|t| {
                    let [a, b, c] = t.positions;
                    let n = crate::document::cross(
                        crate::document::sub(b, a),
                        crate::document::sub(c, a),
                    );
                    crate::document::dot(n, a) <= 0.
                })
                .count();
            if inward > 0 {
                folded.push((seed, inward));
            }
        }
        assert!(folded.is_empty(), "inward faces (seed, count): {folded:?}");
    }

    #[test]
    fn symmetry_picks_the_better_plane_and_fits_the_other_side() {
        // Symmetric about x = 0 but not about x = 0.5; the other side is
        // slightly larger, so mirrored vertices must be fitted onto it.
        let mut source = cube(8);
        for t in &mut source {
            for p in &mut t.positions {
                if p[0] < 0. {
                    p[0] *= 1.05;
                }
            }
        }
        let planes = vec![
            Plane {
                point: [0.5, 0., 0.],
                normal: [1., 0., 0.],
            },
            plane_x(),
        ];
        let result = run(
            &source,
            &Params {
                symmetry: planes,
                ..params(800, true)
            },
        );
        let (plane, error) = result.mirror.unwrap();
        assert_eq!(plane, plane_x());
        assert!(error > 1e-4, "{error}");
        assert_eq!(manifold_report(&result.mesh), (0, 0));
        // Mirrored vertices lie on the real (stretched) surface.
        let min_x = result
            .mesh
            .positions
            .iter()
            .map(|p| p[0])
            .fold(f32::INFINITY, f32::min);
        assert!((min_x + 1.05).abs() < 1e-3, "{min_x}");
        for polygon in &result.mesh.polygons {
            if polygon
                .vertices()
                .iter()
                .all(|&v| result.mesh.positions[v as usize][0] < -1.04)
            {
                assert_eq!(polygon.material, 0);
            }
        }
    }

    #[test]
    fn symmetry_needs_both_sides() {
        let cancel = AtomicBool::new(false);
        let progress = |_: f32, _: &str| {};
        let mut source = uv_sphere(20, 40, 1.);
        for t in &mut source {
            for p in &mut t.positions {
                p[0] += 3.;
            }
        }
        let result = remesh(
            &source,
            &Params {
                symmetry: vec![plane_x()],
                ..params(400, true)
            },
            &Control {
                cancel: &cancel,
                progress: &progress,
            },
        );
        assert!(matches!(result, Err(Failure::Invalid(_))));
    }

    #[test]
    fn open_border_is_kept_and_coarse_input_is_refined() {
        // A single quad: refine to many faces while keeping the square border.
        let quad = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
        let source: Vec<Triangle> = [[0, 1, 2], [0, 2, 3]]
            .into_iter()
            .map(|t| Triangle {
                positions: t.map(|i| quad[i]),
                normals: [[0., 0., 1.]; 3],
                uv: t.map(|i| [quad[i][0], quad[i][1]]),
                uv1: None,
                colors: Some([0xff0000, 0x00ff00, 0x0000ff].map(|c| c | 0xff000000)),
                material: 0,
            })
            .collect();
        for p in [params(300, false), guided(300, 0.5)] {
            let result = run(&source, &p).mesh;
            assert!(result.polygons.len() > 150, "{}", result.polygons.len());
            for corner in quad {
                assert!(result.positions.contains(&corner));
            }
            for p in &result.positions {
                assert!(
                    p[2].abs() < 1e-6
                        && (-1e-6..=1.000001).contains(&p[0])
                        && (-1e-6..=1.000001).contains(&p[1])
                );
            }
            let (open, non_manifold) = manifold_report(&result);
            assert_eq!(non_manifold, 0);
            assert!(open > 0);
            for triangle in result.triangles() {
                for (p, uv) in triangle.positions.iter().zip(triangle.uv) {
                    assert!((uv[0] - p[0]).abs() < 1e-4 && (uv[1] - p[1]).abs() < 1e-4);
                }
                assert!(triangle.colors.is_some());
            }
        }
        // Guided quads on a square card form a grid.
        let card = run(&source, &guided(400, 0.5));
        assert!(card.guided);
        let valence = valences(&card.mesh);
        let regular = valence
            .iter()
            .filter(|&&v| v == 4 || v == 3 || v == 2)
            .count();
        assert!(regular as f64 > 0.97 * valence.len() as f64);
    }

    #[test]
    fn cancellation_stops_promptly() {
        let cancel = AtomicBool::new(true);
        let progress = |_: f32, _: &str| {};
        for p in [params(500, true), guided(500, 0.5)] {
            let result = remesh(
                &uv_sphere(20, 40, 1.),
                &p,
                &Control {
                    cancel: &cancel,
                    progress: &progress,
                },
            );
            assert!(matches!(result, Err(Failure::Cancelled)));
        }
    }

    #[test]
    fn rejects_empty_or_degenerate_models() {
        let cancel = AtomicBool::new(false);
        let progress = |_: f32, _: &str| {};
        let control = Control {
            cancel: &cancel,
            progress: &progress,
        };
        let flat = Triangle {
            positions: [[0.; 3], [1., 0., 0.], [2., 0., 0.]],
            normals: [[0., 0., 1.]; 3],
            uv: [[0.; 2]; 3],
            uv1: None,
            colors: None,
            material: 0,
        };
        assert!(matches!(
            remesh(&[flat], &params(100, false), &control),
            Err(Failure::Invalid(_))
        ));
        assert!(matches!(
            remesh(&[], &params(100, false), &control),
            Err(Failure::Invalid(_))
        ));
    }

    #[test]
    fn uv_seam_is_kept_and_pole_singularities_do_not_pin_vertices() {
        let doc = Document::sphere();
        for p in [params(600, true), guided(600, 0.5)] {
            let result = run(&doc.triangles, &p).mesh;
            // Pole fans would otherwise pin a dense ring of vertices in place.
            assert!(result.polygons.len() < 750, "{}", result.polygons.len());
            for triangle in result.triangles() {
                let u = triangle.uv.map(|uv| uv[0]);
                let span = u.iter().copied().fold(f32::NEG_INFINITY, f32::max)
                    - u.iter().copied().fold(f32::INFINITY, f32::min);
                let near_pole = triangle.positions.iter().any(|p| p[1].abs() > 0.995);
                // No polygon wraps across the u = 0 / u = 1 seam; one that did
                // would span more than half of u. Near the poles, faces
                // legitimately span a quarter of it.
                assert!(
                    near_pole || span < 0.5,
                    "UVs span {span}: {:?}",
                    triangle.uv
                );
            }
        }
    }

    #[test]
    fn default_sphere_document_remeshes() {
        let doc = Document::sphere();
        let result = run(&doc.triangles, &guided(800, 0.5)).mesh;
        assert!(!result.polygons.is_empty());
        assert!(
            result
                .triangles()
                .iter()
                .all(|t| t.material < doc.materials.len())
        );
    }

    #[test]
    fn noisy_surfaces_do_not_become_creases() {
        // Jitter every vertex along its radius: with Sharp edges on, the
        // bumps exceed the crease angle all over the surface.
        let mut source = uv_sphere(80, 160, 1.);
        for t in &mut source {
            for p in &mut t.positions {
                let x = (p[0] * 1234.567 + p[1] * 891.23 + p[2] * 456.78).sin() * 43_758.547;
                let bump = (x - x.floor() - 0.5) * 0.02;
                let r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
                *p = p.map(|v| v + v / r * bump);
            }
        }
        for p in [guided(1500, 0.5), params(1500, false)] {
            let result = run(&source, &p);
            assert!(result.noisy);
            let count = result.mesh.polygons.len() as f64;
            assert!((1000. ..2200.).contains(&count), "{count} faces");
        }
        // Real creases are kept.
        assert!(!run(&cube(12), &guided(600, 0.5)).noisy);
    }

    #[test]
    fn binding_reproduces_the_rebuilt_surface_and_follows_motion() {
        let source = uv_sphere(30, 60, 1.);
        let result = run(&source, &guided(500, 0.5)).mesh;
        let binding = bind(&source, &result.positions, Some(40.));
        let rest: Vec<[[f32; 3]; 3]> = source.iter().map(|t| t.positions).collect();
        let placed = binding.place(&rest).unwrap();
        for (p, q) in placed.iter().zip(&result.positions) {
            assert!(length(sub(wide(*p), wide(*q))) < 1e-4);
        }
        // Moving the source moves the rebuilt vertices with it.
        let moved: Vec<[[f32; 3]; 3]> = rest
            .iter()
            .map(|t| t.map(|p| [p[0] * 2., p[1] + 1., p[2]]))
            .collect();
        let placed = binding.place(&moved).unwrap();
        for (p, q) in placed.iter().zip(&result.positions) {
            let expected = [q[0] * 2., q[1] + 1., q[2]];
            assert!(
                length(sub(wide(*p), wide(expected))) < 0.02,
                "{p:?} vs {expected:?}"
            );
        }
    }
}

/// Opt-in timing on a sculpt-sized input:
/// `cargo test --release dense_input_timing -- --ignored --nocapture`
#[cfg(test)]
mod timing {
    use super::tests::*;
    use super::*;

    #[test]
    #[ignore]
    fn dense_input_timing() {
        let source = uv_sphere(700, 1400, 1.);
        eprintln!("source triangles {}", source.len());
        for (label, p) in [
            ("quads 5000", params(5000, true)),
            ("quads 20000", params(20000, true)),
            ("triangles 5000", params(5000, false)),
            ("guided 5000", guided(5000, 0.5)),
            ("guided 20000", guided(20000, 0.5)),
            (
                "guided adaptive symmetric 20000",
                Params {
                    adaptivity: 0.5,
                    symmetry: vec![Plane {
                        point: [0.; 3],
                        normal: [1., 0., 0.],
                    }],
                    ..guided(20000, 0.5)
                },
            ),
        ] {
            let start = std::time::Instant::now();
            let result = run(&source, &p);
            eprintln!(
                "{label}: {} polygons in {:.2}s",
                result.mesh.polygons.len(),
                start.elapsed().as_secs_f32()
            );
        }
    }
}
