//! Send the scene's models back to ZBrush (GoZ) or Substance 3D Painter.
//!
//! **File → Send to ZBrush…** writes each chosen model as a GoZ file and asks
//! ZBrush to load them; models that came from ZBrush update their SubTools.
//! **File → Send to Painter…** reloads the mesh of the Painter project the
//! models came from, or creates a new project. Both run in the background.
pub(crate) mod mesh;
pub(crate) mod painter;
mod painter_materials;
pub(crate) mod zbrush;

use crate::{ACCENT, BeaverApp, controls, document::Document, goz, models, rebuilt};
use eframe::egui::{self, RichText};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    ZBrush,
    Painter,
}

impl Target {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::ZBrush => "ZBrush",
            Self::Painter => "Painter",
        }
    }

    fn tone(self) -> egui::Color32 {
        match self {
            Self::ZBrush => controls::GOZ,
            Self::Painter => controls::MATERIAL,
        }
    }
}

enum Outcome {
    /// Files written, and whether ZBrush could be asked to load them.
    ZBrush(Vec<zbrush::Sent>, Result<(), String>),
    Painter(String),
}

/// A send, run on its own thread with shared progress text and cancel flag.
type Work = Box<dyn FnOnce(&Mutex<String>, &AtomicBool) -> Result<Outcome, String> + Send>;

pub(crate) struct Job {
    target: Target,
    /// How many models are being sent.
    models: usize,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<String>>,
    receiver: mpsc::Receiver<Result<Outcome, String>>,
}

struct Dialog {
    target: Target,
    chosen: BTreeSet<u64>,
    new_project: bool,
    /// Why the last Send did not start.
    error: Option<String>,
    rows: Vec<Row>,
    /// Scene size when `rows` was built; rebuilt when it changes.
    built_for: (usize, usize, usize),
}

/// A model that can be sent, with its links for the dialog.
struct Row {
    id: u64,
    tags: String,
}

fn scene_key(doc: &Document) -> (usize, usize, usize) {
    (doc.triangles.len(), doc.materials.len(), doc.rebuilt.len())
}

fn rows(doc: &Document) -> Vec<Row> {
    mesh::candidates(doc)
        .into_iter()
        .map(|model| {
            let slots = rebuilt::model_slots(doc, model.id);
            let mut tags = Vec::new();
            if goz_source(doc, &slots).is_some() {
                tags.push("ZBrush SubTool".to_owned());
            }
            if let Some(project) = painter::projects(doc, slots).first() {
                tags.push(format!(
                    "Painter · {}",
                    project.file_name().unwrap_or_default().to_string_lossy()
                ));
            }
            if rebuilt::find(doc, model.id).is_some() {
                tags.push("retopologized".into());
            }
            Row {
                id: model.id,
                tags: tags.join(" · "),
            }
        })
        .collect()
}

#[derive(Default)]
pub(crate) struct State {
    dialog: Option<Dialog>,
    job: Option<Job>,
    /// Outcome of the last send, for MCP clients.
    last: Option<(Target, Result<String, String>)>,
}

impl State {
    pub(crate) fn running(&self) -> bool {
        self.job.is_some()
    }

    pub(crate) fn mcp_state(&self) -> Value {
        json!({
            "running": self.job.as_ref().map(|job| json!({
                "target": job.target.label(),
                "models": job.models,
                "progress": job.progress.lock().ok().map(|p| p.clone()),
                "cancelling": job.cancel.load(Ordering::Relaxed),
            })),
            "last": self.last.as_ref().map(|(target, result)| match result {
                Ok(message) => json!({"target": target.label(), "ok": true, "message": message}),
                Err(error) => json!({"target": target.label(), "ok": false, "error": error}),
            }),
        })
    }
}

/// The GoZ file a model came from or was last sent to, if it is still there.
fn goz_source(doc: &Document, slots: &[usize]) -> Option<PathBuf> {
    slots
        .iter()
        .find_map(|&slot| doc.materials[slot]["beaverGoZSource"].as_str())
        .map(PathBuf::from)
        .filter(|path| path.is_file())
}

/// What sending `ids` to `target` will do, or why it cannot.
pub(crate) struct Plan {
    pub(crate) ids: Vec<u64>,
    pub(crate) painter: Option<painter::Destination>,
    pub(crate) summary: String,
    pub(crate) problem: Option<String>,
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub(crate) fn plan(doc: &Document, target: Target, ids: &[u64], new_project: bool) -> Plan {
    let ids: Vec<u64> = models::all(doc)
        .into_iter()
        .map(|model| model.id)
        .filter(|id| ids.contains(id))
        .collect();
    let slots: Vec<usize> = ids
        .iter()
        .flat_map(|&id| rebuilt::model_slots(doc, id))
        .collect();
    let mut plan = Plan {
        ids,
        painter: None,
        summary: String::new(),
        problem: None,
    };
    if plan.ids.is_empty() {
        plan.problem = Some("Choose at least one model.".into());
        return plan;
    }
    match target {
        Target::ZBrush => {
            let linked = plan
                .ids
                .iter()
                .filter(|&&id| goz_source(doc, &rebuilt::model_slots(doc, id)).is_some())
                .count();
            let added = plan.ids.len() - linked;
            plan.summary = match (linked, added) {
                (0, added) => format!(
                    "Adds {} to ZBrush.",
                    count(added, "new SubTool", "new SubTools")
                ),
                (linked, 0) => format!(
                    "Updates {} from ZBrush.",
                    count(linked, "SubTool", "SubTools")
                ),
                (linked, added) => format!(
                    "Updates {} from ZBrush and adds {}.",
                    count(linked, "SubTool", "SubTools"),
                    count(added, "new SubTool", "new SubTools")
                ),
            };
            plan.problem = match zbrush::shared_folder() {
                Some(root) => zbrush::check_setup(&root).err(),
                None => Some("Sending to ZBrush with GoZ needs Windows or macOS.".into()),
            };
        }
        Target::Painter => {
            let has_plugin_identity = slots
                .iter()
                .any(|&slot| doc.materials[slot]["beaverPainterContext"]["projectId"].is_string());
            let projects = painter::projects(doc, slots);
            if new_project || projects.is_empty() {
                plan.painter = Some(painter::Destination::New);
                plan.summary = format!(
                    "Creates a new Painter project with mesh, textures and OpenPBR materials from {}.",
                    count(plan.ids.len(), "model", "models")
                );
            } else if let [project] = projects.as_slice() {
                let name = project
                    .file_name()
                    .unwrap_or(project.as_os_str())
                    .to_string_lossy();
                plan.summary = format!(
                    "Updates the mesh of {name} in Painter, preserving its editable layers, masks, generators and shader settings."
                );
                if !project.is_file() && !has_plugin_identity {
                    plan.problem = Some(format!(
                        "{} was not found. Send as a new Painter project instead.",
                        project.display()
                    ));
                }
                plan.painter = Some(painter::Destination::Update(project.clone()));
            } else {
                plan.problem = Some(format!(
                    "These models come from {} Painter projects. Choose models from one project, or send as a new project.",
                    projects.len()
                ));
            }
        }
    }
    plan
}

/// Models sent by default: everything for ZBrush; for Painter, the models of
/// the first linked project, or everything when none is linked.
fn default_choice(doc: &Document, target: Target) -> BTreeSet<u64> {
    let candidates = mesh::candidates(doc);
    let all = candidates.iter().map(|model| model.id).collect();
    if target == Target::ZBrush {
        return all;
    }
    let project_of = |id: u64| {
        painter::projects(doc, rebuilt::model_slots(doc, id))
            .first()
            .cloned()
    };
    let Some(first) = candidates.iter().find_map(|model| project_of(model.id)) else {
        return all;
    };
    candidates
        .iter()
        .map(|model| model.id)
        .filter(|&id| project_of(id).as_ref() == Some(&first))
        .collect()
}

impl BeaverApp {
    pub(crate) fn open_send_dialog(&mut self, target: Target) {
        if models::ensure(&mut self.doc) {
            self.unsaved = true;
        }
        self.send.dialog = Some(Dialog {
            target,
            chosen: default_choice(&self.doc, target),
            new_project: false,
            error: None,
            rows: rows(&self.doc),
            built_for: scene_key(&self.doc),
        });
    }

    pub(crate) fn send_available(&self) -> bool {
        !self.import_in_progress() && !self.send.running()
    }

    /// Start sending `ids` (all models when `None`) in the background.
    pub(crate) fn start_send(
        &mut self,
        target: Target,
        ids: Option<Vec<u64>>,
        new_project: bool,
    ) -> Result<Plan, String> {
        if self.import_in_progress() {
            return Err("Wait for the import to finish before sending.".into());
        }
        if self.send.running() {
            return Err("A send is already running.".into());
        }
        if models::ensure(&mut self.doc) {
            self.unsaved = true;
        }
        let ids = ids.unwrap_or_else(|| default_choice(&self.doc, target).into_iter().collect());
        let plan = plan(&self.doc, target, &ids, new_project);
        if let Some(problem) = &plan.problem {
            return Err(problem.clone());
        }
        let meshes = mesh::model_meshes(&self.doc, &plan.ids);
        if meshes.is_empty() {
            return Err("The chosen models have no geometry to send.".into());
        }
        let models = meshes.len();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(format!(
            "Sending {} to {}…",
            count(models, "model", "models"),
            target.label()
        )));
        let (sender, receiver) = mpsc::channel();
        let work: Work = match target {
            Target::ZBrush => {
                let outgoing: Vec<zbrush::Outgoing> = meshes
                    .into_iter()
                    .map(|mesh| zbrush::Outgoing {
                        source: goz_source(&self.doc, &mesh.slots),
                        groups: mesh
                            .slots
                            .iter()
                            .enumerate()
                            .map(|(index, &slot)| {
                                goz::imported_polygroup(&self.doc.materials[slot])
                                    .unwrap_or(index as u16 + 1)
                            })
                            .collect(),
                        mesh,
                    })
                    .collect();
                Box::new(move |progress: &Mutex<String>, _cancel: &AtomicBool| {
                    let root = zbrush::shared_folder()
                        .ok_or("Sending to ZBrush with GoZ needs Windows or macOS.")?;
                    zbrush::check_setup(&root)?;
                    let sent = zbrush::write_transfer(outgoing, &root, progress)?;
                    *progress.lock().unwrap() = "Asking ZBrush to load the models…".into();
                    Ok(Outcome::ZBrush(sent, zbrush::notify(&root)))
                })
            }
            Target::Painter => {
                let names = painter::texture_set_names(&self.doc, &meshes);
                let destination = plan.painter.clone().unwrap_or(painter::Destination::New);
                let label = match &destination {
                    painter::Destination::Update(project) => project
                        .file_stem()
                        .map_or_else(|| self.doc.name.clone(), |s| s.to_string_lossy().into()),
                    painter::Destination::New => self.doc.name.clone(),
                };
                let request = painter::Request {
                    materials: painter_materials::collect(&self.doc, &self.assets, &meshes, &names),
                    meshes,
                    names,
                    destination,
                    label,
                };
                Box::new(move |progress: &Mutex<String>, cancel: &AtomicBool| {
                    painter::run(request, progress, cancel).map(Outcome::Painter)
                })
            }
        };
        let (worker_progress, worker_cancel) = (progress.clone(), cancel.clone());
        std::thread::spawn(move || {
            let _ = sender.send(work(&worker_progress, &worker_cancel));
        });
        self.status = progress.lock().unwrap().clone();
        self.send.job = Some(Job {
            target,
            models,
            cancel,
            progress,
            receiver,
        });
        Ok(plan)
    }

    pub(crate) fn cancel_send(&mut self) {
        if let Some(job) = &self.send.job {
            job.cancel.store(true, Ordering::Relaxed);
            self.status = format!("Cancelling the send to {}…", job.target.label());
        }
    }

    pub(crate) fn poll_send(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.send.job else {
            return;
        };
        let result = match job.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => {
                if !job.cancel.load(Ordering::Relaxed) {
                    self.status = job.progress.lock().unwrap().clone();
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => Err("The send stopped unexpectedly.".into()),
        };
        let target = job.target;
        self.send.job = None;
        let result = result.and_then(|outcome| match outcome {
            Outcome::ZBrush(sent, launched) => {
                let message = self.link_goz(&sent);
                match launched {
                    Ok(()) => Ok(format!("{message} Switch to ZBrush to see them.")),
                    Err(error) => Err(format!(
                        "{message} {error} Start ZBrush and use GoZ once, then send again."
                    )),
                }
            }
            Outcome::Painter(message) => Ok(message),
        });
        self.status = match &result {
            Ok(message) => message.clone(),
            Err(error) => error.clone(),
        };
        self.send.last = Some((target, result));
    }

    /// Record where each model was sent, so the next send updates the same
    /// SubTool and ZBrush's reply replaces the model in place.
    fn link_goz(&mut self, sent: &[zbrush::Sent]) -> String {
        for sent in sent {
            let Some(path) = sent.path.to_str() else {
                continue;
            };
            for material in &mut self.doc.materials {
                if models::read(material).is_some_and(|model| model.id == sent.model)
                    && mesh::exportable(material)
                    && material["beaverGoZSource"].as_str() != Some(path)
                {
                    material["beaverGoZSource"] = json!(path);
                    self.unsaved = true;
                }
            }
        }
        let in_place = sent.iter().filter(|sent| sent.in_place).count();
        let rest = sent.len() - in_place;
        let mut message = format!("Sent {} to ZBrush", count(sent.len(), "model", "models"));
        if in_place > 0 {
            message += &format!(
                ": {} updated in place with unchanged topology",
                count(in_place, "SubTool", "SubTools")
            );
            if rest > 0 {
                message += &format!(", {} replaced or added", count(rest, "mesh", "meshes"));
            }
        }
        message + "."
    }

    pub(crate) fn send_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.send.dialog.take() else {
            return;
        };
        if dialog.built_for != scene_key(&self.doc) {
            dialog.rows = rows(&self.doc);
            dialog.built_for = scene_key(&self.doc);
        }
        let names: std::collections::HashMap<u64, String> = models::all(&self.doc)
            .into_iter()
            .map(|model| (model.id, model.name))
            .collect();
        dialog.rows.retain(|row| names.contains_key(&row.id));
        let rows = std::mem::take(&mut dialog.rows);
        dialog
            .chosen
            .retain(|id| rows.iter().any(|row| row.id == *id));
        let mut open = true;
        let mut send = false;
        let mut cancel = false;
        egui::Window::new(format!("Send to {}", dialog.target.label()))
            .id(egui::Id::new("send-dialog"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(380.)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(match dialog.target {
                    Target::ZBrush => "Models from ZBrush update their SubTools; others become new SubTools. Positions are sent as they are in Beaver, including moves and retopology.",
                    Target::Painter => "Sends the mesh, textures and OpenPBR materials. Texture Sets match surface names; editable Beaver3D material groups preserve existing paint layers. Requires Painter 12.1 or newer. Beaver does not save the Painter project.",
                });
                ui.horizontal(|ui| {
                    if ui.small_button("All").clicked() {
                        dialog.chosen = rows.iter().map(|row| row.id).collect();
                    }
                    if ui.small_button("None").clicked() {
                        dialog.chosen.clear();
                    }
                });
                egui::ScrollArea::vertical()
                    .id_salt("send-models")
                    .max_height(220.)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for row in &rows {
                            let mut chosen = dialog.chosen.contains(&row.id);
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut chosen, &names[&row.id]).changed() {
                                    dialog.error = None;
                                    if chosen {
                                        dialog.chosen.insert(row.id);
                                    } else {
                                        dialog.chosen.remove(&row.id);
                                    }
                                }
                                if !row.tags.is_empty() {
                                    ui.label(RichText::new(&row.tags).small().weak());
                                }
                            });
                        }
                        if rows.is_empty() {
                            ui.label(RichText::new("The scene has no models to send.").weak());
                        }
                    });
                let ids: Vec<u64> = dialog.chosen.iter().copied().collect();
                if dialog.target == Target::Painter
                    && !painter::projects(
                        &self.doc,
                        ids.iter().flat_map(|&id| rebuilt::model_slots(&self.doc, id)),
                    )
                    .is_empty()
                {
                    ui.checkbox(&mut dialog.new_project, "Create a new Painter project instead");
                }
                let plan = plan(&self.doc, dialog.target, &ids, dialog.new_project);
                if !plan.summary.is_empty() {
                    ui.label(RichText::new(&plan.summary).small());
                }
                if let Some(problem) = plan.problem.as_ref().or(dialog.error.as_ref()) {
                    ui.colored_label(ACCENT, problem);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if controls::action(
                        ui,
                        plan.problem.is_none() && self.send_available(),
                        dialog.target.tone(),
                        egui::Button::new(format!("Send to {}", dialog.target.label())),
                    )
                    .clicked()
                    {
                        send = true;
                    }
                });
                if ui.button("Close").clicked() {
                    cancel = true;
                }
            });
        dialog.rows = rows;
        if send {
            let ids = dialog.chosen.iter().copied().collect();
            match self.start_send(dialog.target, Some(ids), dialog.new_project) {
                Ok(_) => return,
                Err(error) => dialog.error = Some(error),
            }
        }
        if open && !cancel {
            self.send.dialog = Some(dialog);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::*;

    #[test]
    fn painter_send_success_failure_cancel_and_disconnect_preserve_idle_refinement() {
        let mut app = crate::model_editor::tests::app();
        let ctx = egui::Context::default();
        for enabled in [false, true] {
            app.set_idle_refinement(enabled);
            for outcome in 0..4 {
                let (sender, receiver) = mpsc::channel();
                app.send.job = Some(Job {
                    target: Target::Painter,
                    models: 1,
                    cancel: Arc::new(AtomicBool::new(false)),
                    progress: Arc::new(Mutex::new("Sending…".into())),
                    receiver,
                });
                match outcome {
                    0 => sender.send(Ok(Outcome::Painter("Sent".into()))).unwrap(),
                    1 => sender.send(Err("Painter failed".into())).unwrap(),
                    2 => {
                        app.cancel_send();
                        sender.send(Err("Send cancelled".into())).unwrap();
                    }
                    _ => (),
                }
                drop(sender);
                app.poll_send(&ctx);
                assert!(!app.send.running());
                assert_eq!(app.path_preview_enabled(), enabled);
                assert_eq!(app.settings["rustPathTracing"], enabled);
            }
        }
    }

    fn painter_scene() -> Document {
        let mut doc = Document::obj("v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n", "Hero".into()).unwrap();
        doc.materials[0]["beaverPainterSource"] = json!("/art/Hero.spp");
        doc.materials[0]["beaverPainterTextureSet"] = json!("Hero_mat");
        for (name, source) in [("Sword", Some("/art/Sword.spp")), ("Floor", None)] {
            let mut part =
                Document::obj("v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n", name.into()).unwrap();
            if let Some(source) = source {
                part.materials[0]["beaverPainterSource"] = json!(source);
            }
            doc.append_model(part).unwrap();
        }
        doc
    }

    #[test]
    fn painter_defaults_to_the_first_linked_project_and_rejects_mixed_projects() {
        let doc = painter_scene();
        let models = models::all(&doc);
        let chosen = default_choice(&doc, Target::Painter);
        assert_eq!(chosen.into_iter().collect::<Vec<_>>(), [models[0].id]);
        let hero = plan(&doc, Target::Painter, &[models[0].id, models[2].id], false);
        assert_eq!(
            hero.painter,
            Some(painter::Destination::Update(PathBuf::from("/art/Hero.spp")))
        );
        assert!(
            hero.problem
                .as_deref()
                .is_some_and(|p| p.contains("not found"))
        );
        let mixed = plan(&doc, Target::Painter, &[models[0].id, models[1].id], false);
        assert!(
            mixed
                .problem
                .as_deref()
                .is_some_and(|p| p.contains("2 Painter projects"))
        );
        let fresh = plan(&doc, Target::Painter, &[models[0].id, models[1].id], true);
        assert_eq!(fresh.painter, Some(painter::Destination::New));
        assert!(fresh.problem.is_none());
        assert!(fresh.summary.contains("2 models"));
        assert_eq!(default_choice(&doc, Target::ZBrush).len(), 3);
        assert!(plan(&doc, Target::ZBrush, &[], false).problem.is_some());
    }

    #[test]
    fn mcp_checks_models_and_reports_send_state() {
        let mut app = crate::model_editor::tests::app();
        let ctx = egui::Context::default();
        let call =
            |app: &mut BeaverApp, args: Value| app.mcp_application_call("send_to_app", &args, &ctx);
        let error = call(&mut app, json!({"action":"painter","models":[999]})).unwrap_err();
        assert!(error.contains("999"), "{error}");
        assert!(call(&mut app, json!({"action":"painter","models":"all"})).is_err());
        let reply = call(&mut app, json!({"action":"cancel"})).unwrap();
        assert_eq!(reply["message"], "No send is running.");
        app.send.last = Some((Target::Painter, Err("Painter is busy".into())));
        let state = app
            .mcp_application_call("get_application_state", &json!({"section":"status"}), &ctx)
            .unwrap();
        assert!(state["status"]["send"]["running"].is_null());
        assert_eq!(state["status"]["send"]["last"]["error"], "Painter is busy");
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    #[test]
    fn zbrush_needs_a_goz_platform() {
        let mut app = crate::model_editor::tests::app();
        let error = app.start_send(Target::ZBrush, None, false).err().unwrap();
        assert!(error.contains("Windows or macOS"), "{error}");
        assert!(!app.send.running());
    }

    #[test]
    fn zbrush_sends_link_models_to_their_new_subtools() {
        let mut app = crate::model_editor::tests::app();
        let id = models::all(&app.doc)[0].id;
        let path = std::env::temp_dir().join("Beaver3D-link-test.GoZ");
        let message = app.link_goz(&[zbrush::Sent {
            model: id,
            path: path.clone(),
            in_place: false,
        }]);
        assert_eq!(message, "Sent 1 model to ZBrush.");
        assert!(app.unsaved);
        assert_eq!(
            app.doc.materials[0]["beaverGoZSource"],
            json!(path.to_str().unwrap())
        );
    }
}
