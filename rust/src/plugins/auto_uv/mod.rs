//! Auto UV: lay out new UVs for a model.
//!
//! The model is cut into charts along sharp edges, material borders and
//! curvature, each chart is flattened with as little stretch as it allows,
//! and the charts are packed into the 0–1 square at one texel density (see
//! [`unwrap`]). The work runs on a background thread from a copy of the model.
//!
//! A model Auto Retopology rebuilt keeps its rebuilt polygons; only their UVs
//! change. Any other model is welded into polygons (imported quads become
//! quads again) and kept as a rebuilt record with its original, so the result
//! is saved with the project, follows the model's animation and exports with
//! its quads. Revert puts back the UVs from before, and running again always
//! starts from those, so settings can be tuned without compounding.

mod charts;
mod flatten;
mod pack;
mod preview;
pub(crate) mod unwrap;

use super::{Host, Manifest, Plugin, ViewportView, mesh_export, wireframe::Wireframe};
use crate::{
    document::*,
    models,
    panel_icons::Icon,
    panel_widgets as controls,
    rebuilt::{self, Binding, Rebuilt, Unwrap},
    section,
};
use eframe::egui::{self, RichText};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Instant,
};
use unwrap::{Control, Failure, Params, Unwrapped};

pub(crate) const MANIFEST: Manifest = Manifest {
    id: "auto_uv",
    name: "Auto UV",
    version: "1.0.0",
    description: "Unwrap a model into UV charts cut along sharp edges, material borders and \
                  curvature, flattened with little stretch and packed into the 0–1 square at \
                  an even texel density. Keeps quads and animation; exports USD or OBJ.",
    icon: Icon::UvUnwrap,
};

pub(crate) fn create() -> Box<dyn Plugin> {
    Box::<AutoUv>::default()
}

const TEXTURE_SIZES: [u32; 4] = [512, 1024, 2048, 4096];

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    /// Largest angle in degrees between a face and its chart's average direction.
    chart_angle: f32,
    cut_sharp_edges: bool,
    sharp_angle: f32,
    /// Also cut where the model's current UVs have seams.
    keep_seams: bool,
    /// One UV square per material, as Painter's Texture Sets, or one shared.
    per_material: bool,
    /// Texture size the padding is measured at.
    texture_size: u32,
    padding: u32,
    show_seams: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            chart_angle: 50.,
            cut_sharp_edges: true,
            sharp_angle: 60.,
            keep_seams: false,
            per_material: true,
            texture_size: 2048,
            padding: 4,
            show_seams: true,
        }
    }
}

impl Settings {
    fn sanitized(mut self) -> Self {
        let finite = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
        self.chart_angle = finite(self.chart_angle, 50.).clamp(10., 85.);
        self.sharp_angle = finite(self.sharp_angle, 60.).clamp(15., 120.);
        if !TEXTURE_SIZES.contains(&self.texture_size) {
            self.texture_size = TEXTURE_SIZES
                .into_iter()
                .min_by_key(|s| s.abs_diff(self.texture_size))
                .unwrap_or(2048);
        }
        self.padding = self.padding.min(32);
        self
    }

    fn params(&self) -> Params {
        Params {
            chart_angle: self.chart_angle,
            sharp_angle: self.cut_sharp_edges.then_some(self.sharp_angle),
            keep_seams: self.keep_seams,
            per_material: self.per_material,
            resolution: self.texture_size,
            padding: self.padding,
        }
    }
}

/// What the background thread unwraps and hands back.
enum Source {
    /// The model's own triangles: welded into polygons and recorded with
    /// them as the original.
    Original {
        triangles: Vec<Triangle>,
        animated: Vec<bool>,
        slots: Vec<usize>,
    },
    /// A retopologized model's rebuilt polygons, whose UVs before any unwrap
    /// are kept for Revert.
    Remeshed { previous: Arc<Vec<u8>> },
}

enum Done {
    Original {
        mesh: rebuilt::Mesh,
        result: Unwrapped,
        original: Vec<u8>,
        animated: Vec<u8>,
        binding: Option<Binding>,
        source_signature: u64,
        original_count: usize,
    },
    Remeshed {
        result: Unwrapped,
        previous: Arc<Vec<u8>>,
    },
}

struct Job {
    model: u64,
    /// Model transform the original and the result are expressed in.
    state: models::Model,
    /// Signature of the scene's copy of the model when the job started.
    signature: u64,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<(f32, String)>>,
    result: mpsc::Receiver<Result<Done, Failure>>,
    started: Instant,
}

/// What kind of model the panel is about to unwrap.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Plain,
    Animated,
    Retopologized,
}

/// What a look over the scene found, kept until the scene changes: checking
/// a record hashes all of its model's UVs, too slow for every frame.
#[derive(Default)]
struct Scan {
    /// Scene identity it was made for.
    key: (usize, usize, usize),
    /// Triangles of each model that can be unwrapped.
    counts: HashMap<u64, usize>,
    /// Models whose rebuilt record still matches them.
    valid: Vec<u64>,
}

fn scene_key(doc: &Document) -> (usize, usize, usize) {
    (
        doc.triangles.as_ptr() as usize,
        doc.triangles.len(),
        doc.rebuilt.len() << 32 ^ doc.materials.len(),
    )
}

#[derive(Default)]
struct AutoUv {
    settings: Settings,
    job: Option<Job>,
    message: Option<String>,
    scan: Scan,
    chosen: Option<u64>,
    followed: Option<u64>,
    /// The last result, for MCP state.
    last: Option<(u64, String)>,
    /// Material shown in the layout preview, as a model slot.
    preview_material: Option<usize>,
    picture: preview::Picture,
    /// The model whose seams are drawn.
    shown: Option<u64>,
    seams: Option<Wireframe>,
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

fn tool() -> String {
    format!("{} {}", MANIFEST.name, MANIFEST.version)
}

fn summary(result: &Unwrapped, padding: u32) -> String {
    let mut text = format!(
        "{} chart{} · {:.0}% filled · stretch {:.2}",
        thousands(result.charts),
        if result.charts == 1 { "" } else { "s" },
        result.coverage * 100.,
        result.stretch
    );
    if result.padding < padding {
        text.push_str(&format!(" · padding narrowed to {} px", result.padding));
    }
    text
}

/// A binding that carries each welded vertex with the original triangle
/// corner it came from, so an animated model's poses move the result.
fn bind_corners(original: &[Triangle], positions: &[V3], sharp: f32) -> Binding {
    let mut corner: HashMap<[u32; 3], (u32, [f32; 2])> = HashMap::new();
    for (t, triangle) in original.iter().enumerate() {
        for (c, p) in triangle.positions.iter().enumerate() {
            let weights = [[0., 0.], [1., 0.], [0., 1.]][c];
            corner
                .entry(p.map(|v| (v + 0.).to_bits()))
                .or_insert((t as u32, weights));
        }
    }
    let mut binding = Binding {
        sharp: Some(sharp.to_radians().cos()),
        ..Default::default()
    };
    for p in positions {
        let (t, w) = corner
            .get(&p.map(|v| (v + 0.).to_bits()))
            .copied()
            .unwrap_or_default();
        binding.triangle.push(t);
        binding.weights.push(w);
        binding.offset.push(0.);
    }
    binding
}

impl AutoUv {
    /// Recount the models and recheck their records once the scene changed,
    /// forgetting records that no longer match their model.
    fn rescan(&mut self, host: &mut Host<'_>) {
        if host.busy() || scene_key(host.document()) == self.scan.key {
            return;
        }
        host.prune_rebuilt();
        let doc = host.document();
        // Image layers keep their image's own mapping; lights have none.
        let owner: Vec<Option<u64>> = doc
            .materials
            .iter()
            .map(|m| models::read(m).map(|m| m.id))
            .collect();
        let blocked: Vec<u64> = doc
            .materials
            .iter()
            .zip(&owner)
            .filter(|(m, _)| !crate::send::mesh::exportable(m))
            .filter_map(|(_, id)| *id)
            .collect();
        let mut counts: HashMap<u64, usize> = HashMap::new();
        for t in &doc.triangles {
            if let Some(id) = owner[t.material].filter(|id| !blocked.contains(id)) {
                *counts.entry(id).or_insert(0) += 1;
            }
        }
        let valid = doc
            .rebuilt
            .iter()
            .map(|r| r.model)
            .filter(|&id| rebuilt::find(doc, id).is_some())
            .collect();
        self.scan = Scan {
            key: scene_key(doc),
            counts,
            valid,
        };
    }

    /// The model's rebuilt record, if it still matches the model.
    fn record<'a>(&self, doc: &'a Document, id: u64) -> Option<&'a Rebuilt> {
        self.scan
            .valid
            .contains(&id)
            .then(|| doc.rebuilt.iter().find(|r| r.model == id))
            .flatten()
    }

    /// Models that can be unwrapped, with triangle counts and kind.
    fn eligible(&self, doc: &Document) -> Vec<(models::Model, usize, Kind)> {
        models::all(doc)
            .into_iter()
            .filter_map(|model| {
                let count = *self.scan.counts.get(&model.id)?;
                let kind = if self.record(doc, model.id).is_some_and(|r| r.remeshed) {
                    Kind::Retopologized
                } else if rebuilt::animations_of(doc, &rebuilt::model_slots(doc, model.id))
                    .is_empty()
                {
                    Kind::Plain
                } else {
                    Kind::Animated
                };
                Some((model, count, kind))
            })
            .collect()
    }

    fn start(&mut self, host: &mut Host<'_>, model: &models::Model) {
        let doc = host.document();
        let slots = rebuilt::model_slots(doc, model.id);
        let signature = rebuilt::model_signature(doc, model.id);
        let params = self.settings.params();
        let sharp = self.settings.sharp_angle;
        // A retopologized model keeps its polygons; anything else starts from
        // its original triangles (before any earlier unwrap).
        let (mesh, source) = match rebuilt::find(doc, model.id).filter(|r| r.remeshed) {
            Some(record) => {
                let Some(mut mesh) = record.mesh_with_slots(&slots) else {
                    self.message =
                        Some("The model's materials changed since it was rebuilt.".into());
                    return;
                };
                mesh.positions = record.positions(model);
                let previous = record
                    .unwrap
                    .as_ref()
                    .and_then(|u| u.previous.clone())
                    .unwrap_or_else(|| Arc::new(rebuilt::pack_uvs(&record.mesh)));
                (Some(mesh), Source::Remeshed { previous })
            }
            None => match host.original_triangles(model.id) {
                Ok((triangles, animated)) if !triangles.is_empty() => (
                    None,
                    Source::Original {
                        triangles,
                        animated,
                        slots,
                    },
                ),
                Ok(_) => {
                    self.message = Some("The model has no triangles.".into());
                    return;
                }
                Err(error) => {
                    self.message = Some(error);
                    return;
                }
            },
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0., "Starting".to_owned())));
        let (sender, receiver) = mpsc::channel();
        let ctx = host.egui().clone();
        let (stop, shared) = (cancel.clone(), progress.clone());
        let spawned = std::thread::Builder::new()
            .name("beaver-auto-uv".into())
            .spawn(move || {
                let report = |fraction: f32, label: &str| {
                    if let Ok(mut state) = shared.lock() {
                        *state = (fraction, label.to_owned());
                    }
                    ctx.request_repaint();
                };
                let control = Control {
                    cancel: &stop,
                    progress: &report,
                };
                let outcome = match source {
                    Source::Remeshed { previous } => {
                        let mesh = mesh.unwrap_or_default();
                        unwrap::unwrap(&mesh, &params, &control)
                            .map(|result| Done::Remeshed { result, previous })
                    }
                    Source::Original {
                        triangles,
                        animated,
                        slots,
                    } => {
                        let mesh = crate::send::mesh::polygons(&triangles);
                        unwrap::unwrap(&mesh, &params, &control).map(|result| Done::Original {
                            binding: animated
                                .iter()
                                .any(|&a| a)
                                .then(|| bind_corners(&triangles, &mesh.positions, sharp)),
                            original: rebuilt::pack_triangles(&triangles, &slots),
                            animated: rebuilt::pack_flags(&animated),
                            source_signature: rebuilt::signature(&slots, triangles.iter()),
                            original_count: triangles.len(),
                            mesh,
                            result,
                        })
                    }
                };
                // The receiver is gone if the plugin was turned off meanwhile.
                let _ = sender.send(outcome);
                ctx.request_repaint();
            });
        if let Err(error) = spawned {
            self.message = Some(format!("Could not start unwrapping: {error}"));
            return;
        }
        self.message = None;
        self.job = Some(Job {
            model: model.id,
            state: model.clone(),
            signature,
            cancel,
            progress,
            result: receiver,
            started: Instant::now(),
        });
    }

    fn cancel(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
            self.message = Some("Unwrapping cancelled.".into());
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
                Err(Failure::Invalid("Unwrapping stopped unexpectedly.".into()))
            }
        };
        let Some(job) = self.job.take() else {
            return;
        };
        match outcome {
            Err(Failure::Cancelled) => self.message = Some("Unwrapping cancelled.".into()),
            Err(Failure::Invalid(error)) => self.message = Some(error),
            Ok(done) => self.apply(host, job, done),
        }
    }

    fn apply(&mut self, host: &mut Host<'_>, job: Job, done: Done) {
        if host.busy() {
            self.message = Some(
                "An import started while unwrapping. Unwrap the model again afterwards.".into(),
            );
            return;
        }
        let doc = host.document();
        let Some(now) = find_model(doc, job.model) else {
            self.message = Some("The model was removed while unwrapping.".into());
            return;
        };
        if rebuilt::model_signature(doc, job.model) != job.signature {
            self.message = Some("The model changed while unwrapping. Unwrap it again.".into());
            return;
        }
        let seconds = job.started.elapsed().as_secs_f32();
        let padding = self.settings.padding;
        let outcome = match done {
            Done::Remeshed { result, previous } => {
                let text = summary(&result, padding);
                host.relayout_rebuilt(
                    job.model,
                    &result.uvs,
                    Some(Unwrap {
                        summary: text.clone(),
                        seconds,
                        previous: Some(previous),
                    }),
                )
                .map(|()| text)
            }
            Done::Original {
                mut mesh,
                result,
                original,
                animated,
                binding,
                source_signature,
                original_count,
            } => {
                let slots = rebuilt::model_slots(doc, job.model);
                for (polygon, uvs) in mesh.polygons.iter_mut().zip(&result.uvs) {
                    for (corner, &uv) in polygon.corners.iter_mut().zip(uvs) {
                        corner.uv = uv;
                    }
                }
                let mut triangles = mesh.triangles();
                rebuilt::retarget(&mut triangles, &job.state, &now);
                // Records keep material slots relative to the model.
                let relative = mesh
                    .polygons
                    .iter()
                    .map(|p| slots.iter().position(|&s| s == p.material))
                    .collect::<Option<Vec<usize>>>();
                match relative {
                    None => Err("The model's materials changed while unwrapping.".into()),
                    Some(relative) => {
                        for (polygon, slot) in mesh.polygons.iter_mut().zip(relative) {
                            polygon.material = slot;
                        }
                        let text = summary(&result, padding);
                        let record = Rebuilt {
                            model: job.model,
                            placement: job.state,
                            slots: slots.len(),
                            signature: 0,
                            source_signature,
                            original_count,
                            original: Arc::new(original),
                            animated: Arc::new(animated),
                            mesh: Arc::new(mesh),
                            binding: binding.map(Arc::new),
                            summary: String::new(),
                            seconds: 0.,
                            remeshed: false,
                            unwrap: Some(Unwrap {
                                summary: text.clone(),
                                seconds,
                                previous: None,
                            }),
                            posed: None,
                            decoded: Default::default(),
                        };
                        host.install_rebuilt(record, triangles).map(|()| text)
                    }
                }
            }
        };
        match outcome {
            Ok(text) => {
                host.set_status(format!("Unwrapped {} · {text} · {seconds:.1} s", now.name));
                self.last = Some((job.model, text));
                self.scan.key = Default::default();
                self.message = None;
            }
            Err(error) => self.message = Some(error),
        }
    }

    /// Put back the UVs from before unwrapping.
    fn revert(&mut self, host: &mut Host<'_>, id: u64) -> Result<(), String> {
        let doc = host.document();
        let record = rebuilt::find(doc, id)
            .filter(|r| r.unwrap.is_some())
            .ok_or("The model has no Auto UV layout to revert.")?;
        if record.remeshed {
            let previous = record
                .unwrap
                .as_ref()
                .and_then(|u| u.previous.as_ref())
                .and_then(|bytes| rebuilt::unpack_uvs(bytes, &record.mesh))
                .ok_or("The saved UVs of this model are damaged.")?;
            host.relayout_rebuilt(id, &previous, None)?;
        } else {
            host.revert_rebuilt(id)?;
        }
        self.scan.key = Default::default();
        if self.last.as_ref().is_some_and(|(model, _)| *model == id) {
            self.last = None;
        }
        Ok(())
    }

    fn export(
        &mut self,
        host: &mut Host<'_>,
        id: u64,
        path: Option<std::path::PathBuf>,
    ) -> Result<String, String> {
        let doc = host.document();
        let now = find_model(doc, id).ok_or("Model not found.")?;
        let record = rebuilt::find(doc, id)
            .ok_or("The model has no unwrapped mesh to export. Unwrap it first.")?;
        let replace = path.is_none();
        let Some(path) = path.or_else(|| mesh_export::dialog(&now.name, "UV")) else {
            return Ok(String::new());
        };
        let positions = record.positions(&now);
        let tool = tool();
        let export = mesh_export::Export::of(doc, record, &now, &positions, &tool);
        let notes = mesh_export::save(&export, &path, replace)?;
        Ok(format!("Exported {}. {notes}", path.display())
            .trim_end()
            .to_owned())
    }
}

impl Plugin for AutoUv {
    fn state(&self) -> Value {
        json!({
            "message": self.message,
            "job": self.job.as_ref().map(|j| json!({
                "model": j.model,
                "progress": j.progress.lock().ok().map(|p| p.clone()),
            })),
            "last": self.last.as_ref().map(|(model, summary)| json!({"model": model, "summary": summary})),
        })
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
                    return Err("Unwrapping is already running.".into());
                }
                self.rescan(host);
                if !self
                    .eligible(host.document())
                    .iter()
                    .any(|(m, ..)| m.id == id)
                {
                    return Err(
                        "Image layers, lights and empty models have no UVs to lay out.".into(),
                    );
                }
                self.start(host, &model);
                if self.job.is_none() {
                    return Err(self
                        .message
                        .clone()
                        .unwrap_or_else(|| "Unwrapping did not start.".into()));
                }
            }
            "revert" => {
                if self.job.is_some() {
                    return Err("Cancel unwrapping first.".into());
                }
                self.revert(host, id)?;
            }
            "export" => {
                let output = path(args, "path")?;
                let notes = self.export(host, id, Some(output))?;
                let mut state = self.state();
                state["exported"] = json!(notes);
                return Ok(state);
            }
            _ => return Err("Unknown Auto UV action.".into()),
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
        self.rescan(host);
    }

    fn panel(&mut self, ui: &mut egui::Ui, host: &mut Host<'_>) {
        self.rescan(host);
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
                ui.label(RichText::new("Import a model to unwrap it.").weak());
            }
            Some((model, count, kind)) => {
                egui::ComboBox::from_id_salt("auto-uv-model")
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
                let doc = host.document();
                let source = match (kind, self.record(doc, model.id)) {
                    (Kind::Retopologized, Some(record)) => format!(
                        "Source: {} rebuilt polygons from Auto Retopology",
                        thousands(record.mesh.polygons.len())
                    ),
                    (Kind::Animated, _) => format!(
                        "Source: {} triangles · animated: the layout follows every pose",
                        thousands(*count)
                    ),
                    _ => format!("Source: {} triangles", thousands(*count)),
                };
                ui.label(RichText::new(source).small().weak());
                let textured = rebuilt::model_slots(doc, model.id).iter().any(|&s| {
                    doc.materials[s]["inputs"]
                        .as_object()
                        .is_some_and(|inputs| inputs.values().any(|i| i.get("texture").is_some()))
                });
                if textured {
                    ui.label(
                        RichText::new(
                            "Its texture maps follow the current UVs and will not line up \
                             after unwrapping.",
                        )
                        .small()
                        .color(crate::ACCENT),
                    );
                }
                ui.checkbox(&mut self.settings.show_seams, "Show seams")
                    .on_hover_text(
                        "Draw the model's UV seams over the 3D view once it is unwrapped",
                    );
            }
        }

        let running = self.job.is_some();
        ui.add_enabled_ui(!running, |ui| {
            let settings = &mut self.settings;
            section(ui, "CHARTS");
            ui.label("Chart angle");
            controls::slider(ui, egui::Slider::new(&mut settings.chart_angle, 10.0..=85.0).suffix("°"))
                .on_hover_text(
                    "How far a chart may bend away from its average direction. Lower cuts \
                     more, smaller charts with less stretch; higher leaves fewer seams.",
                );
            ui.checkbox(&mut settings.cut_sharp_edges, "Cut at sharp edges")
                .on_hover_text("Always put a seam where faces meet more sharply than the crease angle, as normal-map baking prefers");
            if settings.cut_sharp_edges {
                ui.label("Crease angle");
                controls::slider(ui, egui::Slider::new(&mut settings.sharp_angle, 15.0..=120.0).suffix("°"));
            }
            ui.checkbox(&mut settings.keep_seams, "Keep existing seams").on_hover_text(
                "Also cut where the model's current UVs already have seams",
            );
            ui.label(
                RichText::new("Open borders and material borders are always cut.")
                    .small()
                    .weak(),
            );

            section(ui, "PACKING");
            ui.label("Texture size");
            ui.columns(TEXTURE_SIZES.len(), |columns| {
                for (ui, size) in columns.iter_mut().zip(TEXTURE_SIZES) {
                    let label = if size >= 1024 { format!("{}K", size / 1024) } else { size.to_string() };
                    if ui
                        .add_sized(
                            [ui.available_width(), 24.],
                            egui::Button::new(label).selected(settings.texture_size == size),
                        )
                        .on_hover_text(format!("Keep the padding in pixels of a {size} × {size} texture"))
                        .clicked()
                    {
                        settings.texture_size = size;
                    }
                }
            });
            ui.label("Padding");
            controls::slider(ui, egui::Slider::new(&mut settings.padding, 0..=32).suffix(" px"))
                .on_hover_text("Space between charts at the texture size, so texture filtering and mipmaps do not bleed across seams");
            ui.columns(2, |columns| {
                for (ui, (per_material, label, help)) in columns.iter_mut().zip([
                    (true, "Per material", "Give each material its own 0–1 square, as Painter's Texture Sets expect"),
                    (false, "Shared", "Pack every material's charts into one 0–1 square"),
                ]) {
                    if ui
                        .add_sized(
                            [ui.available_width(), 24.],
                            egui::Button::new(label).selected(settings.per_material == per_material),
                        )
                        .on_hover_text(help)
                        .clicked()
                    {
                        settings.per_material = per_material;
                    }
                }
            });
            if controls::button(ui, "Reset settings").clicked() {
                *settings = Settings {
                    show_seams: settings.show_seams,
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
                egui::Button::new(RichText::new("Unwrap UVs").strong()),
            )
            .on_hover_text("Lay out new UVs. Revert restores the previous ones.")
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
            && let Some(unwrap) = &record.unwrap
        {
            ui.separator();
            section(ui, "RESULT");
            ui.label(format!("{}: {}", model.name, unwrap.summary));
            ui.label(
                RichText::new(format!(
                    "{} polygons · {:.1} s · previous UVs saved with the project",
                    thousands(record.mesh.polygons.len()),
                    unwrap.seconds
                ))
                .small()
                .weak(),
            );
            let mut used: Vec<usize> = record.mesh.polygons.iter().map(|p| p.material).collect();
            used.sort_unstable();
            used.dedup();
            let doc = host.document();
            let slots = rebuilt::model_slots(doc, model.id);
            if self.settings.per_material && used.len() > 1 {
                if !self.preview_material.is_some_and(|m| used.contains(&m)) {
                    self.preview_material = used.first().copied();
                }
                let name = |m: usize| {
                    slots
                        .get(m)
                        .and_then(|&s| doc.materials[s]["name"].as_str())
                        .unwrap_or("Surface")
                        .to_owned()
                };
                egui::ComboBox::from_id_salt("auto-uv-preview-material")
                    .width(ui.available_width())
                    .selected_text(name(self.preview_material.unwrap_or_default()))
                    .show_ui(ui, |ui| {
                        for &m in &used {
                            ui.selectable_value(&mut self.preview_material, Some(m), name(m));
                        }
                    });
            } else {
                self.preview_material = None;
            }
            self.picture
                .show(ui, &record.mesh, self.preview_material)
                .on_hover_text("The UV square: charts in blue, their seams in orange");
            ui.add_enabled_ui(self.job.is_none() && !host.busy(), |ui| {
                ui.columns(2, |columns| {
                    if controls::button(&mut columns[0], "Export…")
                        .on_hover_text("Save the model with its new UVs as USD, or OBJ")
                        .clicked()
                    {
                        export = Some(model.id);
                    }
                    if controls::button(&mut columns[1], "Revert")
                        .on_hover_text("Put back the UVs from before unwrapping")
                        .clicked()
                    {
                        revert = Some(model.id);
                    }
                });
            });
        }
        if let Some(id) = export {
            match self.export(host, id, None) {
                Ok(text) if !text.is_empty() => host.set_status(text),
                Ok(_) => {}
                Err(error) => self.message = Some(format!("Could not export: {error}")),
            }
        }
        if let Some(id) = revert {
            match self.revert(host, id) {
                Ok(()) => {
                    host.set_status("Restored the previous UVs");
                    self.message = None;
                }
                Err(error) => self.message = Some(error),
            }
        }
    }

    fn viewport_overlay(&mut self, painter: &egui::Painter, view: &ViewportView<'_>) {
        if !self.settings.show_seams {
            return;
        }
        let Some(id) = self.shown else {
            return;
        };
        let (Some(now), Some(record)) = (find_model(view.doc, id), self.record(view.doc, id))
        else {
            return;
        };
        if record.unwrap.is_none() {
            return;
        }
        if !self
            .seams
            .as_ref()
            .is_some_and(|w| w.shows_rebuilt(&record.mesh))
        {
            self.seams = Some(Wireframe::seams(&record.mesh));
        }
        if let Some(seams) = &mut self.seams {
            seams.draw_rebuilt(painter, view, record, &now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{Host, Plugins};

    fn wait(plugin: &mut AutoUv, host: &mut Host<'_>) {
        let started = Instant::now();
        while plugin.job.is_some() {
            assert!(started.elapsed().as_secs() < 120, "unwrapping timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
            plugin.update(host);
        }
    }

    fn unwrap_model(plugin: &mut AutoUv, doc: &mut Document, id: u64) {
        let ctx = egui::Context::default();
        let mut host = Host::new(doc, Some(id), false, &ctx);
        let model = find_model(host.document(), id).unwrap();
        plugin.start(&mut host, &model);
        wait(plugin, &mut host);
        assert!(plugin.message.is_none(), "{:?}", plugin.message);
    }

    fn uvs_inside(doc: &Document) -> bool {
        doc.triangles
            .iter()
            .flat_map(|t| t.uv)
            .all(|uv| (0. ..=1.).contains(&uv[0]) && (0. ..=1.).contains(&uv[1]))
    }

    #[test]
    fn settings_round_trip_and_clamp() {
        let mut plugin = AutoUv::default();
        plugin.load_settings(&json!({"chartAngle": 500, "sharpAngle": -4, "textureSize": 3000, "padding": 90, "perMaterial": false, "unknown": 1}));
        assert_eq!(plugin.settings.chart_angle, 85.);
        assert_eq!(plugin.settings.sharp_angle, 15.);
        assert_eq!(plugin.settings.texture_size, 2048);
        assert_eq!(plugin.settings.padding, 32);
        assert!(!plugin.settings.per_material);
        let saved = plugin.settings();
        let mut again = AutoUv::default();
        again.load_settings(&saved);
        assert_eq!(again.settings, plugin.settings);
        again.load_settings(&json!("garbage"));
        assert_eq!(again.settings, Settings::default());
        assert!(
            Plugins::load(None)
                .ids()
                .any(|id| id.as_str() == MANIFEST.id)
        );
    }

    #[test]
    fn unwraps_saves_and_reverts_a_model() {
        let mut doc = Document::sphere();
        models::ensure(&mut doc);
        let id = models::all(&doc)[0].id;
        let before: Vec<[[f32; 2]; 3]> = doc.triangles.iter().map(|t| t.uv).collect();
        let positions: Vec<[V3; 3]> = doc.triangles.iter().map(|t| t.positions).collect();
        let mut plugin = AutoUv::default();
        unwrap_model(&mut plugin, &mut doc, id);
        let record = rebuilt::find(&doc, id).expect("result kept");
        assert!(!record.remeshed);
        assert!(record.unwrap.as_ref().unwrap().summary.contains("chart"));
        // The sphere's own quads survive, the surface does not move, and
        // every UV lies in the square.
        assert!(record.mesh.quad_count() > record.mesh.polygons.len() / 2);
        assert!(uvs_inside(&doc));
        // Welding folds -0 into 0.
        let fold = |p: &V3| p.map(|v| v + 0.);
        let mut moved: Vec<V3> = doc
            .triangles
            .iter()
            .flat_map(|t| t.positions)
            .map(|p| fold(&p))
            .collect();
        let mut was: Vec<V3> = positions.iter().flatten().map(fold).collect();
        let order = |a: &V3, b: &V3| a.map(f32::to_bits).cmp(&b.map(f32::to_bits));
        moved.sort_by(order);
        moved.dedup();
        was.sort_by(order);
        was.dedup();
        assert_eq!(moved, was);
        // Through the project format, as after a restart.
        let text = serde_json::to_string(&doc).unwrap();
        let mut reopened: Document = serde_json::from_str(&text).unwrap();
        reopened.validate().unwrap();
        assert!(rebuilt::find(&reopened, id).is_some_and(|r| r.unwrap.is_some()));
        let ctx = egui::Context::default();
        let mut host = Host::new(&mut reopened, Some(id), false, &ctx);
        let mut fresh = AutoUv::default();
        fresh.revert(&mut host, id).unwrap();
        assert!(host.finish().scene_changed);
        assert!(reopened.rebuilt.is_empty());
        let restored: Vec<[[f32; 2]; 3]> = reopened.triangles.iter().map(|t| t.uv).collect();
        assert_eq!(restored, before);
    }

    #[test]
    fn retopologized_models_keep_their_polygons_and_revert_to_their_uvs() {
        let ctx = egui::Context::default();
        let mut doc = Document::sphere();
        models::ensure(&mut doc);
        let id = models::all(&doc)[0].id;
        let mut retopology = crate::plugins::retopology::create();
        retopology.load_settings(&json!({"targetFaces": 400}));
        {
            let mut host = Host::new(&mut doc, Some(id), false, &ctx);
            retopology
                .control("start", &json!({"model": id}), &mut host)
                .unwrap();
            let started = Instant::now();
            while !retopology.state()["job"].is_null() {
                assert!(started.elapsed().as_secs() < 120);
                std::thread::sleep(std::time::Duration::from_millis(5));
                retopology.update(&mut host);
            }
        }
        let remeshed = rebuilt::find(&doc, id).unwrap().mesh.clone();
        let retopo_uvs: Vec<[[f32; 2]; 3]> = doc.triangles.iter().map(|t| t.uv).collect();
        let mut plugin = AutoUv::default();
        unwrap_model(&mut plugin, &mut doc, id);
        let record = rebuilt::find(&doc, id).unwrap();
        assert!(record.remeshed && record.unwrap.is_some());
        // Same polygons and positions; new UVs.
        assert_eq!(record.mesh.positions, remeshed.positions);
        assert_eq!(record.mesh.polygons.len(), remeshed.polygons.len());
        assert!(
            record
                .mesh
                .polygons
                .iter()
                .zip(&remeshed.polygons)
                .all(|(a, b)| a.vertices == b.vertices)
        );
        assert!(uvs_inside(&doc));
        // Unwrapping again starts from the retopology's UVs, and Revert
        // returns to them.
        plugin.settings.chart_angle = 30.;
        unwrap_model(&mut plugin, &mut doc, id);
        let mut host = Host::new(&mut doc, Some(id), false, &ctx);
        plugin.revert(&mut host, id).unwrap();
        let record = rebuilt::find(host.document(), id).unwrap();
        assert!(record.unwrap.is_none() && record.remeshed);
        assert_eq!(*record.mesh, *remeshed);
        let restored: Vec<[[f32; 2]; 3]> = doc.triangles.iter().map(|t| t.uv).collect();
        assert_eq!(restored, retopo_uvs);
    }

    #[test]
    fn animated_models_keep_their_layout_in_every_pose() {
        let mut doc = crate::fbx::tests::animated_document();
        models::ensure(&mut doc);
        let id = models::all(&doc)[0].id;
        let first = doc.triangles.clone();
        let mut plugin = AutoUv::default();
        unwrap_model(&mut plugin, &mut doc, id);
        let record = rebuilt::find(&doc, id).unwrap();
        assert!(record.is_animated());
        let laid_out: Vec<[[f32; 2]; 3]> = doc.triangles.iter().map(|t| t.uv).collect();
        // Another frame moves the surface as the original moves, with the new UVs.
        let mut plain = doc.clone();
        plain.rebuilt.clear();
        plain.triangles = first;
        plain.evaluate_fbx_frame(0, 0, 12.).unwrap();
        doc.evaluate_fbx_frame(0, 0, 12.).unwrap();
        let posed: Vec<[[f32; 2]; 3]> = doc.triangles.iter().map(|t| t.uv).collect();
        assert_eq!(posed, laid_out);
        let bounds = |doc: &Document| {
            doc.triangles.iter().flat_map(|t| t.positions).fold(
                ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]),
                |(lo, hi), p| {
                    (
                        std::array::from_fn(|i| lo[i].min(p[i])),
                        std::array::from_fn(|i| hi[i].max(p[i])),
                    )
                },
            )
        };
        let (a, b) = (bounds(&doc), bounds(&plain));
        for i in 0..3 {
            assert!((a.0[i] - b.0[i]).abs() < 1e-4 && (a.1[i] - b.1[i]).abs() < 1e-4);
        }
    }

    #[test]
    fn exports_usd_and_obj_and_refuses_existing_paths() {
        let ctx = egui::Context::default();
        let mut doc = Document::sphere();
        models::ensure(&mut doc);
        let id = models::all(&doc)[0].id;
        let mut plugin = AutoUv::default();
        let folder = tempfile::tempdir().unwrap();
        let usd = folder.path().join("sphere.usda");
        {
            let mut host = Host::new(&mut doc, Some(id), false, &ctx);
            assert!(plugin.export(&mut host, id, Some(usd.clone())).is_err());
        }
        unwrap_model(&mut plugin, &mut doc, id);
        let mut host = Host::new(&mut doc, Some(id), false, &ctx);
        plugin.export(&mut host, id, Some(usd.clone())).unwrap();
        let text = std::fs::read_to_string(&usd).unwrap();
        assert!(text.contains("primvars:st:indices") && text.contains("faceVertexCounts"));
        assert!(plugin.export(&mut host, id, Some(usd)).is_err());
        let obj = folder.path().join("sphere.obj");
        plugin.export(&mut host, id, Some(obj.clone())).unwrap();
        // The app's own importer reads the OBJ back as the same surface, less
        // the sphere's zero-area triangles at its poles.
        let back = Document::obj(&std::fs::read_to_string(&obj).unwrap(), "Back".into()).unwrap();
        let record = rebuilt::find(host.document(), id).unwrap();
        let faces: usize = record
            .mesh
            .polygons
            .iter()
            .filter(|p| {
                let v = p.vertices();
                (0..v.len()).all(|i| (i + 1..v.len()).all(|j| v[i] != v[j]))
            })
            .map(|p| p.sides as usize - 2)
            .sum();
        assert_eq!(back.triangles.len(), faces);
    }

    #[test]
    fn seams_are_drawn_over_the_view_once_unwrapped() {
        let ctx = egui::Context::default();
        let mut doc = Document::sphere();
        models::ensure(&mut doc);
        let id = models::all(&doc)[0].id;
        let mut plugin = AutoUv {
            shown: Some(id),
            ..Default::default()
        };
        let frame = |plugin: &mut AutoUv, doc: &Document| {
            let camera = crate::viewport::Camera::default();
            let rect = egui::Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(640., 480.));
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(rect),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let view = ViewportView::new(rect, doc, &camera, false, 50.);
                        plugin.viewport_overlay(ui.painter(), &view);
                    });
                },
            );
            output
                .shapes
                .iter()
                .filter(|s| matches!(&s.shape, egui::Shape::Mesh(m) if m.texture_id != egui::TextureId::default()))
                .count()
        };
        assert_eq!(frame(&mut plugin, &doc), 0);
        unwrap_model(&mut plugin, &mut doc, id);
        plugin.shown = Some(id);
        let started = Instant::now();
        while frame(&mut plugin, &doc) == 0 {
            assert!(started.elapsed().as_secs() < 60, "seams never drawn");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        plugin.settings.show_seams = false;
        assert_eq!(frame(&mut plugin, &doc), 0);
    }
}
