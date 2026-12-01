//! Models rebuilt by a tool such as Auto Retopology or Auto UV, kept with what
//! they replaced.
//!
//! A [`Rebuilt`] record lives in the document, so it is saved with the project:
//! - the model's original triangles, so the rebuild can be undone after the
//!   project is closed and opened again;
//! - the rebuilt polygons, so quads survive for export and display;
//! - for an animated model, where each rebuilt vertex sits on the original
//!   surface. Every pose the animation evaluates is carried onto the rebuilt
//!   surface through that binding (see [`pose`]);
//! - when Auto UV laid out the mesh's UVs, the UVs it replaced (see [`Unwrap`]).
//!
//! A record made by Auto UV alone keeps the model's own topology: its mesh is
//! the original welded into polygons, with new UVs.
//!
//! Material slots inside a record are positions in the model's own slot list,
//! so records stay valid when other models' slots are added or removed.

use crate::{
    document::*,
    models::{self, Model},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    collections::BTreeSet,
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Corner {
    pub(crate) normal: [f32; 3],
    pub(crate) uv: [f32; 2],
    pub(crate) uv1: Option<[f32; 2]>,
    pub(crate) color: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Polygon {
    pub(crate) vertices: [u32; 4],
    /// 3 for a triangle, 4 for a quad.
    pub(crate) sides: u8,
    pub(crate) corners: [Corner; 4],
    pub(crate) material: usize,
}

impl Polygon {
    pub(crate) fn vertices(&self) -> &[u32] {
        &self.vertices[..self.sides as usize]
    }
}

/// A polygon mesh of triangles and quads with per-corner attributes.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Mesh {
    pub(crate) positions: Vec<[f32; 3]>,
    pub(crate) polygons: Vec<Polygon>,
}

fn edge_key(a: u32, b: u32) -> u64 {
    let (x, y) = if a < b { (a, b) } else { (b, a) };
    (u64::from(x) << 32) | u64::from(y)
}

fn wide(p: [f32; 3]) -> [f64; 3] {
    p.map(f64::from)
}

fn area_vector(points: &[[f64; 3]]) -> [f64; 3] {
    let mut n = [0.; 3];
    for i in 0..points.len() {
        let (a, b) = (points[i], points[(i + 1) % points.len()]);
        n[0] += a[1] * b[2] - a[2] * b[1];
        n[1] += a[2] * b[0] - a[0] * b[2];
        n[2] += a[0] * b[1] - a[1] * b[0];
    }
    n.map(|v| v * 0.5)
}

fn unit64(v: [f64; 3]) -> [f64; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 1e-300 {
        v.map(|x| x / l)
    } else {
        [0.; 3]
    }
}

fn dot64(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

impl Mesh {
    pub(crate) fn quad_count(&self) -> usize {
        self.polygons.iter().filter(|p| p.sides == 4).count()
    }

    /// Unique polygon edges, for wireframe display.
    pub(crate) fn edges(&self) -> Vec<[u32; 2]> {
        let mut keys: Vec<u64> = self
            .polygons
            .iter()
            .flat_map(|polygon| {
                let v = polygon.vertices();
                (0..v.len()).map(move |i| edge_key(v[i], v[(i + 1) % v.len()]))
            })
            .collect();
        keys.sort_unstable();
        keys.dedup();
        keys.into_iter()
            .map(|k| [(k >> 32) as u32, k as u32])
            .collect()
    }

    /// Corner indices of the render triangles: quads split along their
    /// shorter diagonal in the stored positions, so every pose of an animated
    /// model splits each quad the same way. A concave quad splits along the
    /// one diagonal inside it; the other folds one triangle over.
    pub(crate) fn split(&self, polygon: &Polygon) -> &'static [usize] {
        const ALONG_02: &[usize] = &[0, 1, 2, 0, 2, 3];
        const ALONG_13: &[usize] = &[0, 1, 3, 1, 2, 3];
        if polygon.sides == 3 {
            return &[0, 1, 2];
        }
        let p = polygon.vertices.map(|v| wide(self.positions[v as usize]));
        let inside = |[a, b, c, d]: [usize; 4]| {
            dot64(
                area_vector(&[p[a], p[b], p[c]]),
                area_vector(&[p[a], p[c], p[d]]),
            ) > 0.
        };
        match (inside([0, 1, 2, 3]), inside([1, 2, 3, 0])) {
            (true, false) => return ALONG_02,
            (false, true) => return ALONG_13,
            _ => {}
        }
        let d = |a: [f64; 3], b: [f64; 3]| (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>();
        if d(p[0], p[2]) <= d(p[1], p[3]) {
            ALONG_02
        } else {
            ALONG_13
        }
    }

    /// Render triangles with the stored corner normals.
    pub(crate) fn triangles(&self) -> Vec<Triangle> {
        self.triangulate(&self.positions, None)
    }

    /// Render triangles at `positions` (one per mesh vertex). With `normals`
    /// (one per polygon corner, four per polygon) those replace the stored ones.
    pub(crate) fn triangulate(
        &self,
        positions: &[[f32; 3]],
        normals: Option<&[[[f32; 3]; 4]]>,
    ) -> Vec<Triangle> {
        let mut out = Vec::with_capacity(self.polygons.len() * 2);
        for (index, polygon) in self.polygons.iter().enumerate() {
            for tri in self.split(polygon).chunks(3) {
                let c = [tri[0], tri[1], tri[2]].map(|i| polygon.corners[i]);
                let normal = |i: usize| normals.map_or(polygon.corners[i].normal, |n| n[index][i]);
                out.push(Triangle {
                    positions: [tri[0], tri[1], tri[2]]
                        .map(|i| positions[polygon.vertices[i] as usize]),
                    normals: [tri[0], tri[1], tri[2]].map(normal),
                    uv: c.map(|c| c.uv),
                    uv1: c
                        .iter()
                        .all(|c| c.uv1.is_some())
                        .then(|| c.map(|c| c.uv1.unwrap_or_default())),
                    colors: c
                        .iter()
                        .all(|c| c.color.is_some())
                        .then(|| c.map(|c| c.color.unwrap_or_default())),
                    material: polygon.material,
                });
            }
        }
        out
    }
}

/// Smooth corner normals for polygons at `positions`, split where neighbouring
/// faces meet at more than the angle whose cosine is `sharp`.
pub(crate) fn corner_normals(
    positions: &[[f64; 3]],
    polygons: &[([u32; 4], u8)],
    sharp: Option<f64>,
) -> Vec<[[f32; 3]; 4]> {
    let face: Vec<[f64; 3]> = polygons
        .iter()
        .map(|(v, sides)| {
            let points: Vec<[f64; 3]> = v[..*sides as usize]
                .iter()
                .map(|&i| positions[i as usize])
                .collect();
            area_vector(&points)
        })
        .collect();
    let mut start = vec![0_u32; positions.len() + 1];
    for (v, sides) in polygons {
        for &i in &v[..*sides as usize] {
            start[i as usize + 1] += 1;
        }
    }
    for i in 0..positions.len() {
        start[i + 1] += start[i];
    }
    let mut cursor = start.clone();
    let mut around = vec![0_u32; start[positions.len()] as usize];
    for (f, (v, sides)) in polygons.iter().enumerate() {
        for &i in &v[..*sides as usize] {
            around[cursor[i as usize] as usize] = f as u32;
            cursor[i as usize] += 1;
        }
    }
    polygons
        .iter()
        .enumerate()
        .map(|(f, (v, sides))| {
            let own = unit64(face[f]);
            let mut out = [[0_f32; 3]; 4];
            for (corner, &i) in v[..*sides as usize].iter().enumerate() {
                let mut sum = [0.; 3];
                for &g in &around[start[i as usize] as usize..start[i as usize + 1] as usize] {
                    let n = face[g as usize];
                    if sharp.is_none_or(|cos| dot64(unit64(n), own) >= cos) {
                        sum = [sum[0] + n[0], sum[1] + n[1], sum[2] + n[2]];
                    }
                }
                let n = unit64(sum);
                let n = if dot64(n, n) > 0. { n } else { own };
                out[corner] = n.map(|x| x as f32);
            }
            out
        })
        .collect()
}

/// Where each rebuilt vertex sits on the original surface: a triangle of the
/// original (by its position in the record's original list), barycentric
/// weights for its second and third corners, and a distance along its normal.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Binding {
    pub(crate) triangle: Vec<u32>,
    pub(crate) weights: Vec<[f32; 2]>,
    pub(crate) offset: Vec<f32>,
    /// Cosine of the crease angle for rebuilt normals; `None` smooths everything.
    pub(crate) sharp: Option<f32>,
}

impl Binding {
    /// Rebuilt vertex positions on a posed original surface.
    pub(crate) fn place(&self, source: &[[V3; 3]]) -> Option<Vec<V3>> {
        self.triangle
            .iter()
            .zip(&self.weights)
            .zip(&self.offset)
            .map(|((&t, w), &offset)| {
                let [a, b, c] = *source.get(t as usize)?;
                let normal = unit(cross(sub(b, a), sub(c, a)));
                let point = add(a, add(mul(sub(b, a), w[0]), mul(sub(c, a), w[1])));
                Some(add(point, mul(normal, offset)))
            })
            .collect()
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Rebuilt {
    pub(crate) model: u64,
    /// The model's transform when it was rebuilt; stored positions use it.
    pub(crate) placement: Model,
    /// How many material slots the model had.
    pub(crate) slots: usize,
    /// [`signature`] of the rebuilt triangles placed in the document.
    pub(crate) signature: u64,
    /// [`signature`] of the original triangles.
    pub(crate) source_signature: u64,
    pub(crate) original_count: usize,
    /// Original triangles (see [`pack_triangles`]), compressed.
    #[serde(with = "blob")]
    pub(crate) original: Arc<Vec<u8>>,
    /// Which original triangles came from the animation (one bit each).
    #[serde(default, with = "blob")]
    pub(crate) animated: Arc<Vec<u8>>,
    #[serde(with = "mesh_blob")]
    pub(crate) mesh: Arc<Mesh>,
    #[serde(default, with = "binding_blob")]
    pub(crate) binding: Option<Arc<Binding>>,
    /// One-line description shown by the tool, such as "4,820 quads".
    pub(crate) summary: String,
    pub(crate) seconds: f32,
    /// Whether Auto Retopology made the mesh. False when it is the model's
    /// own topology, kept only to carry new UVs.
    #[serde(default = "remeshed")]
    pub(crate) remeshed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) unwrap: Option<Unwrap>,
    /// Rebuilt vertex positions for the current pose of an animated model.
    #[serde(skip)]
    pub(crate) posed: Option<Arc<Vec<V3>>>,
    /// The original, decoded once for posing an animated model.
    #[serde(skip)]
    pub(crate) decoded: std::sync::OnceLock<Option<Arc<Decoded>>>,
}

/// Records saved before Auto UV existed were all made by Auto Retopology.
fn remeshed() -> bool {
    true
}

/// How Auto UV laid out a record's UVs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Unwrap {
    /// One-line description shown by the tool, such as "38 charts".
    pub(crate) summary: String,
    pub(crate) seconds: f32,
    /// For a remeshed record, the corner UVs the unwrap replaced (see
    /// [`pack_uvs`]), so reverting restores the rebuilt mesh's own UVs.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "optional_blob"
    )]
    pub(crate) previous: Option<Arc<Vec<u8>>>,
}

/// A record's original triangles (model-relative slots) and animation flags.
pub(crate) struct Decoded {
    triangles: Vec<Triangle>,
    animated: Vec<bool>,
}

impl Rebuilt {
    pub(crate) fn is_animated(&self) -> bool {
        self.binding.is_some()
    }

    fn decode_flags(&self) -> Vec<bool> {
        let bytes = inflate(&self.animated).unwrap_or_default();
        (0..self.original_count)
            .map(|i| bytes.get(i / 8).is_some_and(|b| b >> (i % 8) & 1 == 1))
            .collect()
    }

    /// The original decoded and kept, for records posed every frame.
    fn decoded(&self) -> Option<&Arc<Decoded>> {
        self.decoded
            .get_or_init(|| {
                let triangles = unpack_triangles(&inflate(&self.original)?)?;
                let animated = self.decode_flags();
                (triangles.len() == animated.len()).then(|| {
                    Arc::new(Decoded {
                        triangles,
                        animated,
                    })
                })
            })
            .as_ref()
    }

    /// Stored triangles with the model's current slots, or `None` when the
    /// model's slots no longer match the record.
    pub(crate) fn original_triangles(&self, slots: &[usize]) -> Option<Vec<Triangle>> {
        if slots.len() != self.slots {
            return None;
        }
        let mut triangles = match self.decoded.get() {
            Some(Some(decoded)) => decoded.triangles.clone(),
            _ => unpack_triangles(&inflate(&self.original)?)?,
        };
        for t in &mut triangles {
            t.material = *slots.get(t.material)?;
        }
        Some(triangles)
    }

    pub(crate) fn animated_flags(&self) -> Vec<bool> {
        match self.decoded.get() {
            Some(Some(decoded)) => decoded.animated.clone(),
            _ => self.decode_flags(),
        }
    }

    /// The rebuilt mesh with the model's current slots.
    pub(crate) fn mesh_with_slots(&self, slots: &[usize]) -> Option<Mesh> {
        if slots.len() != self.slots {
            return None;
        }
        let mut mesh = self.mesh.as_ref().clone();
        for polygon in &mut mesh.polygons {
            polygon.material = *slots.get(polygon.material)?;
        }
        Some(mesh)
    }

    /// Current world positions of the rebuilt vertices for model state `now`.
    pub(crate) fn positions(&self, now: &Model) -> Vec<V3> {
        match &self.posed {
            Some(posed) => posed.as_ref().clone(),
            None => self
                .mesh
                .positions
                .iter()
                .map(|&p| retarget_point(&self.placement, now, p))
                .collect(),
        }
    }
}

pub(crate) fn same_transform(a: &Model, b: &Model) -> bool {
    a.pivot == b.pivot
        && a.translation == b.translation
        && a.rotation == b.rotation
        && a.scale == b.scale
}

/// Map a world point from one model transform to another.
pub(crate) fn retarget_point(from: &Model, to: &Model, p: V3) -> V3 {
    if same_transform(from, to) {
        p
    } else {
        to.transform_point(from.rest_point(p))
    }
}

pub(crate) fn retarget(triangles: &mut [Triangle], from: &Model, to: &Model) {
    if same_transform(from, to) {
        return;
    }
    for t in triangles {
        t.positions = t.positions.map(|p| to.transform_point(from.rest_point(p)));
        t.normals = t.normals.map(|n| from.transform_normal_between(to, n));
    }
}

/// Material slots that belong to model `id`, in order.
pub(crate) fn model_slots(doc: &Document, id: u64) -> Vec<usize> {
    doc.materials
        .iter()
        .enumerate()
        .filter(|(_, m)| models::read(m).is_some_and(|model| model.id == id))
        .map(|(slot, _)| slot)
        .collect()
}

/// Identity of a model's geometry that survives moving and posing it:
/// triangle count, material slots (relative to the model) and UVs.
pub(crate) fn signature<'a>(slots: &[usize], triangles: impl Iterator<Item = &'a Triangle>) -> u64 {
    signature_of(triangles.map(|t| (slots.iter().position(|&s| s == t.material), t)))
}

/// [`signature`] of triangles paired with their model-relative slots.
fn signature_of<'a>(triangles: impl Iterator<Item = (Option<usize>, &'a Triangle)>) -> u64 {
    let mut hasher = DefaultHasher::new();
    let mut count = 0_usize;
    for (slot, t) in triangles {
        count += 1;
        slot.hash(&mut hasher);
        for uv in t.uv.iter().chain(t.uv1.iter().flatten()) {
            uv[0].to_bits().hash(&mut hasher);
            uv[1].to_bits().hash(&mut hasher);
        }
    }
    count.hash(&mut hasher);
    hasher.finish()
}

pub(crate) fn model_signature(doc: &Document, id: u64) -> u64 {
    let slots = model_slots(doc, id);
    let mut member = vec![false; doc.materials.len()];
    for &s in &slots {
        member[s] = true;
    }
    signature(&slots, doc.triangles.iter().filter(|t| member[t.material]))
}

/// Animations that move any of `slots`.
pub(crate) fn animations_of(doc: &Document, slots: &[usize]) -> Vec<usize> {
    doc.animations
        .iter()
        .enumerate()
        .filter(|(_, a)| a.slots.iter().any(|(_, s)| slots.contains(s)))
        .map(|(index, _)| index)
        .collect()
}

/// The record for model `id` if it still describes the model in the document.
pub(crate) fn find(doc: &Document, id: u64) -> Option<&Rebuilt> {
    let record = doc.rebuilt.iter().find(|r| r.model == id)?;
    let slots = model_slots(doc, id);
    (slots.len() == record.slots && model_signature(doc, id) == record.signature).then_some(record)
}

/// Drop records whose model is gone or whose slots changed.
pub(crate) fn prune(doc: &mut Document) {
    if doc.rebuilt.is_empty() {
        return;
    }
    let keep: Vec<bool> = doc
        .rebuilt
        .iter()
        .map(|r| model_slots(doc, r.model).len() == r.slots)
        .collect();
    let mut keep = keep.into_iter();
    doc.rebuilt.retain(|_| keep.next().unwrap_or(false));
}

/// Carry a newly evaluated animation pose onto rebuilt models.
///
/// `clip` holds the slots the animation drives and `triangles` its posed
/// geometry in world space. Triangles of rebuilt models are replaced by their
/// rebuilt surface in the same pose. Returns the triangles to insert and every
/// slot whose existing triangles they replace.
pub(crate) fn pose(
    doc: &mut Document,
    clip: &BTreeSet<usize>,
    mut triangles: Vec<Triangle>,
) -> (Vec<Triangle>, BTreeSet<usize>) {
    let mut replaced = clip.clone();
    let models: Vec<u64> = doc
        .rebuilt
        .iter()
        .filter(|r| r.is_animated())
        .map(|r| r.model)
        .collect();
    for id in models {
        let slots = model_slots(doc, id);
        if !slots.iter().any(|s| clip.contains(s)) {
            continue;
        }
        let Some(index) = doc.rebuilt.iter().position(|r| r.model == id) else {
            continue;
        };
        let Some(now) = models::all(doc).into_iter().find(|m| m.id == id) else {
            continue;
        };
        let record = &doc.rebuilt[index];
        let member = |t: &Triangle| slots.contains(&t.material);
        let (own, rest): (Vec<Triangle>, Vec<Triangle>) = triangles.into_iter().partition(member);
        triangles = rest;
        replaced.extend(slots.iter().copied());
        let posed = (|| {
            if slots.len() != record.slots {
                return None;
            }
            let decoded = record.decoded()?;
            if decoded.animated.iter().filter(|&&a| a).count() != own.len() {
                return None;
            }
            // The bind-time surface in this pose: still parts where they
            // were, moving parts from the animation, in the original order.
            let mut moving = own.iter();
            let mut source = Vec::with_capacity(decoded.triangles.len());
            let mut parts = Vec::with_capacity(decoded.triangles.len());
            for (t, &animated) in decoded.triangles.iter().zip(&decoded.animated) {
                if animated {
                    let posed = moving.next()?;
                    source.push(posed.positions);
                    parts.push((slots.iter().position(|&s| s == posed.material), posed));
                } else {
                    source.push(
                        t.positions
                            .map(|p| retarget_point(&record.placement, &now, p)),
                    );
                    parts.push((Some(t.material), t));
                }
            }
            if signature_of(parts.into_iter()) != record.source_signature {
                return None;
            }
            let binding = record.binding.as_ref()?;
            let positions = binding.place(&source)?;
            let mesh = record.mesh_with_slots(&slots)?;
            let polygons: Vec<([u32; 4], u8)> = mesh
                .polygons
                .iter()
                .map(|p| (p.vertices, p.sides))
                .collect();
            let wide_positions: Vec<[f64; 3]> = positions.iter().map(|&p| wide(p)).collect();
            let normals = corner_normals(&wide_positions, &polygons, binding.sharp.map(f64::from));
            Some((mesh.triangulate(&positions, Some(&normals)), positions))
        })();
        match posed {
            Some((rebuilt, positions)) => {
                doc.rebuilt[index].posed = Some(Arc::new(positions));
                triangles.extend(rebuilt);
            }
            None => {
                // The animation no longer matches the binding (hidden parts or
                // changed topology): show the original model for this pose.
                let record = &doc.rebuilt[index];
                let mut original: Vec<Triangle> = record
                    .original_triangles(&slots)
                    .map(|original| {
                        original
                            .into_iter()
                            .zip(record.animated_flags())
                            .filter(|(_, animated)| !animated)
                            .map(|(t, _)| t)
                            .collect()
                    })
                    .unwrap_or_default();
                retarget(&mut original, &record.placement, &now);
                original.extend(own);
                doc.rebuilt[index].posed = None;
                triangles.extend(original);
            }
        }
    }
    (triangles, replaced)
}

// --- Compact binary storage ------------------------------------------------

struct Writer(Vec<u8>);

impl Writer {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn floats(&mut self, values: impl IntoIterator<Item = f32>) {
        for v in values {
            self.f32(v);
        }
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }
    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }
    fn f32(&mut self) -> Option<f32> {
        self.take()
            .map(f32::from_le_bytes)
            .filter(|v| v.is_finite())
    }
    fn floats<const N: usize>(&mut self) -> Option<[f32; N]> {
        let mut out = [0.; N];
        for v in &mut out {
            *v = self.f32()?;
        }
        Some(out)
    }
    /// A count that cannot claim more items than bytes remain.
    fn count(&mut self, item: usize) -> Option<usize> {
        let n = self.u32()? as usize;
        (n.checked_mul(item)? <= self.0.len()).then_some(n)
    }
}

fn deflate(bytes: &[u8]) -> Vec<u8> {
    miniz_oxide::deflate::compress_to_vec(bytes, 3)
}

fn inflate(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.is_empty() {
        return Some(Vec::new());
    }
    miniz_oxide::inflate::decompress_to_vec_with_limit(bytes, 1 << 33).ok()
}

/// Triangles as compressed little-endian records, with each material stored
/// as its position in `slots` (the model's slot list).
pub(crate) fn pack_triangles(triangles: &[Triangle], slots: &[usize]) -> Vec<u8> {
    let mut w = Writer(Vec::with_capacity(triangles.len() * 110 + 8));
    w.0.extend_from_slice(b"BRT1");
    w.u32(triangles.len() as u32);
    for t in triangles {
        w.floats(t.positions.into_iter().flatten());
        w.floats(t.normals.into_iter().flatten());
        w.floats(t.uv.into_iter().flatten());
        w.u8(u8::from(t.uv1.is_some()) | (u8::from(t.colors.is_some()) << 1));
        if let Some(uv1) = t.uv1 {
            w.floats(uv1.into_iter().flatten());
        }
        if let Some(colors) = t.colors {
            colors.into_iter().for_each(|c| w.u32(c));
        }
        let slot = slots.iter().position(|&s| s == t.material).unwrap_or(0);
        w.u32(slot as u32);
    }
    deflate(&w.0)
}

fn unpack_triangles(bytes: &[u8]) -> Option<Vec<Triangle>> {
    let mut r = Reader(bytes);
    if &r.take::<4>()? != b"BRT1" {
        return None;
    }
    let n = r.count(97)?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let p: [f32; 9] = r.floats()?;
        let normal: [f32; 9] = r.floats()?;
        let uv: [f32; 6] = r.floats()?;
        let flags = r.u8()?;
        let uv1 = if flags & 1 != 0 {
            let v: [f32; 6] = r.floats()?;
            Some([[v[0], v[1]], [v[2], v[3]], [v[4], v[5]]])
        } else {
            None
        };
        let colors = if flags & 2 != 0 {
            Some([r.u32()?, r.u32()?, r.u32()?])
        } else {
            None
        };
        out.push(Triangle {
            positions: [[p[0], p[1], p[2]], [p[3], p[4], p[5]], [p[6], p[7], p[8]]],
            normals: [
                [normal[0], normal[1], normal[2]],
                [normal[3], normal[4], normal[5]],
                [normal[6], normal[7], normal[8]],
            ],
            uv: [[uv[0], uv[1]], [uv[2], uv[3]], [uv[4], uv[5]]],
            uv1,
            colors,
            material: r.u32()? as usize,
        });
    }
    r.0.is_empty().then_some(out)
}

pub(crate) fn pack_flags(flags: &[bool]) -> Vec<u8> {
    let mut bytes = vec![0_u8; flags.len().div_ceil(8)];
    for (i, _) in flags.iter().enumerate().filter(|(_, f)| **f) {
        bytes[i / 8] |= 1 << (i % 8);
    }
    deflate(&bytes)
}

/// Every polygon corner's UV, in polygon order, compressed.
pub(crate) fn pack_uvs(mesh: &Mesh) -> Vec<u8> {
    let mut w = Writer(Vec::with_capacity(mesh.polygons.len() * 32 + 8));
    w.0.extend_from_slice(b"BRU1");
    w.u32(mesh.polygons.len() as u32);
    for polygon in &mesh.polygons {
        w.u8(polygon.sides);
        for corner in &polygon.corners[..polygon.sides as usize] {
            w.floats(corner.uv);
        }
    }
    deflate(&w.0)
}

/// UVs from [`pack_uvs`] for each corner of `mesh`, four per polygon, or
/// `None` when they were packed for a different mesh.
pub(crate) fn unpack_uvs(bytes: &[u8], mesh: &Mesh) -> Option<Vec<[[f32; 2]; 4]>> {
    let bytes = inflate(bytes)?;
    let mut r = Reader(&bytes);
    if &r.take::<4>()? != b"BRU1" || r.u32()? as usize != mesh.polygons.len() {
        return None;
    }
    let mut out = Vec::with_capacity(mesh.polygons.len());
    for polygon in &mesh.polygons {
        if r.u8()? != polygon.sides {
            return None;
        }
        let mut uvs = [[0.; 2]; 4];
        for uv in &mut uvs[..polygon.sides as usize] {
            *uv = r.floats()?;
        }
        out.push(uvs);
    }
    r.0.is_empty().then_some(out)
}

fn pack_mesh(mesh: &Mesh) -> Vec<u8> {
    let mut w = Writer(Vec::new());
    w.0.extend_from_slice(b"BRM1");
    w.u32(mesh.positions.len() as u32);
    w.floats(mesh.positions.iter().copied().flatten());
    w.u32(mesh.polygons.len() as u32);
    for polygon in &mesh.polygons {
        w.u8(polygon.sides);
        w.u32(polygon.material as u32);
        for (&v, corner) in polygon.vertices().iter().zip(&polygon.corners) {
            w.u32(v);
            w.floats(corner.normal);
            w.floats(corner.uv);
            w.u8(u8::from(corner.uv1.is_some()) | (u8::from(corner.color.is_some()) << 1));
            if let Some(uv1) = corner.uv1 {
                w.floats(uv1);
            }
            if let Some(color) = corner.color {
                w.u32(color);
            }
        }
    }
    deflate(&w.0)
}

fn unpack_mesh(bytes: &[u8]) -> Option<Mesh> {
    let mut r = Reader(bytes);
    if &r.take::<4>()? != b"BRM1" {
        return None;
    }
    let n = r.count(12)?;
    let mut positions = Vec::with_capacity(n);
    for _ in 0..n {
        positions.push(r.floats::<3>()?);
    }
    let count = r.count(5)?;
    let mut polygons = Vec::with_capacity(count);
    for _ in 0..count {
        let sides = r.u8()?;
        if !(3..=4).contains(&sides) {
            return None;
        }
        let material = r.u32()? as usize;
        let mut vertices = [0_u32; 4];
        let mut corners = [Corner::default(); 4];
        for i in 0..sides as usize {
            vertices[i] = r.u32()?;
            if vertices[i] as usize >= n {
                return None;
            }
            let normal = r.floats()?;
            let uv = r.floats()?;
            let flags = r.u8()?;
            let uv1 = if flags & 1 != 0 {
                Some(r.floats()?)
            } else {
                None
            };
            let color = if flags & 2 != 0 { Some(r.u32()?) } else { None };
            corners[i] = Corner {
                normal,
                uv,
                uv1,
                color,
            };
        }
        polygons.push(Polygon {
            vertices,
            sides,
            corners,
            material,
        });
    }
    r.0.is_empty().then_some(Mesh {
        positions,
        polygons,
    })
}

fn pack_binding(binding: &Binding) -> Vec<u8> {
    let mut w = Writer(Vec::new());
    w.0.extend_from_slice(b"BRB1");
    w.f32(binding.sharp.unwrap_or(2.));
    w.u32(binding.triangle.len() as u32);
    for ((&t, weights), &offset) in binding
        .triangle
        .iter()
        .zip(&binding.weights)
        .zip(&binding.offset)
    {
        w.u32(t);
        w.floats(*weights);
        w.f32(offset);
    }
    deflate(&w.0)
}

fn unpack_binding(bytes: &[u8]) -> Option<Binding> {
    let mut r = Reader(bytes);
    if &r.take::<4>()? != b"BRB1" {
        return None;
    }
    let sharp = r.f32()?;
    let n = r.count(16)?;
    let mut binding = Binding {
        sharp: (sharp <= 1.).then_some(sharp),
        ..Default::default()
    };
    for _ in 0..n {
        binding.triangle.push(r.u32()?);
        binding.weights.push(r.floats()?);
        binding.offset.push(r.f32()?);
    }
    r.0.is_empty().then_some(binding)
}

mod blob {
    use super::*;
    pub fn serialize<S: Serializer>(bytes: &Arc<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&base64::display::Base64Display::new(bytes, &STANDARD))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<Vec<u8>>, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(d)?;
        STANDARD
            .decode(text.as_bytes())
            .map(Arc::new)
            .map_err(serde::de::Error::custom)
    }
}

mod optional_blob {
    use super::*;
    pub fn serialize<S: Serializer>(bytes: &Option<Arc<Vec<u8>>>, s: S) -> Result<S::Ok, S::Error> {
        match bytes {
            Some(bytes) => {
                s.serialize_some(&base64::display::Base64Display::new(bytes, &STANDARD).to_string())
            }
            None => s.serialize_none(),
        }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Arc<Vec<u8>>>, D::Error> {
        let Some(text) = Option::<String>::deserialize(d)? else {
            return Ok(None);
        };
        STANDARD
            .decode(text.as_bytes())
            .map(|bytes| Some(Arc::new(bytes)))
            .map_err(serde::de::Error::custom)
    }
}

mod mesh_blob {
    use super::*;
    pub fn serialize<S: Serializer>(mesh: &Arc<Mesh>, s: S) -> Result<S::Ok, S::Error> {
        blob::serialize(&Arc::new(pack_mesh(mesh)), s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<Mesh>, D::Error> {
        let bytes = blob::deserialize(d)?;
        inflate(&bytes)
            .and_then(|b| unpack_mesh(&b))
            .map(Arc::new)
            .ok_or_else(|| serde::de::Error::custom("Invalid rebuilt mesh"))
    }
}

mod binding_blob {
    use super::*;
    pub fn serialize<S: Serializer>(
        binding: &Option<Arc<Binding>>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        match binding {
            Some(binding) => s.serialize_some(
                &base64::display::Base64Display::new(&pack_binding(binding), &STANDARD).to_string(),
            ),
            None => s.serialize_none(),
        }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Arc<Binding>>, D::Error> {
        let Some(text) = Option::<String>::deserialize(d)? else {
            return Ok(None);
        };
        let bytes = STANDARD
            .decode(text.as_bytes())
            .map_err(serde::de::Error::custom)?;
        inflate(&bytes)
            .and_then(|b| unpack_binding(&b))
            .map(|b| Some(Arc::new(b)))
            .ok_or_else(|| serde::de::Error::custom("Invalid rebuilt binding"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn triangle(material: usize, shift: f32) -> Triangle {
        Triangle {
            positions: [[shift, 0., 0.], [1. + shift, 0., 0.], [shift, 1., 0.]],
            normals: [[0., 0., 1.]; 3],
            uv: [[0., 0.], [1., 0.], [0., 1.]],
            uv1: (material == 1).then_some([[0.5; 2]; 3]),
            colors: (shift > 0.).then_some([0xff00ff00, 1, 2]),
            material,
        }
    }

    #[test]
    fn records_round_trip_through_json() {
        let original = vec![triangle(0, 0.), triangle(1, 2.)];
        let mesh = Mesh {
            positions: vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]],
            polygons: vec![Polygon {
                vertices: [0, 1, 2, 3],
                sides: 4,
                corners: [Corner {
                    normal: [0., 0., 1.],
                    uv: [0.25, 0.5],
                    uv1: Some([1., 2.]),
                    color: Some(7),
                }; 4],
                material: 1,
            }],
        };
        let record = Rebuilt {
            model: 3,
            placement: Model {
                id: 3,
                name: "Thing".into(),
                pivot: [0.; 3],
                translation: [1., 2., 3.],
                bounds: [[0.; 3], [1.; 3]],
                rotation: [0.; 3],
                scale: [1.; 3],
            },
            slots: 2,
            signature: 11,
            source_signature: 12,
            original_count: 2,
            original: Arc::new(pack_triangles(&original, &[0, 1])),
            animated: Arc::new(pack_flags(&[false, true])),
            mesh: Arc::new(mesh.clone()),
            binding: Some(Arc::new(Binding {
                triangle: vec![0, 1, 1, 0],
                weights: vec![[0.25, 0.5]; 4],
                offset: vec![0.; 4],
                sharp: Some(0.5),
            })),
            summary: "1 quad".into(),
            seconds: 0.5,
            remeshed: true,
            unwrap: Some(Unwrap {
                summary: "1 chart".into(),
                seconds: 0.25,
                previous: Some(Arc::new(pack_uvs(&mesh))),
            }),
            posed: None,
            decoded: Default::default(),
        };
        let text = serde_json::to_string(&record).unwrap();
        let back: Rebuilt = serde_json::from_str(&text).unwrap();
        assert_eq!(*back.mesh, mesh);
        assert_eq!(back.binding, record.binding);
        assert_eq!(back.unwrap, record.unwrap);
        let previous = back.unwrap.as_ref().unwrap().previous.as_ref().unwrap();
        assert_eq!(unpack_uvs(previous, &mesh).unwrap(), vec![[[0.25, 0.5]; 4]]);
        assert!(unpack_uvs(previous, &Mesh::default()).is_none());
        // Records saved before Auto UV were all made by Auto Retopology.
        let mut legacy: serde_json::Value = serde_json::from_str(&text).unwrap();
        legacy.as_object_mut().unwrap().remove("remeshed");
        legacy.as_object_mut().unwrap().remove("unwrap");
        let legacy: Rebuilt = serde_json::from_value(legacy).unwrap();
        assert!(legacy.remeshed && legacy.unwrap.is_none());
        assert_eq!(back.animated_flags(), vec![false, true]);
        let restored = back.original_triangles(&[4, 9]).unwrap();
        assert_eq!(restored.len(), 2);
        assert_eq!(restored[1].material, 9);
        assert_eq!(restored[1].uv1, original[1].uv1);
        assert_eq!(restored[1].colors, original[1].colors);
        assert_eq!(restored[0].positions, original[0].positions);
        assert!(back.original_triangles(&[4]).is_none());
        // Truncated or corrupt payloads are rejected, not misread.
        let mut broken: serde_json::Value = serde_json::from_str(&text).unwrap();
        broken["mesh"] = serde_json::json!(STANDARD.encode(b"nonsense"));
        assert!(serde_json::from_value::<Rebuilt>(broken).is_err());
        assert!(unpack_triangles(b"BRT1\xff\xff\xff\xff").is_none());
    }

    #[test]
    fn binding_follows_a_moved_triangle() {
        let binding = Binding {
            triangle: vec![0],
            weights: vec![[0.25, 0.25]],
            offset: vec![0.5],
            sharp: None,
        };
        let placed = binding
            .place(&[[[0., 0., 0.], [2., 0., 0.], [0., 2., 0.]]])
            .unwrap();
        assert_eq!(placed, vec![[0.5, 0.5, 0.5]]);
        let moved = binding
            .place(&[[[0., 0., 5.], [0., 2., 5.], [-2., 0., 5.]]])
            .unwrap();
        assert!((moved[0][0] + 0.5).abs() < 1e-6 && (moved[0][1] - 0.5).abs() < 1e-6);
        assert!((moved[0][2] - 5.5).abs() < 1e-6);
        assert!(binding.place(&[]).is_none());
    }
}
