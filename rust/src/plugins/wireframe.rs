//! Hidden-line wireframe drawn over the 3D view: the rebuilt mesh, or before
//! a rebuild the model's own triangles, so the source topology can be seen.
//! Auto UV draws only a mesh's UV seams the same way, in their own colour.
//!
//! The mesh's triangles are rasterized into a depth buffer at the view's
//! pixel resolution, and its edges are drawn as antialiased lines into an
//! image wherever they are in front of it; the image is laid over the view.
//! Drawing into an image keeps the cost proportional to the mesh and the view
//! rather than to the number of shapes egui would have to lay out, so meshes
//! of any size can be shown. Work is split into horizontal bands, one per
//! core. Small meshes are drawn at once; large ones are prepared and redrawn
//! on background threads and appear when ready.
//!
//! Quad diagonals are never drawn: a rebuilt mesh knows its quads, and in a
//! model's own triangles, pairs that clearly came from one split quad are
//! drawn as that quad. The image is redrawn only when the camera, view size,
//! model transform or animation pose changes.

use crate::{
    document::*,
    models::Model,
    plugins::{Projection, ViewportView},
    rebuilt::{self, Mesh, Rebuilt},
};
use eframe::egui;
use std::{
    collections::HashMap,
    hash::{BuildHasherDefault, Hasher},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
};

/// Premultiplied line color.
const COLOR: [f32; 4] = [112., 172., 186., 220.];
/// Premultiplied color of UV seams.
const SEAM_COLOR: [f32; 4] = [232., 150., 72., 235.];
/// Meshes with up to this many triangles and edges together are prepared and
/// drawn immediately, as long as that stays quick; larger ones on background
/// threads.
const INLINE: usize = 300_000;
const NONE: u32 = u32::MAX;

/// Multiply-rotate hash for welding positions by their bits.
#[derive(Default)]
struct FastHash(u64);

impl Hasher for FastHash {
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(4) {
            let mut word = [0; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            self.write_u32(u32::from_le_bytes(word));
        }
    }
    fn write_u32(&mut self, value: u32) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(value)).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().min(16))
}

/// Edges and triangles over welded vertices.
struct Topology {
    edges: Vec<[u32; 2]>,
    /// Premultiplied color the edges are drawn in.
    color: [f32; 4],
    triangles: Vec<[u32; 3]>,
    vertices: usize,
    /// For a model's own triangles: the welded vertex of each corner of the
    /// model's triangles, in document order.
    corners: Vec<u32>,
}

impl Topology {
    fn rebuilt(mesh: &Mesh) -> Self {
        Self {
            edges: mesh.edges(),
            color: COLOR,
            triangles: mesh
                .polygons
                .iter()
                .flat_map(|p| {
                    let v = p.vertices;
                    let quad = p.sides == 4;
                    [Some([v[0], v[1], v[2]]), quad.then_some([v[0], v[2], v[3]])]
                })
                .flatten()
                .collect(),
            vertices: mesh.positions.len(),
            corners: Vec::new(),
        }
    }

    /// Weld triangle corners at the same spot and find the edges to draw.
    fn source(source: &[[V3; 3]]) -> Self {
        let mut ids: HashMap<[u32; 3], u32, BuildHasherDefault<FastHash>> =
            HashMap::with_capacity_and_hasher(source.len() / 2 + 16, Default::default());
        let mut pos: Vec<V3> = Vec::with_capacity(source.len() / 2 + 16);
        let mut corners = Vec::with_capacity(source.len() * 3);
        for t in source {
            for &p in t {
                corners.push(*ids.entry(p.map(f32::to_bits)).or_insert_with(|| {
                    pos.push(p);
                    (pos.len() - 1) as u32
                }));
            }
        }
        drop(ids);
        let triangles: Vec<[u32; 3]> = corners
            .as_chunks::<3>()
            .0
            .iter()
            .copied()
            .filter(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2])
            .collect();
        let edges = edges_without_diagonals(&pos, &triangles);
        Self {
            edges,
            color: COLOR,
            triangles,
            vertices: pos.len(),
            corners,
        }
    }
}

/// Unique edges of `triangles`, leaving out the shared edge of triangle
/// pairs that look like one quad split in two: both angles facing the edge
/// are near right angles and the pair is flat and convex. Each triangle joins
/// at most one pair, closest to square first, so triangle meshes (with
/// angles near 60 degrees) keep all their edges.
fn edges_without_diagonals(pos: &[V3], triangles: &[[u32; 3]]) -> Vec<[u32; 2]> {
    // Triangles around each vertex.
    let mut start = vec![0_u32; pos.len() + 1];
    for t in triangles {
        for &v in t {
            start[v as usize + 1] += 1;
        }
    }
    for i in 0..pos.len() {
        start[i + 1] += start[i];
    }
    let mut cursor = start.clone();
    let mut around = vec![0_u32; start[pos.len()] as usize];
    for (index, t) in triangles.iter().enumerate() {
        for &v in t {
            around[cursor[v as usize] as usize] = index as u32;
            cursor[v as usize] += 1;
        }
    }
    drop(cursor);
    let around_of = |v: u32| &around[start[v as usize] as usize..start[v as usize + 1] as usize];
    // The other triangle on edge a-b, if exactly one, and the lowest index of
    // any triangle on it.
    let neighbours = |t: usize, a: u32, b: u32| -> (Option<u32>, u32) {
        let mut other = None;
        let mut count = 0;
        let mut lowest = t as u32;
        for &u in around_of(a) {
            if u as usize != t && triangles[u as usize].contains(&b) {
                count += 1;
                other = Some(u);
                lowest = lowest.min(u);
            }
        }
        ((count == 1).then_some(other).flatten(), lowest)
    };
    let p = |v: u32| pos[v as usize];
    let angle = |at: u32, a: u32, b: u32| {
        let (u, w) = (unit(sub(p(a), p(at))), unit(sub(p(b), p(at))));
        dot(u, w).clamp(-1., 1.).acos().to_degrees()
    };
    let normal = |t: [u32; 3]| unit(cross(sub(p(t[1]), p(t[0])), sub(p(t[2]), p(t[0]))));
    let mut candidates: Vec<(f32, u32, u32)> = Vec::new();
    for (index, tri) in triangles.iter().enumerate() {
        for i in 0..3 {
            let (a, b, c) = (tri[i], tri[(i + 1) % 3], tri[(i + 2) % 3]);
            let (Some(other), _) = neighbours(index, a, b) else {
                continue;
            };
            if (other as usize) < index {
                continue;
            }
            let them = triangles[other as usize];
            let Some(&d) = them.iter().find(|&&v| v != a && v != b) else {
                continue;
            };
            if c == d {
                continue;
            }
            let (at_c, at_d) = (angle(c, a, b), angle(d, a, b));
            if (at_c - 90.).abs() > 22. || (at_d - 90.).abs() > 22. {
                continue;
            }
            // Convex: the quad's angles at the diagonal's ends stay under 180.
            if angle(a, b, c) + angle(a, b, d) >= 170. || angle(b, a, c) + angle(b, a, d) >= 170. {
                continue;
            }
            if dot(normal(*tri), normal(them)) < 0.9 {
                continue;
            }
            candidates.push(((at_c - 90.).abs() + (at_d - 90.).abs(), index as u32, other));
        }
    }
    candidates.sort_unstable_by(|x, y| x.0.total_cmp(&y.0).then((x.1, x.2).cmp(&(y.1, y.2))));
    let mut partner = vec![NONE; triangles.len()];
    for (_, t, u) in candidates {
        if partner[t as usize] == NONE && partner[u as usize] == NONE {
            partner[t as usize] = u;
            partner[u as usize] = t;
        }
    }
    let mut edges = Vec::with_capacity(triangles.len() * 3 / 2 + 8);
    for (index, tri) in triangles.iter().enumerate() {
        for i in 0..3 {
            let (a, b) = (tri[i], tri[(i + 1) % 3]);
            let (other, lowest) = neighbours(index, a, b);
            if lowest as usize != index {
                continue;
            }
            if other.is_some_and(|u| partner[index] == u) {
                continue;
            }
            edges.push([a.min(b), a.max(b)]);
        }
    }
    edges
}

/// What a wireframe shows.
enum Shape {
    Rebuilt(Arc<Mesh>),
    /// Model `model`'s triangles as they are in the document.
    Source {
        model: u64,
        /// The document's triangle and material counts when this was made.
        scene: (usize, usize),
    },
}

/// Everything a drawing needs, detached from the scene.
struct Request {
    topology: Arc<Topology>,
    positions: Arc<Vec<V3>>,
    projection: Projection,
    /// Top left of the view, in points.
    origin: egui::Pos2,
    pixels_per_point: f32,
    orthographic: bool,
    size: [usize; 2],
}

struct Drawn {
    image: egui::ColorImage,
    /// Edges whose middle is visible.
    visible: usize,
}

struct Job {
    key: Vec<u64>,
    cancel: Arc<AtomicBool>,
    result: mpsc::Receiver<Option<Drawn>>,
}

pub(super) struct Wireframe {
    shape: Shape,
    topology: Option<Arc<Topology>>,
    /// A model's own triangles being prepared in the background.
    preparing: Option<mpsc::Receiver<Topology>>,
    /// Positions for a pose key.
    positions: Option<(u64, Arc<Vec<V3>>)>,
    /// The model's triangles no longer line up with the welded vertices.
    stale: bool,
    texture: Option<egui::TextureHandle>,
    /// The view the texture was drawn for, and its visible edge count.
    drawn: Option<(Vec<u64>, usize)>,
    job: Option<Job>,
    /// Largest mesh drawn immediately.
    inline: usize,
}

impl Drop for Wireframe {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Wireframe {
    fn with(shape: Shape) -> Self {
        Self {
            shape,
            topology: None,
            preparing: None,
            positions: None,
            stale: false,
            texture: None,
            drawn: None,
            job: None,
            inline: INLINE,
        }
    }

    pub(super) fn rebuilt(mesh: &Arc<Mesh>) -> Self {
        let mut wireframe = Self::with(Shape::Rebuilt(mesh.clone()));
        wireframe.topology = Some(Arc::new(Topology::rebuilt(mesh)));
        wireframe
    }

    /// Only the UV seams of rebuilt `mesh`: edges whose two sides have
    /// different UVs, and open edges.
    pub(super) fn seams(mesh: &Arc<Mesh>) -> Self {
        let mut wireframe = Self::with(Shape::Rebuilt(mesh.clone()));
        let mut topology = Topology::rebuilt(mesh);
        topology.edges = seam_edges(mesh);
        topology.color = SEAM_COLOR;
        wireframe.topology = Some(Arc::new(topology));
        wireframe
    }

    /// Model `model`'s own triangles in `doc`.
    pub(super) fn source(doc: &Document, model: u64) -> Self {
        Self::source_within(doc, model, INLINE)
    }

    /// As [`Wireframe::source`], preparing in the background above `inline`
    /// triangles.
    fn source_within(doc: &Document, model: u64, inline: usize) -> Self {
        let mut wireframe = Self::with(Shape::Source {
            model,
            scene: (doc.triangles.len(), doc.materials.len()),
        });
        wireframe.inline = inline;
        let member = members(doc, model);
        let triangles: Vec<[V3; 3]> = doc
            .triangles
            .iter()
            .filter(|t| member[t.material])
            .map(|t| t.positions)
            .collect();
        if triangles.len() <= inline {
            wireframe.topology = Some(Arc::new(Topology::source(&triangles)));
        } else {
            let (sender, receiver) = mpsc::channel();
            let spawned = std::thread::Builder::new()
                .name("beaver-wireframe".into())
                .spawn(move || {
                    let _ = sender.send(Topology::source(&triangles));
                });
            if spawned.is_ok() {
                wireframe.preparing = Some(receiver);
            }
        }
        wireframe
    }

    /// Whether this wireframe shows rebuilt `mesh`.
    pub(super) fn shows_rebuilt(&self, mesh: &Arc<Mesh>) -> bool {
        matches!(&self.shape, Shape::Rebuilt(shown) if Arc::ptr_eq(shown, mesh))
    }

    /// Whether this wireframe shows model `id`'s own triangles as they are in
    /// `doc`. Positions are read again when drawing; a change in the scene's
    /// triangle or material count means the model may have been edited.
    pub(super) fn shows_source(&self, doc: &Document, id: u64) -> bool {
        !self.stale
            && matches!(&self.shape, Shape::Source { model, scene, .. }
                if *model == id && *scene == (doc.triangles.len(), doc.materials.len()))
    }

    /// Total edges and edges visible in the last drawing.
    #[cfg(test)]
    pub(super) fn counts(&self) -> (usize, usize) {
        (
            self.topology.as_ref().map_or(0, |t| t.edges.len()),
            self.drawn.as_ref().map_or(0, |d| d.1),
        )
    }

    /// Draw a rebuilt result.
    pub(super) fn draw_rebuilt(
        &mut self,
        painter: &egui::Painter,
        view: &ViewportView<'_>,
        record: &Rebuilt,
        now: &Model,
    ) {
        // An animated model's pose changes without its transform changing.
        let pose = record.posed.as_ref().map_or(0, |p| Arc::as_ptr(p) as u64);
        let pose = transform_key(now, pose);
        self.draw(painter, view, pose, |_| Some(record.positions(now)));
    }

    /// Draw the model's own triangles as they are in the document.
    pub(super) fn draw_source(
        &mut self,
        painter: &egui::Painter,
        view: &ViewportView<'_>,
        now: &Model,
    ) {
        let doc = view.doc;
        let Shape::Source { model, .. } = self.shape else {
            return;
        };
        // The document's triangles move in place for transforms and are laid
        // down again for each animation pose.
        let mut pose = (doc.triangles.as_ptr() as u64) ^ ((doc.triangles.len() as u64) << 40);
        for animation in &doc.animations {
            pose = pose.rotate_left(7) ^ animation.take as u64 ^ animation.frame.to_bits();
        }
        let pose = transform_key(now, pose);
        let tolerance = 1e-6 * doc.bounds().1.max(1e-12);
        self.draw(painter, view, pose, |topology| {
            let member = members(doc, model);
            let mut positions = vec![[f32::NAN; 3]; topology.vertices];
            let mut corner = topology.corners.iter();
            for t in doc.triangles.iter().filter(|t| member[t.material]) {
                for p in t.positions {
                    let v = *corner.next()? as usize;
                    // Corners welded together must still coincide; if not,
                    // the triangles were reordered (a new animation pose).
                    if !positions[v][0].is_nan()
                        && (0..3).any(|i| (positions[v][i] - p[i]).abs() > tolerance)
                    {
                        return None;
                    }
                    positions[v] = p;
                }
            }
            Some(positions)
        });
    }

    fn draw(
        &mut self,
        painter: &egui::Painter,
        view: &ViewportView<'_>,
        pose: u64,
        read: impl FnOnce(&Topology) -> Option<Vec<V3>>,
    ) {
        let ctx = painter.ctx();
        if let Some(preparing) = &self.preparing {
            match preparing.try_recv() {
                Ok(topology) => {
                    self.topology = Some(Arc::new(topology));
                    self.preparing = None;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.preparing = None;
                    return;
                }
            }
        }
        let Some(topology) = self.topology.clone() else {
            return;
        };
        if self.positions.as_ref().map(|p| p.0) != Some(pose) {
            match read(&topology) {
                Some(positions) => self.positions = Some((pose, Arc::new(positions))),
                None => {
                    // Made again from the document on the next frame.
                    self.stale = true;
                    return;
                }
            }
        }
        let Some((_, positions)) = self.positions.clone() else {
            return;
        };
        let rect = view.rect;
        let pixels_per_point = ctx.pixels_per_point();
        let size = [
            (rect.width() * pixels_per_point).ceil().max(0.) as usize,
            (rect.height() * pixels_per_point).ceil().max(0.) as usize,
        ];
        if size[0] == 0 || size[1] == 0 {
            return;
        }
        let camera = view.camera();
        let (center, extent) = view.doc.bounds();
        let mut key: Vec<u64> = [
            camera.yaw,
            camera.pitch,
            camera.roll,
            camera.distance,
            camera.pan[0],
            camera.pan[1],
            rect.min.x,
            rect.min.y,
            rect.max.x,
            rect.max.y,
            pixels_per_point,
            f32::from(u8::from(view.orthographic())),
            view.focal(),
            extent,
        ]
        .into_iter()
        .chain(center)
        .chain(camera.target)
        .map(|v| u64::from(v.to_bits()))
        .collect();
        key.push(pose);

        if let Some(job) = &self.job
            && let Ok(result) = job.result.try_recv()
        {
            let key = job.key.clone();
            self.job = None;
            if let Some(drawn) = result {
                self.show(ctx, key, drawn);
            }
        }
        if self.drawn.as_ref().map(|d| &d.0) != Some(&key) {
            let request = Request {
                topology: topology.clone(),
                positions,
                projection: view.projection(),
                origin: rect.min,
                pixels_per_point,
                orthographic: view.orthographic(),
                size,
            };
            let size = topology.triangles.len() + topology.edges.len();
            if size <= self.inline {
                let started = std::time::Instant::now();
                if let Some(drawn) = render(&request, &AtomicBool::new(false)) {
                    self.show(ctx, key.clone(), drawn);
                }
                // Too slow to keep up with the camera here (a slow machine or
                // an unoptimized build): draw in the background from now on.
                if started.elapsed() > std::time::Duration::from_millis(12) {
                    self.inline = size.saturating_sub(1);
                }
            } else if let Some(running) = &self.job {
                // One drawing at a time: stop one made for an earlier view;
                // the next starts once it has wound down.
                if running.key != key {
                    running.cancel.store(true, Ordering::Relaxed);
                }
            } else {
                let cancel = Arc::new(AtomicBool::new(false));
                let (sender, receiver) = mpsc::channel();
                let (stop, repaint) = (cancel.clone(), ctx.clone());
                let spawned = std::thread::Builder::new()
                    .name("beaver-wireframe".into())
                    .spawn(move || {
                        let drawn = render(&request, &stop);
                        let _ = sender.send(drawn);
                        repaint.request_repaint();
                    });
                if spawned.is_ok() {
                    self.job = Some(Job {
                        key: key.clone(),
                        cancel,
                        result: receiver,
                    });
                }
            }
        }
        if self.job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        // Only a drawing made for this exact view lines up with the model.
        if let (Some(texture), Some((drawn, _))) = (&self.texture, &self.drawn)
            && *drawn == key
        {
            let uv = egui::Rect::from_min_max(
                egui::pos2(0., 0.),
                egui::pos2(
                    rect.width() * pixels_per_point / size[0] as f32,
                    rect.height() * pixels_per_point / size[1] as f32,
                ),
            );
            painter.image(texture.id(), rect, uv, egui::Color32::WHITE);
        }
    }

    fn show(&mut self, ctx: &egui::Context, key: Vec<u64>, drawn: Drawn) {
        let options = egui::TextureOptions::LINEAR;
        match &mut self.texture {
            Some(texture) => texture.set(drawn.image, options),
            None => {
                self.texture =
                    Some(ctx.load_texture("auto-retopology-wireframe", drawn.image, options));
            }
        }
        self.drawn = Some((key, drawn.visible));
    }
}

/// Edges of `mesh` where the UVs on either side differ, or that only one
/// polygon has.
fn seam_edges(mesh: &Mesh) -> Vec<[u32; 2]> {
    // Each side's edge, lower vertex first, with the UVs at its two ends.
    let mut sides: Vec<(u64, [u32; 4])> = Vec::with_capacity(mesh.polygons.len() * 4);
    for polygon in &mesh.polygons {
        let n = polygon.sides as usize;
        for i in 0..n {
            let (a, b) = (polygon.vertices[i], polygon.vertices[(i + 1) % n]);
            let (ua, ub) = (polygon.corners[i].uv, polygon.corners[(i + 1) % n].uv);
            let (low, high, ul, uh) = if a < b {
                (a, b, ua, ub)
            } else {
                (b, a, ub, ua)
            };
            let key = (u64::from(low) << 32) | u64::from(high);
            sides.push((key, [ul[0], ul[1], uh[0], uh[1]].map(f32::to_bits)));
        }
    }
    sides.sort_unstable_by_key(|s| s.0);
    let mut seams = Vec::new();
    let mut run = 0;
    while run < sides.len() {
        let end = (run..sides.len())
            .find(|&k| sides[k].0 != sides[run].0)
            .unwrap_or(sides.len());
        if end - run != 2 || sides[run].1 != sides[run + 1].1 {
            let key = sides[run].0;
            seams.push([(key >> 32) as u32, key as u32]);
        }
        run = end;
    }
    seams
}

fn members(doc: &Document, model: u64) -> Vec<bool> {
    let mut member = vec![false; doc.materials.len()];
    for s in rebuilt::model_slots(doc, model) {
        member[s] = true;
    }
    member
}

fn transform_key(now: &Model, pose: u64) -> u64 {
    now.translation
        .into_iter()
        .chain(now.rotation)
        .chain(now.scale)
        .chain(now.pivot)
        .fold(pose, |key, v| key.rotate_left(11) ^ u64::from(v.to_bits()))
}

/// Draw the wireframe of `request` into an image, or `None` if cancelled.
fn render(request: &Request, cancel: &AtomicBool) -> Option<Drawn> {
    let [width, height] = request.size;
    if width.checked_mul(height)? > 64_000_000 {
        return None;
    }
    let Request {
        topology,
        positions,
        projection,
        origin,
        pixels_per_point: scale,
        orthographic: ortho,
        ..
    } = request;
    if positions.len() != topology.vertices {
        return None;
    }
    let threads = threads();

    // Pixel position and view depth per vertex.
    let chunk = positions.len().div_ceil(threads).max(1);
    let points: Vec<Option<[f32; 3]>> = std::thread::scope(|scope| {
        let handles: Vec<_> = positions
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .map(|&p| {
                            let v = projection.view_point(p);
                            projection
                                .screen(v)
                                .map(|s| [(s.x - origin.x) * scale, (s.y - origin.y) * scale, v[2]])
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });
    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    // Bands of rows, one per thread; each takes the triangles and edges
    // that reach its rows (plus one row either side for the depth test).
    let bands = threads.min(height).max(1);
    let rows = height.div_ceil(bands);
    let band_of = |y: f32| ((y.max(0.) as usize) / rows).min(bands - 1);
    let mut band_triangles: Vec<Vec<u32>> = vec![Vec::new(); bands];
    let mut band_edges: Vec<Vec<u32>> = vec![Vec::new(); bands];
    let span = |ys: &[f32]| -> Option<(usize, usize)> {
        let low = ys.iter().copied().fold(f32::INFINITY, f32::min) - 2.;
        let high = ys.iter().copied().fold(f32::NEG_INFINITY, f32::max) + 2.;
        (high >= 0. && low < height as f32).then(|| (band_of(low), band_of(high)))
    };
    for (index, t) in topology.triangles.iter().enumerate() {
        let Some(c) = t
            .iter()
            .map(|&v| points[v as usize])
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        if let Some((first, last)) = span(&[c[0][1], c[1][1], c[2][1]]) {
            for band in &mut band_triangles[first..=last] {
                band.push(index as u32);
            }
        }
    }
    for (index, e) in topology.edges.iter().enumerate() {
        let (Some(a), Some(b)) = (points[e[0] as usize], points[e[1] as usize]) else {
            continue;
        };
        if let Some((first, last)) = span(&[a[1], b[1]]) {
            for band in &mut band_edges[first..=last] {
                band.push(index as u32);
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let ortho = *ortho;
    // Interpolated depth: linear for orthographic, perspective-correct otherwise.
    let mix = move |depths: &[f32], weights: &[f32]| -> f32 {
        if ortho {
            depths.iter().zip(weights).map(|(d, w)| d * w).sum()
        } else {
            1. / depths.iter().zip(weights).map(|(d, w)| w / d).sum::<f32>()
        }
    };
    let visible_edges = AtomicUsize::new(0);
    let mut pixels = vec![[0_u8; 4]; width * height];
    let cancelled = std::thread::scope(|scope| {
        let handles: Vec<_> = pixels
            .chunks_mut(rows * width)
            .enumerate()
            .map(|(band, out)| {
                let (points, band_triangles, band_edges) = (&points, &band_triangles, &band_edges);
                let visible_edges = &visible_edges;
                scope.spawn(move || {
                    let y0 = band * rows;
                    let y1 = (y0 + out.len() / width).min(height);
                    // Depth rows y0 - 1 ..= y1, so the 3 x 3 test sees across bands.
                    let d0 = y0.saturating_sub(1);
                    let d1 = (y1 + 1).min(height);
                    let mut depth = vec![f32::INFINITY; (d1 - d0) * width];
                    for (n, &t) in band_triangles[band].iter().enumerate() {
                        if n % 65_536 == 0 && cancel.load(Ordering::Relaxed) {
                            return true;
                        }
                        let c = topology.triangles[t as usize].map(|v| points[v as usize]);
                        let [Some(a), Some(b), Some(c)] = c else {
                            continue;
                        };
                        let s = [[a[0], a[1]], [b[0], b[1]], [c[0], c[1]]];
                        let z = [a[2], b[2], c[2]];
                        let area = (s[1][0] - s[0][0]) * (s[2][1] - s[0][1])
                            - (s[1][1] - s[0][1]) * (s[2][0] - s[0][0]);
                        if area.abs() < 1e-9 {
                            continue;
                        }
                        let x_low = s
                            .iter()
                            .map(|p| p[0])
                            .fold(f32::INFINITY, f32::min)
                            .floor()
                            .max(0.) as usize;
                        let x_high = (s
                            .iter()
                            .map(|p| p[0])
                            .fold(f32::NEG_INFINITY, f32::max)
                            .ceil()
                            .max(0.) as usize)
                            .min(width);
                        let y_low = (s
                            .iter()
                            .map(|p| p[1])
                            .fold(f32::INFINITY, f32::min)
                            .floor()
                            .max(0.) as usize)
                            .max(d0);
                        let y_high = (s
                            .iter()
                            .map(|p| p[1])
                            .fold(f32::NEG_INFINITY, f32::max)
                            .ceil()
                            .max(0.) as usize)
                            .min(d1);
                        for y in y_low..y_high {
                            for x in x_low..x_high {
                                let p = [x as f32 + 0.5, y as f32 + 0.5];
                                let edge = |a: [f32; 2], b: [f32; 2]| {
                                    ((b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]))
                                        / area
                                };
                                let w = [edge(s[1], s[2]), edge(s[2], s[0]), edge(s[0], s[1])];
                                if w.iter().any(|w| *w < 0.) {
                                    continue;
                                }
                                let d = mix(&z, &w);
                                let cell = &mut depth[(y - d0) * width + x];
                                if d < *cell {
                                    *cell = d;
                                }
                            }
                        }
                    }
                    // A little absolute slack plus a fraction of distance.
                    let visible = |x: f32, y: f32, d: f32| -> bool {
                        let (x, y) = (x.floor() as isize, y.floor() as isize);
                        let mut farthest = f32::NEG_INFINITY;
                        for dy in -1..=1 {
                            for dx in -1..=1 {
                                let (cx, cy) = (x + dx, y + dy);
                                if cx < 0 || cy < 0 || cx >= width as isize || cy >= height as isize
                                {
                                    return true;
                                }
                                let cy = cy as usize;
                                if cy < d0 || cy >= d1 {
                                    continue;
                                }
                                farthest = farthest.max(depth[(cy - d0) * width + cx as usize]);
                            }
                        }
                        d <= farthest + 0.004 + 0.004 * d
                    };
                    let mut plot = |x: isize, y: isize, coverage: f32| {
                        if x < 0 || x >= width as isize || y < y0 as isize || y >= y1 as isize {
                            return;
                        }
                        let cell = &mut out[(y as usize - y0) * width + x as usize];
                        for (c, value) in cell.iter_mut().zip(topology.color) {
                            *c = (*c).max((value * coverage).round() as u8);
                        }
                    };
                    let mut visible_here = 0;
                    for (n, &e) in band_edges[band].iter().enumerate() {
                        if n % 65_536 == 0 && cancel.load(Ordering::Relaxed) {
                            return true;
                        }
                        let [a, b] = topology.edges[e as usize].map(|v| points[v as usize]);
                        let (Some(a), Some(b)) = (a, b) else {
                            continue;
                        };
                        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                        let steps = dx.abs().max(dy.abs()).ceil().clamp(1., 16_384.) as usize;
                        let middle = steps / 2;
                        for i in 0..=steps {
                            let t = i as f32 / steps as f32;
                            let (x, y) = (a[0] + dx * t, a[1] + dy * t);
                            let row = y.floor();
                            if row < y0 as f32 - 1. || row > y1 as f32 {
                                continue;
                            }
                            let d = mix(&[a[2], b[2]], &[1. - t, t]);
                            if !visible(x, y, d) {
                                continue;
                            }
                            if i == middle && (y0 as f32..y1 as f32).contains(&y) {
                                visible_here += 1;
                            }
                            // Spread each step over the two pixels across the line.
                            if dx.abs() >= dy.abs() {
                                let f = y - 0.5;
                                let low = f.floor();
                                plot(x.floor() as isize, low as isize, 1. - (f - low));
                                plot(x.floor() as isize, low as isize + 1, f - low);
                            } else {
                                let f = x - 0.5;
                                let low = f.floor();
                                plot(low as isize, y.floor() as isize, 1. - (f - low));
                                plot(low as isize + 1, y.floor() as isize, f - low);
                            }
                        }
                    }
                    visible_edges.fetch_add(visible_here, Ordering::Relaxed);
                    false
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or(true))
            .collect::<Vec<_>>()
            .contains(&true)
    });
    if cancelled || cancel.load(Ordering::Relaxed) {
        return None;
    }
    let bytes: Vec<u8> = pixels.into_iter().flatten().collect();
    Some(Drawn {
        image: egui::ColorImage::from_rgba_premultiplied([width, height], &bytes),
        visible: visible_edges.into_inner(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad_grid() -> Vec<Triangle> {
        // A 4 x 4 grid of quads, each split into two triangles.
        let point = |x: usize, y: usize| [x as f32, y as f32 * 1.3, 0.];
        let mut triangles = Vec::new();
        for y in 0..4 {
            for x in 0..4 {
                let quad = [
                    point(x, y),
                    point(x + 1, y),
                    point(x + 1, y + 1),
                    point(x, y + 1),
                ];
                for t in [[0, 1, 2], [0, 2, 3]] {
                    triangles.push(Triangle {
                        positions: t.map(|i| quad[i]),
                        normals: [[0., 0., 1.]; 3],
                        uv: [[0.; 2]; 3],
                        uv1: None,
                        colors: None,
                        material: 0,
                    });
                }
            }
        }
        triangles
    }

    #[test]
    fn split_quads_are_drawn_as_quads_and_triangles_stay_triangles() {
        let mut doc = Document::sphere();
        doc.triangles = quad_grid();
        crate::models::ensure(&mut doc);
        let grid = Wireframe::source(&doc, 0);
        // 2 x 4 x 5 grid lines, no diagonals.
        assert_eq!(grid.counts().0, 40);
        assert!(grid.shows_source(&doc, 0));
        doc.triangles.pop();
        assert!(!grid.shows_source(&doc, 0));

        // Near-equilateral triangles keep every edge.
        let mut doc = Document::sphere();
        let rim: Vec<V3> = (0..6)
            .map(|i| {
                let a = i as f32 * std::f32::consts::FRAC_PI_3;
                [a.cos(), a.sin(), 0.]
            })
            .collect();
        doc.triangles = (0..6)
            .map(|i| Triangle {
                positions: [[0., 0., 0.], rim[i], rim[(i + 1) % 6]],
                normals: [[0., 0., 1.]; 3],
                uv: [[0.; 2]; 3],
                uv1: None,
                colors: None,
                material: 0,
            })
            .collect();
        crate::models::ensure(&mut doc);
        assert_eq!(Wireframe::source(&doc, 0).counts().0, 12);
    }

    /// Draw until a picture for the current view is ready.
    fn settle(wireframe: &mut Wireframe, doc: &Document) -> usize {
        let ctx = egui::Context::default();
        let camera = crate::viewport::Camera::default();
        let rect = egui::Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(400., 300.));
        let now = crate::models::all(doc)[0].clone();
        let started = std::time::Instant::now();
        loop {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(rect),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let view = ViewportView::new(rect, doc, &camera, false, 50.);
                        wireframe.draw_source(ui.painter(), &view, &now);
                    });
                },
            );
            let images = output
                .shapes
                .iter()
                .filter(|s| matches!(&s.shape, egui::Shape::Mesh(m) if m.texture_id != egui::TextureId::default()))
                .count();
            if images > 0 {
                return images;
            }
            assert!(started.elapsed().as_secs() < 60, "no drawing arrived");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn large_meshes_are_prepared_and_drawn_in_the_background() {
        let mut doc = Document::sphere();
        crate::models::ensure(&mut doc);
        // Treat everything as large: preparing and drawing both go to threads.
        let mut wireframe = Wireframe::source_within(&doc, 0, 0);
        assert!(wireframe.preparing.is_some());
        assert_eq!(settle(&mut wireframe, &doc), 1);
        let (edges, visible) = wireframe.counts();
        assert!(
            edges > 0 && visible > 0 && visible < edges,
            "{visible} of {edges}"
        );
        // The same view drawn immediately gives the same picture.
        let mut inline = Wireframe::source(&doc, 0);
        settle(&mut inline, &doc);
        assert_eq!(inline.counts(), wireframe.counts());
    }
}
