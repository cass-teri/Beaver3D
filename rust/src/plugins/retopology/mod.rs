//! Auto Retopology: rebuild a model as evenly spaced quads or triangles.
//!
//! The remesher runs on a background thread from a copy of the model. The
//! result replaces the model's triangles in place, keeping its material slots,
//! UVs and transform. The original is kept in the document (and so in saved
//! projects) until Revert restores it. Running again always starts from the
//! original, so settings can be tuned without compounding. Animated models
//! keep their animation: every pose is carried onto the rebuilt surface.

mod field;
mod overlay;
mod remesh;
mod spatial;
mod symmetry;

use super::{Host, Manifest, Plugin, ViewportView};
use crate::{
    document::*,
    models,
    panel_icons::Icon,
    panel_widgets as controls,
    rebuilt::{self, Mesh, Rebuilt},
    section,
};
use eframe::egui::{self, RichText};
use remesh::{Binding, Control, Failure, Params, Plane, Remeshed};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    io::Write as _,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Instant,
};

pub(crate) const MANIFEST: Manifest = Manifest {
    id: "auto_retopology",
    name: "Auto Retopology",
    version: "1.1.0",
    description: "Rebuild a model as clean quads or triangles whose edge loops follow its \
                  shape. Keeps sharp edges, open borders, material regions, UV seams and \
                  animation; optional symmetry and curvature-adaptive density.",
    icon: Icon::Retopology,
};

pub(crate) fn create() -> Box<dyn Plugin> {
    Box::<Retopology>::default()
}

const TARGET_FACES: std::ops::RangeInclusive<u32> = 100..=200_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Output {
    Quads,
    Triangles,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Symmetry {
    #[default]
    Off,
    X,
    Y,
    Z,
}

impl Symmetry {
    fn axis(self) -> Option<usize> {
        match self {
            Self::Off => None,
            Self::X => Some(0),
            Self::Y => Some(1),
            Self::Z => Some(2),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    target_faces: u32,
    output: Output,
    /// Quads: steer edge loops with a field along borders, creases and curvature.
    guide_loops: bool,
    /// How strongly guided loops follow principal curvature, 0 to 1.
    follow_curvature: f32,
    /// How much face size follows curvature, 0 (uniform) to 1.
    adaptive_density: f32,
    symmetry: Symmetry,
    keep_sharp_edges: bool,
    sharp_angle: f32,
    keep_uv_seams: bool,
    iterations: u32,
    smoothing: f32,
    show_wireframe: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            target_faces: 5_000,
            output: Output::Quads,
            guide_loops: true,
            follow_curvature: 0.5,
            adaptive_density: 0.3,
            symmetry: Symmetry::Off,
            keep_sharp_edges: true,
            sharp_angle: 40.,
            keep_uv_seams: true,
            iterations: 8,
            smoothing: 0.6,
            show_wireframe: true,
        }
    }
}

impl Settings {
    fn sanitized(mut self) -> Self {
        let finite = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
        self.target_faces = self
            .target_faces
            .clamp(*TARGET_FACES.start(), *TARGET_FACES.end());
        self.sharp_angle = finite(self.sharp_angle, 40.).clamp(5., 90.);
        self.iterations = self.iterations.clamp(1, 30);
        self.smoothing = finite(self.smoothing, 0.6).clamp(0.05, 1.);
        self.follow_curvature = finite(self.follow_curvature, 0.5).clamp(0., 1.);
        self.adaptive_density = finite(self.adaptive_density, 0.3).clamp(0., 1.);
        self
    }

    fn params(&self, model: &models::Model) -> Params {
        Params {
            target_faces: self.target_faces as usize,
            quads: self.output == Output::Quads,
            sharp_angle: self.keep_sharp_edges.then_some(self.sharp_angle),
            keep_uv_seams: self.keep_uv_seams,
            iterations: self.iterations as usize,
            smoothing: self.smoothing,
            flow: (self.output == Output::Quads && self.guide_loops)
                .then_some(self.follow_curvature),
            adaptivity: self.adaptive_density,
            symmetry: self
                .symmetry
                .axis()
                .map(|axis| mirror_planes(model, axis))
                .unwrap_or_default(),
        }
    }
}

/// Candidate mirror planes across the model's own `axis`: through its import
/// origin and through the centre of its bounds. The remesher uses whichever
/// the model is more symmetric about.
fn mirror_planes(model: &models::Model, axis: usize) -> Vec<Plane> {
    let mut unit_axis = [0.; 3];
    unit_axis[axis] = 1.;
    let normal = unit(models::rotate_vector(unit_axis, model.rotation)).map(f64::from);
    let mut planes: Vec<Plane> = Vec::new();
    for offset in [0., model.pivot[axis]] {
        let mut rest = model.pivot;
        rest[axis] = offset;
        let plane = Plane {
            point: model.transform_point(rest).map(f64::from),
            normal,
        };
        if !planes
            .iter()
            .any(|p| (p.distance(plane.point)).abs() < 1e-9)
        {
            planes.push(plane);
        }
    }
    planes
}

/// What the background thread hands back.
struct Rebuild {
    result: Remeshed,
    binding: Option<Binding>,
    original: Vec<u8>,
    animated: Vec<u8>,
    source_signature: u64,
}

struct Job {
    model: u64,
    /// Model transform that `original` and the result are expressed in.
    state: models::Model,
    original_count: usize,
    /// Signature of the scene's copy of the model when the job started.
    signature: u64,
    symmetry: Symmetry,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<(f32, String)>>,
    result: mpsc::Receiver<Result<Rebuild, Failure>>,
    started: Instant,
}

/// What kind of model the panel is about to rebuild.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Plain,
    Animated,
    ImageLayer,
}

#[derive(Default)]
struct Retopology {
    settings: Settings,
    job: Option<Job>,
    message: Option<String>,
    chosen: Option<u64>,
    followed: Option<u64>,
    counts: ((usize, usize, usize), HashMap<u64, usize>),
    /// Scene identity when records were last checked, and the models with valid ones.
    checked: (usize, usize, usize),
    valid: Vec<u64>,
    /// The model whose wireframe is drawn.
    shown: Option<u64>,
    wireframe: Option<overlay::Wireframe>,
}

fn find_model(doc: &Document, id: u64) -> Option<models::Model> {
    models::all(doc).into_iter().find(|m| m.id == id)
}

fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn describe(mesh: &Mesh) -> String {
    let quads = mesh.quad_count();
    let triangles = mesh.polygons.len() - quads;
    match (quads, triangles) {
        (0, t) => format!("{} triangles", thousands(t)),
        (q, 0) => format!("{} quads", thousands(q)),
        (q, t) => format!("{} quads + {} triangles", thousands(q), thousands(t)),
    }
}

impl Retopology {
    /// Models that can be rebuilt, with triangle counts and kind.
    fn eligible(&mut self, doc: &Document) -> Vec<(models::Model, usize, Kind)> {
        let key = (
            doc.triangles.as_ptr() as usize,
            doc.triangles.len(),
            doc.materials.len(),
        );
        if self.counts.0 != key {
            let mut counts = HashMap::new();
            let owner: Vec<Option<u64>> = doc
                .materials
                .iter()
                .map(|m| models::read(m).map(|m| m.id))
                .collect();
            for t in &doc.triangles {
                if let Some(id) = owner[t.material] {
                    *counts.entry(id).or_insert(0) += 1;
                }
            }
            self.counts = (key, counts);
        }
        models::all(doc)
            .into_iter()
            .filter_map(|model| {
                let count = self.counts.1.get(&model.id).copied().unwrap_or(0);
                if count == 0 {
                    return None;
                }
                let slots = rebuilt::model_slots(doc, model.id);
                let kind = if slots
                    .iter()
                    .any(|&s| crate::plates::is_plate(&doc.materials[s]))
                {
                    Kind::ImageLayer
                } else if rebuilt::animations_of(doc, &slots).is_empty() {
                    Kind::Plain
                } else {
                    Kind::Animated
                };
                Some((model, count, kind))
            })
            .collect()
    }

    /// Recheck which records still match the scene after it changed, and
    /// forget the rest.
    fn check_records(&mut self, host: &mut Host<'_>) {
        let doc = host.document();
        let key = (
            doc.triangles.as_ptr() as usize,
            doc.triangles.len(),
            doc.rebuilt.len() << 32 ^ doc.materials.len(),
        );
        if key == self.checked {
            return;
        }
        host.prune_rebuilt();
        let doc = host.document();
        self.valid = doc
            .rebuilt
            .iter()
            .map(|r| r.model)
            .filter(|&id| rebuilt::find(doc, id).is_some())
            .collect();
        self.checked = (
            doc.triangles.as_ptr() as usize,
            doc.triangles.len(),
            doc.rebuilt.len() << 32 ^ doc.materials.len(),
        );
    }

    fn record<'a>(&self, doc: &'a Document, id: u64) -> Option<&'a Rebuilt> {
        self.valid
            .contains(&id)
            .then(|| doc.rebuilt.iter().find(|r| r.model == id))
            .flatten()
    }

    fn start(&mut self, host: &mut Host<'_>, model: &models::Model) {
        let (original, animated) = match host.original_triangles(model.id) {
            Ok(found) => found,
            Err(error) => {
                self.message = Some(error);
                return;
            }
        };
        if original.is_empty() {
            self.message = Some("The model has no triangles.".into());
            return;
        }
        let doc = host.document();
        let slots = rebuilt::model_slots(doc, model.id);
        let signature = rebuilt::model_signature(doc, model.id);
        let params = self.settings.params(model);
        let sharp = params.sharp_angle;
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0., "Starting".to_owned())));
        let (sender, receiver) = mpsc::channel();
        let ctx = host.egui().clone();
        let original_count = original.len();
        let input = (original, animated, slots, cancel.clone(), progress.clone());
        let spawned = std::thread::Builder::new()
            .name("beaver-retopology".into())
            .spawn(move || {
                let (triangles, animated, slots, cancel, progress) = input;
                let report = |fraction: f32, label: &str| {
                    if let Ok(mut state) = progress.lock() {
                        *state = (fraction, label.to_owned());
                    }
                    ctx.request_repaint();
                };
                let control = Control {
                    cancel: &cancel,
                    progress: &report,
                };
                let outcome = remesh::remesh(&triangles, &params, &control).and_then(|result| {
                    report(0.96, "Saving the original");
                    let binding = animated
                        .iter()
                        .any(|&a| a)
                        .then(|| remesh::bind(&triangles, &result.mesh.positions, sharp));
                    if cancel.load(Ordering::Relaxed) {
                        return Err(Failure::Cancelled);
                    }
                    Ok(Rebuild {
                        binding,
                        original: rebuilt::pack_triangles(&triangles, &slots),
                        animated: rebuilt::pack_flags(&animated),
                        source_signature: rebuilt::signature(&slots, triangles.iter()),
                        result,
                    })
                });
                // The receiver is gone if the plugin was turned off meanwhile.
                let _ = sender.send(outcome);
                ctx.request_repaint();
            });
        if let Err(error) = spawned {
            self.message = Some(format!("Could not start retopology: {error}"));
            return;
        }
        self.message = None;
        self.job = Some(Job {
            model: model.id,
            state: model.clone(),
            original_count,
            signature,
            symmetry: self.settings.symmetry,
            cancel,
            progress,
            result: receiver,
            started: Instant::now(),
        });
    }

    fn cancel(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
            self.message = Some("Retopology cancelled.".into());
        }
    }

    fn poll(&mut self, host: &mut Host<'_>) {
        let Some(job) = &self.job else {
            return;
        };
        let outcome = match job.result.try_recv() {
            Ok(outcome) => outcome,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(Failure::Invalid("Retopology stopped unexpectedly.".into()))
            }
        };
        let Some(job) = self.job.take() else {
            return;
        };
        match outcome {
            Err(Failure::Cancelled) => self.message = Some("Retopology cancelled.".into()),
            Err(Failure::Invalid(error)) => self.message = Some(error),
            Ok(rebuild) => self.apply(host, job, rebuild),
        }
    }

    fn apply(&mut self, host: &mut Host<'_>, job: Job, rebuild: Rebuild) {
        if host.busy() {
            self.message =
                Some("An import started while retopologizing. Run it again afterwards.".into());
            return;
        }
        let doc = host.document();
        let Some(now) = find_model(doc, job.model) else {
            self.message = Some("The model was removed while retopologizing.".into());
            return;
        };
        if rebuilt::model_signature(doc, job.model) != job.signature {
            self.message = Some("The model changed while retopologizing. Run it again.".into());
            return;
        }
        let slots = rebuilt::model_slots(doc, job.model);
        let Rebuild {
            result,
            binding,
            original,
            animated,
            source_signature,
        } = rebuild;
        let mut mesh = result.mesh;
        // Records keep material slots relative to the model.
        let Some(relative) = mesh
            .polygons
            .iter()
            .map(|p| slots.iter().position(|&s| s == p.material))
            .collect::<Option<Vec<usize>>>()
        else {
            self.message = Some("The model's materials changed while retopologizing.".into());
            return;
        };
        let mut triangles = mesh.triangles();
        rebuilt::retarget(&mut triangles, &job.state, &now);
        for (polygon, slot) in mesh.polygons.iter_mut().zip(relative) {
            polygon.material = slot;
        }
        let seconds = job.started.elapsed().as_secs_f32();
        let mut summary = describe(&mesh);
        if let Some((_, asymmetry)) = result.mirror {
            let axis = match job.symmetry {
                Symmetry::X => "X",
                Symmetry::Y => "Y",
                _ => "Z",
            };
            summary.push_str(&format!(" · mirrored across {axis}"));
            if asymmetry > 0.01 {
                summary.push_str(&format!(" ({:.0}% asymmetric)", asymmetry * 100.));
            }
        }
        let mut notes = Vec::new();
        if result.noisy {
            notes.push(
                "Sharp edges were ignored: the surface is too rough for them. \
                 Turn off Sharp edges for scans and sculpts.",
            );
        }
        if !result.guided && self.settings.guide_loops && self.settings.output == Output::Quads {
            notes.push(
                "Edge loops could not follow this surface cleanly, so quads were paired freely.",
            );
        }
        let record = Rebuilt {
            model: job.model,
            placement: job.state,
            slots: slots.len(),
            signature: 0,
            source_signature,
            original_count: job.original_count,
            original: Arc::new(original),
            animated: Arc::new(animated),
            mesh: Arc::new(mesh),
            binding: binding.map(Arc::new),
            summary,
            seconds,
            posed: None,
            decoded: Default::default(),
        };
        let summary = record.summary.clone();
        let original_count = record.original_count;
        match host.install_rebuilt(record, triangles) {
            Ok(()) => {
                host.set_status(format!(
                    "Retopologized {} · {} triangles → {summary} · {seconds:.1} s",
                    now.name,
                    thousands(original_count),
                ));
                self.message = (!notes.is_empty()).then(|| notes.join(" "));
                self.checked = (0, 0, 0);
            }
            Err(error) => self.message = Some(error),
        }
    }

    fn revert(&mut self, host: &mut Host<'_>, id: u64) {
        let name = find_model(host.document(), id)
            .map(|m| m.name)
            .unwrap_or_default();
        match host.revert_rebuilt(id) {
            Ok(()) => {
                host.set_status(format!("Restored the original {name}"));
                self.message = None;
                self.checked = (0, 0, 0);
            }
            Err(error) => self.message = Some(error),
        }
    }

    fn export(&mut self, host: &mut Host<'_>, id: u64) {
        let doc = host.document();
        let (Some(record), Some(now)) = (self.record(doc, id), find_model(doc, id)) else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Wavefront OBJ", &["obj"])
            .set_file_name(format!("{} retopo.obj", now.name))
            .save_file()
        else {
            return;
        };
        let names: Vec<String> = rebuilt::model_slots(doc, id)
            .iter()
            .map(|&s| {
                doc.materials[s]["name"]
                    .as_str()
                    .unwrap_or("Surface")
                    .to_owned()
            })
            .collect();
        match write_obj(
            &path,
            &record.mesh,
            &record.positions(&now),
            &now.name,
            &names,
        ) {
            Ok(()) => host.set_status(format!("Exported {}", path.display())),
            Err(error) => self.message = Some(format!("Could not export OBJ: {error}")),
        }
    }
}

/// Polygonal OBJ with per-corner UVs and normals, grouped by material.
/// `materials` names the mesh's (model-relative) material slots.
fn write_obj(
    path: &Path,
    mesh: &Mesh,
    positions: &[V3],
    name: &str,
    materials: &[String],
) -> std::io::Result<()> {
    let clean = |s: &str| -> String {
        let s: String = s
            .chars()
            .map(|c| if c.is_whitespace() { '_' } else { c })
            .collect();
        if s.is_empty() { "Surface".into() } else { s }
    };
    let mut out = std::io::BufWriter::new(std::fs::File::create(path)?);
    writeln!(out, "# Beaver3D Auto Retopology {}", MANIFEST.version)?;
    writeln!(out, "o {}", clean(name))?;
    for p in positions {
        writeln!(out, "v {} {} {}", p[0], p[1], p[2])?;
    }
    let mut uvs: HashMap<[u32; 2], usize> = HashMap::new();
    let mut normals: HashMap<[u32; 3], usize> = HashMap::new();
    let mut corners: Vec<(usize, usize)> = Vec::new();
    for polygon in &mesh.polygons {
        for corner in &polygon.corners[..polygon.sides as usize] {
            let next = uvs.len() + 1;
            let uv = *uvs.entry(corner.uv.map(f32::to_bits)).or_insert_with(|| {
                let _ = writeln!(out, "vt {} {}", corner.uv[0], corner.uv[1]);
                next
            });
            let next = normals.len() + 1;
            let normal = *normals
                .entry(corner.normal.map(f32::to_bits))
                .or_insert_with(|| {
                    let n = corner.normal;
                    let _ = writeln!(out, "vn {} {} {}", n[0], n[1], n[2]);
                    next
                });
            corners.push((uv, normal));
        }
    }
    let mut order: Vec<usize> = (0..mesh.polygons.len()).collect();
    order.sort_by_key(|&i| mesh.polygons[i].material);
    let mut offsets = Vec::with_capacity(mesh.polygons.len());
    let mut offset = 0;
    for polygon in &mesh.polygons {
        offsets.push(offset);
        offset += polygon.sides as usize;
    }
    let mut current = None;
    for i in order {
        let polygon = &mesh.polygons[i];
        if current != Some(polygon.material) {
            current = Some(polygon.material);
            let name = materials
                .get(polygon.material)
                .map_or("Surface".into(), |n| clean(n));
            writeln!(out, "usemtl {name}")?;
        }
        write!(out, "f")?;
        for (c, &v) in polygon.vertices().iter().enumerate() {
            let (uv, normal) = corners[offsets[i] + c];
            write!(out, " {}/{uv}/{normal}", v + 1)?;
        }
        writeln!(out)?;
    }
    out.flush()
}

impl Plugin for Retopology {
    fn state(&self) -> Value {
        serde_json::json!({"message":self.message,"job":self.job.as_ref().map(|j|serde_json::json!({"model":j.model,"progress":j.progress.lock().ok().map(|p|p.clone())}))})
    }

    fn control(
        &mut self,
        action: &str,
        args: &Value,
        host: &mut Host<'_>,
    ) -> Result<Value, String> {
        use super::mcp::application::path;
        if action == "cancel" {
            self.cancel();
            return Ok(self.state());
        }
        let id = args["model"].as_u64().ok_or("model must be an id.")?;
        let model = find_model(host.document(), id).ok_or("Model not found.")?;
        match action {
            "start" => {
                if self.job.is_some() {
                    return Err("Retopology is already running.".into());
                }
                self.start(host, &model);
                if self.job.is_none() {
                    return Err(self
                        .message
                        .clone()
                        .unwrap_or_else(|| "Retopology did not start.".into()));
                }
            }
            "revert" => {
                if self.job.is_some() {
                    return Err("Cancel retopology first.".into());
                }
                host.revert_rebuilt(id)?;
                self.checked = (0, 0, 0);
            }
            "export" => {
                let output = path(args, "path")?;
                if output.extension().and_then(|s| s.to_str()) != Some("obj") {
                    return Err("Use an .obj output path.".into());
                }
                let record = self
                    .record(host.document(), id)
                    .ok_or("Model has no rebuilt mesh to export.")?;
                let names = rebuilt::model_slots(host.document(), id)
                    .iter()
                    .map(|&i| {
                        host.document().materials[i]["name"]
                            .as_str()
                            .unwrap_or("Surface")
                            .to_owned()
                    })
                    .collect::<Vec<_>>();
                let temp = tempfile::NamedTempFile::new_in(
                    output.parent().ok_or("Output parent required.")?,
                )
                .map_err(|e| e.to_string())?;
                write_obj(
                    temp.path(),
                    &record.mesh,
                    &record.positions(&model),
                    &model.name,
                    &names,
                )
                .map_err(|e| e.to_string())?;
                temp.persist_noclobber(&output).map_err(|e| e.to_string())?;
            }
            _ => return Err("Unknown retopology action.".into()),
        }
        Ok(self.state())
    }

    fn load_settings(&mut self, settings: &Value) {
        self.settings = serde_json::from_value::<Settings>(settings.clone())
            .unwrap_or_default()
            .sanitized();
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or(Value::Null)
    }

    fn on_disable(&mut self, _host: &mut Host<'_>) {
        if let Some(job) = self.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn update(&mut self, host: &mut Host<'_>) {
        self.poll(host);
        if host.busy() {
            return;
        }
        self.check_records(host);
    }

    fn panel(&mut self, ui: &mut egui::Ui, host: &mut Host<'_>) {
        if !host.busy() {
            self.check_records(host);
        }
        let eligible = self.eligible(host.document());
        if host.selected_model() != self.followed {
            self.followed = host.selected_model();
            if let Some(id) = self.followed
                && eligible.iter().any(|(m, ..)| m.id == id)
            {
                self.chosen = Some(id);
            }
        }
        let target = self
            .chosen
            .and_then(|id| eligible.iter().find(|(m, ..)| m.id == id))
            .or(eligible.first())
            .cloned();
        self.shown = target.as_ref().map(|(m, ..)| m.id);

        section(ui, "MODEL");
        match &target {
            None => {
                ui.label(RichText::new("Import a model to retopologize it.").weak());
            }
            Some((model, count, kind)) => {
                egui::ComboBox::from_id_salt("retopology-model")
                    .width(ui.available_width())
                    .selected_text(&model.name)
                    .show_ui(ui, |ui| {
                        for (candidate, ..) in &eligible {
                            if ui
                                .selectable_label(candidate.id == model.id, &candidate.name)
                                .clicked()
                            {
                                self.chosen = Some(candidate.id);
                            }
                        }
                    });
                let source = self
                    .record(host.document(), model.id)
                    .map_or(*count, |r| r.original_count);
                let note = match kind {
                    Kind::Plain => String::new(),
                    Kind::Animated => " · animated: the rebuild follows every pose".into(),
                    Kind::ImageLayer => " · image layer".into(),
                };
                ui.label(
                    RichText::new(format!("Source: {} triangles{note}", thousands(source)))
                        .small()
                        .weak(),
                );
                ui.checkbox(&mut self.settings.show_wireframe, "Show wireframe")
                    .on_hover_text(
                        "Draw the model's edges over the 3D view: its own mesh before \
                         retopologizing, the rebuilt mesh after",
                    );
            }
        }

        let running = self.job.is_some();
        ui.add_enabled_ui(!running, |ui| {
            let settings = &mut self.settings;
            section(ui, "OUTPUT");
            ui.columns(2, |columns| {
                for (ui, (output, label, help)) in columns.iter_mut().zip([
                    (Output::Quads, "Quads", "All-quad mesh with clean edge flow"),
                    (Output::Triangles, "Triangles", "Evenly sized, near-equilateral triangles"),
                ]) {
                    if ui
                        .add_sized(
                            [ui.available_width(), 26.],
                            egui::Button::new(label).selected(settings.output == output),
                        )
                        .on_hover_text(help)
                        .clicked()
                    {
                        settings.output = output;
                    }
                }
            });
            ui.label(match settings.output {
                Output::Quads => "Target quads",
                Output::Triangles => "Target triangles",
            });
            controls::slider(
                ui,
                egui::Slider::new(&mut settings.target_faces, TARGET_FACES).logarithmic(true),
            )
            .on_hover_text("Approximate face count of the result");

            if settings.output == Output::Quads {
                section(ui, "EDGE FLOW");
                ui.checkbox(&mut settings.guide_loops, "Guide edge loops")
                    .on_hover_text(
                        "Lay quads on a field that runs along borders and creases and follows \
                         the surface's curvature, so loops wrap around forms as in hand-made \
                         topology. Off pairs triangles into quads without a plan.",
                    );
                if settings.guide_loops {
                    ui.label("Follow curvature");
                    controls::slider(
                        ui,
                        egui::Slider::new(&mut settings.follow_curvature, 0.0..=1.0),
                    )
                    .on_hover_text(
                        "0 keeps loops parallel to borders and creases only; 1 turns them along \
                         the directions in which the surface bends most and least",
                    );
                }
            }

            section(ui, "DENSITY");
            ui.label("Adaptive density");
            controls::slider(ui, egui::Slider::new(&mut settings.adaptive_density, 0.0..=1.0))
                .on_hover_text(
                    "0 makes every face the same size. Higher values pack smaller faces into \
                     tightly curved detail and use larger ones on flat areas, keeping the total \
                     near the target.",
                );

            section(ui, "SYMMETRY");
            ui.columns(4, |columns| {
                for (ui, (symmetry, label)) in columns.iter_mut().zip([
                    (Symmetry::Off, "Off"),
                    (Symmetry::X, "X"),
                    (Symmetry::Y, "Y"),
                    (Symmetry::Z, "Z"),
                ]) {
                    if ui
                        .add_sized(
                            [ui.available_width(), 24.],
                            egui::Button::new(label).selected(settings.symmetry == symmetry),
                        )
                        .on_hover_text(match symmetry {
                            Symmetry::Off => "Rebuild the whole model freely",
                            _ => {
                                "Mirror the topology across the model's own axis, through its \
                                 origin or centre, whichever it is more symmetric about. The \
                                 mirrored half still follows the real surface."
                            }
                        })
                        .clicked()
                    {
                        settings.symmetry = symmetry;
                    }
                }
            });

            section(ui, "PRESERVE");
            ui.checkbox(&mut settings.keep_sharp_edges, "Sharp edges")
                .on_hover_text("Keep creases sharper than the crease angle");
            if settings.keep_sharp_edges {
                ui.label("Crease angle");
                controls::slider(
                    ui,
                    egui::Slider::new(&mut settings.sharp_angle, 5.0..=90.0).suffix("°"),
                );
            }
            ui.checkbox(&mut settings.keep_uv_seams, "UV seams").on_hover_text(
                "Keep texture seams so UVs stay exact. Turn off for smoother flow on untextured sculpts.",
            );
            ui.label(
                RichText::new("Open borders and material borders are always kept.")
                    .small()
                    .weak(),
            );

            section(ui, "RELAX");
            ui.label("Smoothing passes");
            controls::slider(ui, egui::Slider::new(&mut settings.iterations, 1..=30));
            ui.label("Smoothing strength");
            controls::slider(ui, egui::Slider::new(&mut settings.smoothing, 0.05..=1.0));
            if controls::button(ui, "Reset settings").clicked() {
                *settings = Settings {
                    show_wireframe: settings.show_wireframe,
                    ..Settings::default()
                };
            }
        });

        ui.add_space(6.);
        if let Some(job) = &self.job {
            let (fraction, label) = job
                .progress
                .lock()
                .map(|p| p.clone())
                .unwrap_or((0., String::new()));
            ui.add(
                egui::ProgressBar::new(fraction)
                    .text(RichText::new(label).small())
                    .animate(true),
            );
            if controls::action(ui, true, controls::CANCEL, egui::Button::new("Cancel")).clicked() {
                self.cancel();
            }
        } else if let Some((model, ..)) = &target
            && controls::action(
                ui,
                !host.busy(),
                controls::PLUGIN,
                egui::Button::new(RichText::new("Retopologize").strong()),
            )
            .on_hover_text("Rebuild the model's surface. Revert restores the original.")
            .clicked()
        {
            self.start(host, model);
        }
        if let Some(message) = &self.message {
            ui.label(RichText::new(message).small().color(crate::ACCENT));
        }

        let mut revert = None;
        let mut export = None;
        if let Some((model, ..)) = &target
            && let Some(record) = self.record(host.document(), model.id)
        {
            ui.separator();
            section(ui, "RESULT");
            ui.label(format!(
                "{}: {} triangles → {}",
                model.name,
                thousands(record.original_count),
                record.summary
            ));
            ui.label(
                RichText::new(format!(
                    "{} vertices · {:.1} s · original saved with the project",
                    thousands(record.mesh.positions.len()),
                    record.seconds
                ))
                .small()
                .weak(),
            );
            ui.add_enabled_ui(self.job.is_none() && !host.busy(), |ui| {
                ui.columns(2, |columns| {
                    if controls::button(&mut columns[0], "Export OBJ…")
                        .on_hover_text("Save the result with its quads, UVs and normals")
                        .clicked()
                    {
                        export = Some(model.id);
                    }
                    if controls::button(&mut columns[1], "Revert")
                        .on_hover_text("Restore the original model")
                        .clicked()
                    {
                        revert = Some(model.id);
                    }
                });
            });
        }
        if let Some(id) = export {
            self.export(host, id);
        }
        if let Some(id) = revert {
            self.revert(host, id);
        }
    }

    fn viewport_overlay(&mut self, painter: &egui::Painter, view: &ViewportView<'_>) {
        if !self.settings.show_wireframe {
            return;
        }
        let Some(id) = self.shown else {
            return;
        };
        let Some(now) = find_model(view.doc, id) else {
            return;
        };
        // The rebuilt mesh once there is one, the model's own mesh before.
        match self.record(view.doc, id) {
            Some(record) => {
                if !self
                    .wireframe
                    .as_ref()
                    .is_some_and(|w| w.shows_rebuilt(&record.mesh))
                {
                    self.wireframe = Some(overlay::Wireframe::rebuilt(&record.mesh));
                }
                if let Some(wireframe) = &mut self.wireframe {
                    wireframe.draw_rebuilt(painter, view, record, &now);
                }
            }
            None => {
                if !self
                    .wireframe
                    .as_ref()
                    .is_some_and(|w| w.shows_source(view.doc, id))
                {
                    self.wireframe = Some(overlay::Wireframe::source(view.doc, id));
                }
                if let Some(wireframe) = &mut self.wireframe {
                    wireframe.draw_source(painter, view, &now);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{Host, Plugins};

    fn wait(plugin: &mut Retopology, host: &mut Host<'_>) {
        let started = Instant::now();
        while plugin.job.is_some() {
            assert!(started.elapsed().as_secs() < 120, "retopology timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
            plugin.update(host);
        }
    }

    fn rebuild(plugin: &mut Retopology, doc: &mut Document, id: u64) {
        let ctx = egui::Context::default();
        let mut host = Host::new(doc, Some(id), false, &ctx);
        let model = find_model(host.document(), id).unwrap();
        plugin.start(&mut host, &model);
        wait(plugin, &mut host);
        assert!(plugin.message.is_none(), "{:?}", plugin.message);
    }

    #[test]
    fn settings_round_trip_and_clamp() {
        let mut plugin = Retopology::default();
        plugin.load_settings(&serde_json::json!({"targetFaces": 5, "output": "triangles", "sharpAngle": 500, "smoothing": -1, "adaptiveDensity": 7, "followCurvature": -2, "symmetry": "y", "unknown": true}));
        assert_eq!(plugin.settings.target_faces, 100);
        assert_eq!(plugin.settings.output, Output::Triangles);
        assert_eq!(plugin.settings.sharp_angle, 90.);
        assert_eq!(plugin.settings.smoothing, 0.05);
        assert_eq!(plugin.settings.adaptive_density, 1.);
        assert_eq!(plugin.settings.follow_curvature, 0.);
        assert_eq!(plugin.settings.symmetry, Symmetry::Y);
        assert!(plugin.settings.keep_uv_seams);
        assert!(plugin.settings.guide_loops);
        let saved = plugin.settings();
        let mut again = Retopology::default();
        again.load_settings(&saved);
        assert_eq!(again.settings, plugin.settings);
        again.load_settings(&serde_json::json!("garbage"));
        assert_eq!(again.settings, Settings::default());
        // Preferences from version 1.0 load with the new options at defaults.
        again.load_settings(&serde_json::json!({"targetFaces": 800, "output": "quads"}));
        assert_eq!(again.settings.target_faces, 800);
        assert_eq!(again.settings.symmetry, Symmetry::Off);
        assert!(
            Plugins::load(None)
                .ids()
                .any(|id| id.as_str() == MANIFEST.id)
        );
    }

    #[test]
    fn mirror_planes_follow_the_model_transform() {
        let mut doc = Document::sphere();
        models::ensure(&mut doc);
        let id = models::all(&doc)[0].id;
        let model = find_model(&doc, id).unwrap();
        models::set_transform(
            &mut doc,
            id,
            add(model.position(), [3., 0., 0.]),
            [0., 90., 0.],
            [2., 1., 1.],
        )
        .unwrap();
        let moved = find_model(&doc, id).unwrap();
        let planes = mirror_planes(&moved, 0);
        assert!(!planes.is_empty());
        for plane in &planes {
            // Local X turned 90 degrees about Y points along world -Z.
            assert!(
                (plane.normal[2].abs() - 1.).abs() < 1e-5,
                "{:?}",
                plane.normal
            );
            // The rotated sphere is still symmetric about it.
            for t in doc.triangles.iter().take(200) {
                let p = t.positions[0].map(f64::from);
                let mirrored = plane.reflect(p);
                let r = (0..3)
                    .map(|i| (mirrored[i] - f64::from(moved.position()[i])).powi(2))
                    .sum::<f64>();
                let q = (0..3)
                    .map(|i| (p[i] - f64::from(moved.position()[i])).powi(2))
                    .sum::<f64>();
                assert!((r - q).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn retopologizes_moves_and_reverts_a_model() {
        let ctx = egui::Context::default();
        let mut doc = Document::sphere();
        models::ensure(&mut doc);
        let id = models::all(&doc)[0].id;
        let before = serde_json::to_value(&doc.triangles).unwrap();
        let mut plugin = Retopology::default();
        plugin.settings.target_faces = 600;
        {
            let mut host = Host::new(&mut doc, Some(id), false, &ctx);
            let model = find_model(host.document(), id).unwrap();
            plugin.start(&mut host, &model);
            wait(&mut plugin, &mut host);
            assert!(host.finish().scene_changed);
        }
        let record = doc
            .rebuilt
            .iter()
            .find(|r| r.model == id)
            .expect("result kept");
        assert_eq!(record.mesh.quad_count(), record.mesh.polygons.len());
        assert_eq!(doc.triangles.len(), record.mesh.polygons.len() * 2);
        assert!(doc.triangles.len() < 2000);
        assert!(record.binding.is_none());

        // Moving the model keeps the result valid; revert lands at the new place.
        let model = find_model(&doc, id).unwrap();
        models::set_transform(
            &mut doc,
            id,
            add(model.position(), [1., 0., 0.]),
            [0., 30., 0.],
            [1.; 3],
        )
        .unwrap();
        {
            let mut host = Host::new(&mut doc, Some(id), false, &ctx);
            plugin.update(&mut host);
            assert!(rebuilt::find(host.document(), id).is_some());
            // A second run starts again from the original sphere.
            plugin.settings.output = Output::Triangles;
            plugin.settings.target_faces = 400;
            let model = find_model(host.document(), id).unwrap();
            plugin.start(&mut host, &model);
            wait(&mut plugin, &mut host);
            assert_eq!(
                rebuilt::find(host.document(), id).unwrap().original_count,
                before.as_array().unwrap().len()
            );
            plugin.revert(&mut host, id);
            assert!(rebuilt::find(host.document(), id).is_none());
        }
        assert!(doc.rebuilt.is_empty());
        let moved = find_model(&doc, id).unwrap();
        models::set_transform(&mut doc, id, model.position(), [0.; 3], [1.; 3]).unwrap();
        assert!(moved.translation != model.translation);
        let restored = serde_json::to_value(&doc.triangles).unwrap();
        let (a, b) = (before.as_array().unwrap(), restored.as_array().unwrap());
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b) {
            for corner in 0..3 {
                for axis in 0..3 {
                    let (p, q) = (
                        x["positions"][corner][axis].as_f64().unwrap(),
                        y["positions"][corner][axis].as_f64().unwrap(),
                    );
                    assert!((p - q).abs() < 1e-4, "{p} vs {q}");
                }
            }
            assert_eq!(x["uv"], y["uv"]);
            assert_eq!(x["material"], y["material"]);
        }
    }

    #[test]
    fn the_original_survives_saving_and_reopening() {
        let ctx = egui::Context::default();
        let mut doc = Document::sphere();
        models::ensure(&mut doc);
        let id = models::all(&doc)[0].id;
        let original = doc.triangles.len();
        let mut plugin = Retopology::default();
        plugin.settings.target_faces = 400;
        plugin.settings.symmetry = Symmetry::X;
        rebuild(&mut plugin, &mut doc, id);
        let rebuilt_count = doc.triangles.len();
        assert!(
            doc.rebuilt[0].summary.contains("mirrored across X"),
            "{}",
            doc.rebuilt[0].summary
        );
        // Through the project file format and a fresh plugin, as after a restart.
        let text = serde_json::to_string(&doc).unwrap();
        let mut reopened: Document = serde_json::from_str(&text).unwrap();
        reopened.validate().unwrap();
        assert_eq!(reopened.triangles.len(), rebuilt_count);
        let mut fresh = Retopology::default();
        let mut host = Host::new(&mut reopened, Some(id), false, &ctx);
        fresh.update(&mut host);
        let record = rebuilt::find(host.document(), id).expect("record restored");
        assert_eq!(record.original_count, original);
        assert_eq!(*record.mesh, *doc.rebuilt[0].mesh);
        fresh.revert(&mut host, id);
        assert!(host.finish().scene_changed);
        assert_eq!(reopened.triangles.len(), original);
        assert!(reopened.rebuilt.is_empty());
        for (a, b) in reopened.triangles.iter().zip(&Document::sphere().triangles) {
            assert_eq!(a.positions, b.positions);
            assert_eq!(a.uv, b.uv);
        }
    }

    #[test]
    fn appended_and_edited_models_keep_or_drop_their_records() {
        let ctx = egui::Context::default();
        let mut doc = Document::sphere();
        models::ensure(&mut doc);
        let mut plugin = Retopology::default();
        plugin.settings.target_faces = 300;
        rebuild(&mut plugin, &mut doc, 0);
        // Appending a project with a rebuilt model keeps its original, renumbered.
        let mut scene =
            Document::obj("v 2 0 0\nv 3 0 0\nv 2 1 0\nf 1 2 3", "Piece".into()).unwrap();
        models::ensure(&mut scene);
        scene.append_model(doc.clone()).unwrap();
        let appended = models::all(&scene).last().unwrap().id;
        assert_ne!(appended, 0);
        assert_eq!(scene.rebuilt.len(), 1);
        assert_eq!(scene.rebuilt[0].model, appended);
        {
            let mut host = Host::new(&mut scene, None, false, &ctx);
            assert!(rebuilt::find(host.document(), appended).is_some());
            plugin.revert(&mut host, appended);
        }
        assert_eq!(
            scene.triangles.len(),
            1 + Document::sphere().triangles.len()
        );
        // Replacing the model's geometry by other means drops the record.
        let slot = doc.triangles[0].material;
        doc.triangles.truncate(10);
        doc.triangles[0].uv[0] = [0.123, 0.456];
        assert_eq!(doc.triangles[0].material, slot);
        let mut host = Host::new(&mut doc, None, false, &ctx);
        plugin.update(&mut host);
        assert!(rebuilt::find(host.document(), 0).is_none());
        assert!(host.finish().scene_changed);
        assert!(doc.rebuilt.is_empty());
    }

    #[test]
    fn animated_models_follow_their_animation() {
        let ctx = egui::Context::default();
        let mut doc = crate::fbx::tests::animated_document();
        models::ensure(&mut doc);
        let id = models::all(&doc)[0].id;
        let first = doc.triangles.clone();
        let mut plugin = Retopology::default();
        plugin.settings.target_faces = 120;
        rebuild(&mut plugin, &mut doc, id);
        let record = doc.rebuilt[0].clone();
        assert!(record.is_animated());
        assert!(doc.triangles.len() > first.len());
        let min_x = |doc: &Document| {
            doc.triangles
                .iter()
                .flat_map(|t| t.positions)
                .map(|p| p[0])
                .fold(f32::INFINITY, f32::min)
        };
        let width = |doc: &Document| {
            doc.triangles
                .iter()
                .flat_map(|t| t.positions)
                .map(|p| p[0])
                .fold(f32::NEG_INFINITY, f32::max)
                - min_x(doc)
        };
        let (start, size) = (min_x(&doc), width(&doc));
        // Another frame moves the rebuilt surface exactly as the original.
        let mut plain = doc.clone();
        plain.rebuilt.clear();
        plain.triangles = first.clone();
        plain.evaluate_fbx_frame(0, 0, 12.).unwrap();
        doc.evaluate_fbx_frame(0, 0, 12.).unwrap();
        let rebuilt_triangles = record
            .mesh
            .polygons
            .iter()
            .map(|p| p.sides as usize - 2)
            .sum::<usize>();
        assert_eq!(doc.triangles.len(), rebuilt_triangles);
        assert!((min_x(&doc) - min_x(&plain)).abs() < 1e-4);
        assert!((width(&doc) - size).abs() < 1e-4);
        assert!((min_x(&doc) - start).abs() > 1e-3);
        assert!(doc.rebuilt[0].posed.is_some());
        // Rendering copies keep the binding; projects keep it too.
        let reopened: Document =
            serde_json::from_str(&serde_json::to_string(&doc).unwrap()).unwrap();
        let mut reopened = reopened;
        reopened.evaluate_fbx_frame(0, 1, 24.).unwrap();
        assert_eq!(reopened.triangles.len(), rebuilt_triangles);
        // Re-running starts from the original animation at the current pose.
        {
            let mut host = Host::new(&mut doc, Some(id), false, &ctx);
            let (original, animated) = host.original_triangles(id).unwrap();
            assert_eq!(original.len(), first.len());
            assert!(animated.iter().all(|&a| a));
            assert!(
                (original[0].positions[0][0] - plain.triangles[0].positions[0][0]).abs() < 1e-5
            );
            plugin.revert(&mut host, id);
        }
        // Revert brings the animated original back at the current frame.
        assert_eq!(doc.triangles.len(), first.len());
        assert!((min_x(&doc) - min_x(&plain)).abs() < 1e-4);
        assert!(doc.rebuilt.is_empty());
    }

    #[test]
    fn image_layers_can_be_rebuilt() {
        let mut doc = Document::obj(
            "v 0 0 0\nv 2 0 0\nv 2 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nf 1/1 2/2 3/3 4/4",
            "Layer".into(),
        )
        .unwrap();
        doc.materials[0]["beaverPlate"] = serde_json::json!("matte");
        models::ensure(&mut doc);
        let mut plugin = Retopology::default();
        assert!(
            plugin
                .eligible(&doc)
                .iter()
                .any(|(_, _, k)| *k == Kind::ImageLayer)
        );
        plugin.settings.target_faces = 200;
        rebuild(&mut plugin, &mut doc, 0);
        assert!(doc.triangles.len() > 100);
        for t in &doc.triangles {
            for (p, uv) in t.positions.iter().zip(t.uv) {
                assert!((uv[0] - p[0] / 2.).abs() < 1e-4 && (uv[1] - p[1]).abs() < 1e-4);
            }
        }
    }

    #[test]
    fn stale_results_are_dropped_and_imports_block_apply() {
        let ctx = egui::Context::default();
        let mut doc = Document::sphere();
        models::ensure(&mut doc);
        let id = models::all(&doc)[0].id;
        let mut plugin = Retopology::default();
        plugin.settings.target_faces = 300;
        rebuild(&mut plugin, &mut doc, id);
        assert_eq!(doc.rebuilt.len(), 1);
        // Replacing the scene (as an import does) leaves no record behind.
        doc = Document::sphere();
        models::ensure(&mut doc);
        {
            let mut host = Host::new(&mut doc, Some(id), false, &ctx);
            plugin.update(&mut host);
            assert!(rebuilt::find(host.document(), id).is_none());
        }
        // A result arriving during an import is discarded, not applied.
        let before = doc.triangles.len();
        {
            let mut host = Host::new(&mut doc, Some(id), false, &ctx);
            let model = find_model(host.document(), id).unwrap();
            plugin.start(&mut host, &model);
        }
        let started = Instant::now();
        while plugin.job.is_some() {
            assert!(started.elapsed().as_secs() < 120);
            std::thread::sleep(std::time::Duration::from_millis(5));
            let mut host = Host::new(&mut doc, Some(id), true, &ctx);
            plugin.update(&mut host);
        }
        assert!(doc.rebuilt.is_empty());
        assert_eq!(doc.triangles.len(), before);
        assert!(plugin.message.is_some());
    }

    #[test]
    fn wireframe_shows_the_original_before_and_the_result_after() {
        let ctx = egui::Context::default();
        let mut doc = Document::sphere();
        models::ensure(&mut doc);
        let id = models::all(&doc)[0].id;
        let mut plugin = Retopology {
            shown: Some(id),
            ..Default::default()
        };
        let draw =
            |plugin: &mut Retopology, doc: &Document| overlay_settled(&ctx, plugin, doc, false);
        // Before: the sphere's own quads (split in two on import) are drawn.
        let before = draw(&mut plugin, &doc);
        assert!(before > 0);
        let (edges, _) = plugin.wireframe.as_ref().unwrap().counts();
        let triangles = doc.triangles.len();
        // Quad diagonals are hidden: far fewer edges than 1.5 per triangle.
        assert!(
            (edges as f64) < 1.2 * triangles as f64,
            "{edges} edges, {triangles} triangles"
        );
        // Moving the model moves the drawing with it.
        let model = find_model(&doc, id).unwrap();
        models::set_transform(
            &mut doc,
            id,
            add(model.position(), [0.5, 0., 0.]),
            [0.; 3],
            [1.; 3],
        )
        .unwrap();
        assert!(draw(&mut plugin, &doc) > 0);
        // Reordered triangles (as a new animation pose can lay down) are
        // noticed and the drawing is made again instead of scrambled.
        doc.triangles.reverse();
        models::set_transform(&mut doc, id, model.position(), [0.; 3], [1.; 3]).unwrap();
        assert_eq!(overlay_frame(&ctx, &mut plugin, &doc, false), 0);
        assert!(!plugin.wireframe.as_ref().unwrap().shows_source(&doc, id));
        assert!(draw(&mut plugin, &doc) > 0);
        assert!(plugin.wireframe.as_ref().unwrap().shows_source(&doc, id));
        doc.triangles.reverse();
        // After: the rebuilt mesh replaces it.
        plugin.settings.target_faces = 300;
        rebuild(&mut plugin, &mut doc, id);
        plugin.shown = Some(id);
        assert!(draw(&mut plugin, &doc) > 0);
        let record = plugin.record(&doc, id).unwrap();
        assert!(
            plugin
                .wireframe
                .as_ref()
                .unwrap()
                .shows_rebuilt(&record.mesh)
        );
        // Off draws nothing.
        plugin.settings.show_wireframe = false;
        assert_eq!(overlay_frame(&ctx, &mut plugin, &doc, false), 0);
    }

    /// Run one frame of the overlay and count the wireframe pictures drawn.
    fn overlay_frame(
        ctx: &egui::Context,
        plugin: &mut Retopology,
        doc: &Document,
        ortho: bool,
    ) -> usize {
        let camera = crate::viewport::Camera::default();
        let rect = egui::Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(800., 600.));
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(rect),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let view = ViewportView::new(rect, doc, &camera, ortho, 50.);
                    plugin.viewport_overlay(ui.painter(), &view);
                });
            },
        );
        output
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape, egui::Shape::Mesh(m) if m.texture_id != egui::TextureId::default()))
            .count()
    }

    /// Run frames until the wireframe picture for the view is shown, which
    /// for large meshes (or slow builds) is drawn in the background.
    fn overlay_settled(
        ctx: &egui::Context,
        plugin: &mut Retopology,
        doc: &Document,
        ortho: bool,
    ) -> usize {
        let started = std::time::Instant::now();
        loop {
            let shown = overlay_frame(ctx, plugin, doc, ortho);
            if shown > 0 || started.elapsed().as_secs() > 60 {
                return shown;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn wireframe_overlay_hides_the_far_side() {
        let ctx = egui::Context::default();
        let mut doc = Document::sphere();
        models::ensure(&mut doc);
        let id = models::all(&doc)[0].id;
        let mut plugin = Retopology::default();
        plugin.settings.target_faces = 400;
        rebuild(&mut plugin, &mut doc, id);
        plugin.shown = Some(id);
        for ortho in [false, true] {
            assert_eq!(overlay_settled(&ctx, &mut plugin, &doc, ortho), 1);
            let (edges, segments) = plugin.wireframe.as_ref().unwrap().counts();
            // About half a sphere's edges face the camera.
            assert!(
                segments as f64 > 0.3 * edges as f64 && (segments as f64) < 0.7 * edges as f64,
                "{segments} of {edges} edges drawn (ortho {ortho})"
            );
        }
        plugin.settings.show_wireframe = false;
        assert_eq!(overlay_frame(&ctx, &mut plugin, &doc, false), 0);
    }

    #[test]
    fn obj_export_writes_polygons_with_uvs_normals_and_materials() {
        let cube = remesh::tests::cube(4);
        let result = remesh::tests::run(&cube, &remesh::tests::guided(200, 0.5)).mesh;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cube.obj");
        let names = [
            "Side X".to_owned(),
            "Side Y".to_owned(),
            "Side Z".to_owned(),
        ];
        write_obj(&path, &result, &result.positions, "Cube model", &names).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("o Cube_model"));
        for name in ["usemtl Side_X", "usemtl Side_Y", "usemtl Side_Z"] {
            assert_eq!(text.matches(name).count(), 1, "{name}");
        }
        let faces: Vec<&str> = text.lines().filter(|l| l.starts_with("f ")).collect();
        assert_eq!(faces.len(), result.polygons.len());
        assert!(faces.iter().all(|f| f.split_whitespace().count() == 5));
        // The app's own importer reads it back as the same surface.
        let doc = Document::obj(&text, "Cube".into()).unwrap();
        assert_eq!(doc.triangles.len(), result.polygons.len() * 2);
    }
}
