//! MCP Server: lets Claude, OpenAI Codex and other MCP clients read and
//! adjust render settings, materials and the camera, start renders and see
//! the results, so a look can be tuned by describing it.
//!
//! The plugin listens on the loopback interface while it is on (see
//! [`server`]). MCP clients start `Beaver3D --mcp` ([`bridge`]), which speaks
//! MCP over stdio and forwards each tool call here. Calls run on the UI
//! thread through [`Host`], so they follow the same rules as the panels.
//! Every operation is logged. Value edits support undo; application operations
//! use project checkpoints and clear potentially stale value undo history.

pub(crate) mod application;
pub(crate) mod bridge;
pub(crate) mod catalog;
mod extension;
mod images;
pub(crate) mod server;
pub(crate) mod tools;

use super::{Host, LIGHT_ANGLE, MANAGED_SETTINGS, Manifest, Plugin, RenderRequest};
use crate::{
    assets::{CONSTANT_INPUTS, SURFACE_MAPS},
    document::*,
    editor_lights, models,
    panel_icons::Icon,
    panel_widgets as controls,
    render_controls::RenderOverride,
    section,
    viewport::Camera,
};
use eframe::egui::{self, Color32, RichText};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use server::{Call, Server};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant, SystemTime},
};

pub(crate) const MANIFEST: Manifest = Manifest {
    id: "mcp_server",
    name: "MCP Server",
    version: "1.1.0",
    description: "Let Claude, OpenAI Codex and other MCP clients control scene files, cameras, lights, \
                  materials, rendering, animation, export and plugins without desktop input. \
                  Operations are logged; value edits support undo.",
    icon: Icon::Mcp,
};

pub(crate) fn create() -> Box<dyn Plugin> {
    Box::<McpServer>::default()
}

const LOG_LIMIT: usize = 200;
const HISTORY_LIMIT: usize = 200;
const MAX_WAIT: f64 = 600.;
const MAX_PRESET_BYTES: u64 = 64 << 20;
/// Materials listed in get_scene; get_material reads any of them.
const SCENE_MATERIAL_LIMIT: usize = 300;
/// The OpenPBR inputs get_scene shows for each material.
const SUMMARY_INPUTS: [&str; 9] = [
    "base_color",
    "base_metalness",
    "specular_roughness",
    "transmission_weight",
    "subsurface_weight",
    "coat_weight",
    "fuzz_weight",
    "emission_luminance",
    "geometry_opacity",
];
/// Every OpenPBR input get_material reports and set_material accepts.
fn material_inputs() -> impl Iterator<Item = &'static (&'static str, &'static str, V3)> {
    SURFACE_MAPS.iter().chain(&CONSTANT_INPUTS)
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    allow_changes: bool,
    reference: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            allow_changes: true,
            reference: None,
        }
    }
}

/// How to undo one change.
enum Undo {
    Settings(Map<String, Value>),
    Camera(Camera),
    Material {
        index: usize,
        inputs: Vec<(String, Value)>,
    },
}

struct Change {
    label: String,
    undo: Undo,
}

struct LogEntry {
    at: Instant,
    text: String,
    error: bool,
}

/// A render started through MCP.
struct ActiveRender {
    id: u64,
    started: Instant,
    /// Last progress seen: samples and backend.
    progress: Option<(u32, String)>,
    finished: Option<Duration>,
}

#[derive(Clone, Copy)]
struct ImageOptions {
    max_edge: u32,
    format: images::Format,
    progress_image: bool,
}

/// A call waiting for a render to finish or for its deadline.
struct Wait {
    reply: mpsc::Sender<Value>,
    deadline: Instant,
    /// Waits for this request's outcome before watching the render.
    request: Option<u64>,
    options: ImageOptions,
}

#[derive(Default)]
struct McpServer {
    settings: Settings,
    server: Option<Server>,
    calls: Option<mpsc::Receiver<Call>>,
    error: Option<String>,
    log: VecDeque<LogEntry>,
    history: Vec<Change>,
    waits: Vec<Wait>,
    render: Option<ActiveRender>,
    next_request: u64,
    last_call: Option<(Instant, String)>,
    reference: Option<(PathBuf, Option<SystemTime>, image::RgbaImage)>,
    copied: Option<(Instant, String)>,
}

impl Plugin for McpServer {
    fn application_result(&mut self, tool: &str, result: &Result<Value, String>) {
        match result {
            Ok(_) if tool != "get_application_state" => {
                self.history.clear();
                self.note(format!("{tool}: completed"), false);
            }
            Err(error) => self.note(format!("{tool}: {error}"), true),
            _ => {}
        }
    }
    fn load_settings(&mut self, settings: &Value) {
        self.settings = serde_json::from_value(settings.clone()).unwrap_or_default();
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or(Value::Null)
    }

    fn on_enable(&mut self, host: &mut Host<'_>) {
        self.start(host.egui().clone());
    }

    fn on_disable(&mut self, _host: &mut Host<'_>) {
        self.stop();
    }

    fn update(&mut self, host: &mut Host<'_>) {
        let calls: Vec<Call> = self
            .calls
            .as_ref()
            .map(|calls| calls.try_iter().collect())
            .unwrap_or_default();
        for call in calls {
            self.last_call = Some((Instant::now(), call.tool.clone()));
            if let Some(result) = self.handle(&call, host) {
                let _ = call.reply.send(result);
            }
        }
        self.track_render(host);
        self.resolve_waits(host);
        if !self.waits.is_empty() || self.render.as_ref().is_some_and(|r| r.finished.is_none()) {
            host.egui()
                .request_repaint_after(Duration::from_millis(100));
        }
    }

    fn panel(&mut self, ui: &mut egui::Ui, host: &mut Host<'_>) {
        self.draw_panel(ui, host);
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn number_or(value: &Value, default: f64) -> f64 {
    value.as_f64().filter(|v| v.is_finite()).unwrap_or(default)
}

/// Compact JSON for log lines.
fn short(value: &Value) -> String {
    let text = match value {
        Value::Number(n) => n
            .as_f64()
            .map(|f| format!("{}", (f * 1000.).round() / 1000.))
            .unwrap_or_else(|| n.to_string()),
        Value::Array(items) if items.iter().all(Value::is_number) => format!(
            "[{}]",
            items.iter().map(short).collect::<Vec<_>>().join(", ")
        ),
        other => other.to_string(),
    };
    if text.chars().count() > 40 {
        format!("{}…", text.chars().take(39).collect::<String>())
    } else {
        text
    }
}

fn ago(at: Instant) -> String {
    let seconds = at.elapsed().as_secs();
    match seconds {
        0..=4 => "now".into(),
        5..=59 => format!("{seconds} s ago"),
        60..=3599 => format!("{} min ago", seconds / 60),
        _ => format!("{} h ago", seconds / 3600),
    }
}

impl McpServer {
    fn start(&mut self, ctx: egui::Context) {
        self.stop();
        let (sender, receiver) = mpsc::channel();
        match Server::start(ctx, sender) {
            Ok(server) => {
                self.note(format!("Listening on 127.0.0.1:{}", server.port), false);
                self.server = Some(server);
                self.calls = Some(receiver);
                self.error = None;
            }
            Err(error) => {
                self.note(error.clone(), true);
                self.error = Some(error);
            }
        }
    }

    fn stop(&mut self) {
        for wait in self.waits.drain(..) {
            let _ = wait.reply.send(tools::error(
                "The MCP Server plugin was turned off in Beaver3D.",
            ));
        }
        self.calls = None;
        self.server = None;
    }

    fn note(&mut self, text: impl Into<String>, error: bool) {
        self.log.push_front(LogEntry {
            at: Instant::now(),
            text: text.into(),
            error,
        });
        self.log.truncate(LOG_LIMIT);
    }

    fn record(&mut self, label: String, undo: Undo) {
        self.note(label.clone(), false);
        self.history.push(Change { label, undo });
        if self.history.len() > HISTORY_LIMIT {
            self.history.remove(0);
        }
    }

    /// Run one tool call. `None` when the reply is sent later (render waits).
    fn handle(&mut self, call: &Call, host: &mut Host<'_>) -> Option<Value> {
        let args = &call.arguments;
        if tools::CHANGING.contains(&call.tool.as_str()) && !self.settings.allow_changes {
            let message = "Changes are turned off in Beaver3D's MCP Server panel (Allow changes).";
            self.note(format!("{}: refused, changes are off", call.tool), true);
            return Some(tools::error(message));
        }
        if application::is_tool(&call.tool) {
            host.request_application(Call {
                tool: call.tool.clone(),
                arguments: call.arguments.clone(),
                reply: call.reply.clone(),
            });
            self.note(
                format!(
                    "{}: {}",
                    call.tool,
                    args["reason"]
                        .as_str()
                        .unwrap_or("MCP application operation")
                ),
                false,
            );
            return None;
        }
        let result = match call.tool.as_str() {
            "get_scene" => Ok(self.get_scene(host)),
            "get_settings" => self.get_settings(args, host),
            "set_settings" => self.set_settings(args, host),
            "set_camera" => self.set_camera(args, host),
            "get_material" => get_material(args, host),
            "set_material" => self.set_material(args, host),
            "render" => return self.start_render(call, host),
            "get_render" => return self.get_render(call, host),
            "pause_render" | "resume_render" => {
                if host
                    .render_view()
                    .is_some_and(|view| view.running.is_some())
                {
                    let paused = call.tool == "pause_render";
                    host.pause_render(paused);
                    let message = if paused {
                        "Render pause requested. In-flight work will finish; accumulated samples are retained."
                    } else {
                        "Resuming the render from accumulated samples."
                    };
                    self.note(message, false);
                    Ok(tools::text(message))
                } else {
                    Ok(tools::text("No render is running."))
                }
            }
            "cancel_render" => {
                if host
                    .render_view()
                    .is_some_and(|view| view.running.is_some())
                {
                    host.cancel_render();
                    self.note("Cancelled the render", false);
                    Ok(tools::text("Cancelling the render."))
                } else {
                    Ok(tools::text("No render is running."))
                }
            }
            "compare_to_reference" => self.compare(args, host),
            "undo" => self.undo(args, host),
            "load_preset" => self.load_preset(args, host),
            "save_render" => self.save_render(args, host),
            other => Err(format!("Beaver3D has no tool named {other}.")),
        };
        Some(result.unwrap_or_else(|error| {
            self.note(format!("{}: {error}", call.tool), true);
            tools::error(error)
        }))
    }

    fn get_scene(&self, host: &Host<'_>) -> Value {
        let doc = host.document();
        let settings = host.settings().cloned().unwrap_or(Value::Null);
        let lights = editor_lights::all(doc);
        let materials: Vec<Value> = doc
            .materials
            .iter()
            .enumerate()
            .filter(|(_, m)| m["beaverAnalyticLight"] != true)
            .take(SCENE_MATERIAL_LIMIT)
            .map(|(index, material)| {
                let mut entry = json!({"index": index, "name": material["name"]});
                if let Some(model) = models::read(material) {
                    entry["model"] = json!(model.name);
                }
                for key in SUMMARY_INPUTS {
                    let value = &material["inputs"][key]["value"];
                    if !value.is_null() {
                        entry[key] = value.clone();
                    }
                }
                let textured: Vec<&str> = SURFACE_MAPS
                    .iter()
                    .map(|(key, _, _)| *key)
                    .filter(|key| !material["inputs"][key]["texture"].is_null())
                    .collect();
                if !textured.is_empty() {
                    entry["textures"] = json!(textured);
                }
                entry
            })
            .collect();
        let surfaces = doc
            .materials
            .iter()
            .filter(|m| m["beaverAnalyticLight"] != true)
            .count();
        let render = host.render_view().map(|view| {
            let state = match (&view.running, view.image) {
                (Some((samples, backend)), _) => json!({
                    "state": "rendering",
                    "samples": samples,
                    "backend": backend,
                    "gpuShaders": crate::gpu::shader_status().map(|s| s.summary),
                }),
                (None, Some(image)) => {
                    json!({"state": "finished", "size": image.size, "status": view.status})
                }
                (None, None) => json!({"state": "none"}),
            };
            json!({"output": view.output_size, "last": state})
        });
        let camera = host
            .camera()
            .map(|camera| serde_json::to_value(camera).unwrap_or_default());
        let lens = json!({
            "focalLength": settings.get("focalLength").cloned().unwrap_or(json!(50.)),
            "depthOfField": settings["depthOfField"] == true,
            "fStop": settings.get("fStop").cloned().unwrap_or(json!(5.6)),
            "orthographic": settings["orthographic"] == true,
        });
        let summary = json!({
            "name": doc.name,
            "triangles": doc.triangles.len(),
            "models": models::all(doc).iter().map(|m| json!({"id": m.id, "name": m.name})).collect::<Vec<_>>(),
            "materials": materials,
            "materialCount": surfaces,
            "lights": lights.iter().map(|(index, light)| json!({
                "material": index,
                "role": light.studio_role.as_deref().unwrap_or("area"),
                "enabled": light.enabled,
                "color": light.color,
                "intensity": light.intensity,
            })).collect::<Vec<_>>(),
            "importedLights": doc.materials.iter().filter(|m| m["beaverAnalyticLight"] == true && !m["beaverEditorLight"].is_object()).count(),
            "environment": doc.environment.as_ref().map(|e| e.filename.clone()),
            "camera": camera,
            "lightAngle": host.light_angle(),
            "lens": lens,
            "display": {
                "viewTransform": settings.get("viewTransform").cloned().unwrap_or(json!("filmic")),
                "exposure": settings.get("exposure").cloned().unwrap_or(json!(0.)),
            },
            "render": render,
            "reference": self.settings.reference,
            "allowChanges": self.settings.allow_changes,
        });
        tools::text(catalog::tidy(&summary).to_string())
    }

    fn get_settings(&self, args: &Value, host: &Host<'_>) -> Result<Value, String> {
        let settings = host.settings().ok_or("Settings are not available.")?;
        let group = match args["group"].as_str() {
            None => None,
            Some(name) => Some(
                catalog::Group::parse(name).ok_or(format!("There is no settings group {name}."))?,
            ),
        };
        let keys: Option<Vec<&str>> = args["keys"]
            .as_array()
            .map(|keys| keys.iter().filter_map(Value::as_str).collect());
        let mut lines =
            vec!["Current values, defaults filled in. Change them with set_settings.".to_owned()];
        let mut heading = None;
        for entry in catalog::ENTRIES {
            if group.is_some_and(|group| group != entry.group)
                || keys.as_ref().is_some_and(|keys| !keys.contains(&entry.key))
            {
                continue;
            }
            if heading != Some(entry.group) {
                heading = Some(entry.group);
                lines.push(format!("\n# {}", entry.group.name()));
            }
            lines.push(entry.line(&effective(entry, settings, host.light_angle())));
        }
        let matched = lines.len();
        if let Some(stored) = settings.as_object() {
            for (key, value) in stored {
                let wanted = keys
                    .as_ref()
                    .is_some_and(|keys| keys.contains(&key.as_str()))
                    || (args["include_other"] == true && keys.is_none());
                if catalog::find(key).is_some() || !wanted {
                    continue;
                }
                if lines.len() == matched {
                    lines.push("\n# other (stored, not catalogued)".into());
                }
                let managed = if MANAGED_SETTINGS.contains(&key.as_str()) {
                    " — managed by Beaver3D, read-only here"
                } else {
                    ""
                };
                lines.push(format!(
                    "{key} = {}{managed}",
                    catalog::tidy(&catalog::summarize(value))
                ));
            }
        }
        if lines.len() == 1 {
            return Err("No settings matched.".into());
        }
        Ok(tools::text(lines.join("\n")))
    }

    fn set_settings(&mut self, args: &Value, host: &mut Host<'_>) -> Result<Value, String> {
        let values = args["values"]
            .as_object()
            .filter(|values| !values.is_empty())
            .ok_or("values must be an object of setting keys and values.")?;
        let settings = host.settings().ok_or("Settings are not available.")?;
        let mut checked = Map::new();
        let mut notes = Vec::new();
        for (key, value) in values {
            if MANAGED_SETTINGS.contains(&key.as_str()) {
                return Err(format!(
                    "{key} holds data Beaver3D manages; use the dedicated MCP application tool{}.",
                    if key == "rustCamera" {
                        " or set_camera"
                    } else {
                        ""
                    }
                ));
            }
            let value = match catalog::find(key) {
                Some(entry) => entry.check(value)?,
                None if settings.get(key).is_some_and(|v| !v.is_null()) => {
                    notes.push(format!("{key} is not in the catalogue; stored as given."));
                    value.clone()
                }
                None => {
                    let hint = catalog::ENTRIES
                        .iter()
                        .find(|e| e.key.eq_ignore_ascii_case(key))
                        .map(|e| format!(" Did you mean {}?", e.key))
                        .unwrap_or_default();
                    return Err(format!(
                        "Unknown setting {key}.{hint} get_settings lists them."
                    ));
                }
            };
            if key == "viewTransform" {
                let table = match value.as_str() {
                    Some("aces") => Some("rustAcesDisplay"),
                    Some("ocio") => Some("rustOcioDisplay"),
                    _ => None,
                };
                if let Some(table) = table
                    && settings[table].is_null()
                {
                    return Err(format!(
                        "viewTransform {value} needs a display table. Use display_transform with action aces or ocio to prepare it, or load a preset containing it."
                    ));
                }
            }
            checked.insert(key.clone(), value);
        }
        let before: Vec<(String, Value)> = checked
            .keys()
            .map(|key| (key.clone(), shown(key, settings, host.light_angle())))
            .collect();
        let previous = host.update_settings(&checked)?;
        let after = host.settings().ok_or("Settings are not available.")?;
        let changes: Vec<String> = before
            .iter()
            .map(|(key, old)| {
                format!(
                    "{key} {} → {}",
                    short(old),
                    short(&shown(key, after, host.light_angle()))
                )
            })
            .collect();
        let label = labelled(&changes.join(", "), &args["reason"]);
        self.record(label, Undo::Settings(previous.into_iter().collect()));
        let mut text = format!("Changed {}.", changes.join("; "));
        for note in notes {
            text.push(' ');
            text.push_str(&note);
        }
        Ok(tools::text(text))
    }

    fn set_camera(&mut self, args: &Value, host: &mut Host<'_>) -> Result<Value, String> {
        let current = host.camera().ok_or("The camera is not available.")?.clone();
        let relative = args["relative"] == true;
        let mut camera = current.clone();
        let apply = |value: &Value, field: &mut f32, name: &str| -> Result<bool, String> {
            if value.is_null() {
                return Ok(false);
            }
            let v = value
                .as_f64()
                .filter(|v| v.is_finite())
                .ok_or(format!("{name} must be a number."))? as f32;
            *field = if relative { *field + v } else { v };
            Ok(true)
        };
        let mut changed = false;
        changed |= apply(&args["yaw"], &mut camera.yaw, "yaw")?;
        changed |= apply(&args["pitch"], &mut camera.pitch, "pitch")?;
        changed |= apply(&args["roll"], &mut camera.roll, "roll")?;
        changed |= apply(&args["distance"], &mut camera.distance, "distance")?;
        if !args["pan"].is_null() {
            let pan = args["pan"]
                .as_array()
                .filter(|pan| pan.len() == 2)
                .ok_or("pan must be [x, y].")?;
            for (axis, value) in pan.iter().enumerate() {
                changed |= apply(value, &mut camera.pan[axis], "pan")?;
            }
        }
        if !changed {
            return Err("Give at least one of yaw, pitch, roll, distance or pan.".into());
        }
        let previous = host.set_camera(camera)?;
        let now = host.camera().cloned().unwrap_or_default();
        let describe = |c: &Camera| {
            format!(
                "yaw {:.3}, pitch {:.3}, roll {:.3}, distance {:.3}, pan [{:.3}, {:.3}]",
                c.yaw, c.pitch, c.roll, c.distance, c.pan[0], c.pan[1]
            )
        };
        let label = labelled(&format!("camera → {}", describe(&now)), &args["reason"]);
        self.record(label, Undo::Camera(previous));
        Ok(tools::text(format!("Camera is now {}.", describe(&now))))
    }

    fn set_material(&mut self, args: &Value, host: &mut Host<'_>) -> Result<Value, String> {
        let index = find_material(host, &args["material"])?;
        let inputs = args["inputs"]
            .as_object()
            .filter(|inputs| !inputs.is_empty())
            .ok_or("inputs must map OpenPBR input names to values.")?;
        let material = &host.document().materials[index];
        let name = material["name"].as_str().unwrap_or("material").to_owned();
        if material["beaverAnalyticLight"] == true {
            return Err("That material is a light; use edit_light.".into());
        }
        let mut updates = Vec::new();
        for (key, value) in inputs {
            let Some((_, label, default)) =
                material_inputs().find(|(name, _, _)| *name == key.as_str())
            else {
                return Err(format!(
                    "{key} is not an OpenPBR input Beaver3D renders; get_material lists them."
                ));
            };
            let rgb = match value {
                Value::Null => None,
                Value::Number(n) => {
                    let v = n
                        .as_f64()
                        .filter(|v| v.is_finite())
                        .ok_or("Values must be finite.")?;
                    Some([v; 3])
                }
                Value::Array(items) if items.len() == 3 => {
                    let mut rgb = [0.; 3];
                    for (c, item) in rgb.iter_mut().zip(items) {
                        *c = item
                            .as_f64()
                            .filter(|v| v.is_finite())
                            .ok_or(format!("{key} must be a number or [r, g, b]."))?;
                    }
                    Some(rgb)
                }
                _ => return Err(format!("{key} must be a number or [r, g, b].")),
            };
            let mut input = host.material_input(index, key);
            match rgb {
                Some(rgb) => {
                    if !input.is_object() {
                        input = json!({});
                    }
                    input["value"] = json!(rgb);
                }
                None => {
                    if let Some(fields) = input.as_object_mut() {
                        fields.remove("value");
                        if fields.is_empty() {
                            input = Value::Null;
                        }
                    }
                }
            }
            let old = input_value(&host.material_input(index, key), *default);
            updates.push((
                key.clone(),
                *label,
                input,
                old,
                rgb.unwrap_or(default.map(f64::from)),
            ));
        }
        let mut previous = Vec::new();
        let mut changes = Vec::new();
        for (key, label, input, old, new) in updates {
            let textured = !input["texture"].is_null();
            previous.push((key.clone(), host.set_material_input(index, &key, input)?));
            changes.push(format!(
                "{label} {} → {}{}",
                short(&json!(old)),
                short(&json!(new)),
                if textured { " (× texture)" } else { "" }
            ));
        }
        let label = labelled(&format!("{name}: {}", changes.join(", ")), &args["reason"]);
        self.record(
            label,
            Undo::Material {
                index,
                inputs: previous,
            },
        );
        Ok(tools::text(format!("{name}: {}.", changes.join("; "))))
    }

    fn undo(&mut self, args: &Value, host: &mut Host<'_>) -> Result<Value, String> {
        let steps = args["steps"].as_u64().unwrap_or(1).clamp(1, 50) as usize;
        if self.history.is_empty() {
            return Err("There is nothing to undo.".into());
        }
        let mut undone = Vec::new();
        for _ in 0..steps {
            let Some(change) = self.history.pop() else {
                break;
            };
            let applied = match &change.undo {
                Undo::Settings(values) => host.apply_settings_preset(values).map(drop),
                Undo::Camera(camera) => host.set_camera(camera.clone()).map(drop),
                Undo::Material { index, inputs } => {
                    inputs.iter().rev().try_for_each(|(key, input)| {
                        host.set_material_input(*index, key, input.clone())
                            .map(drop)
                    })
                }
            };
            if let Err(error) = applied {
                self.history.push(change);
                return Err(format!("Could not undo: {error}"));
            }
            undone.push(change.label);
        }
        let text = format!("Undid {}", undone.join("; "));
        self.note(text.clone(), false);
        Ok(tools::text(text))
    }

    fn load_preset(&mut self, args: &Value, host: &mut Host<'_>) -> Result<Value, String> {
        let path = absolute_path(&args["path"])?;
        let size = std::fs::metadata(&path)
            .map_err(|e| format!("Could not read {}: {e}", path.display()))?
            .len();
        if size > MAX_PRESET_BYTES {
            return Err("That file is too large to be a settings preset.".into());
        }
        let preset: Value = std::fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
            .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        let Value::Object(mut values) = preset else {
            return Err("A preset is a JSON object.".into());
        };
        let metadata = values.remove("beaverPreset").unwrap_or(Value::Null);
        if metadata["version"] != 1 || metadata["scope"] != "render-settings" {
            return Err("Only render-settings presets (beaverPreset.scope \"render-settings\", version 1) can be loaded here. Full studio presets also replace camera and lights: use studio_preset with action load.".into());
        }
        let name = metadata["name"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| {
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into()
            });
        let previous = host.apply_settings_preset(&values)?;
        let label = labelled(
            &format!("loaded preset {name} ({} settings)", values.len()),
            &args["reason"],
        );
        self.record(label, Undo::Settings(previous.into_iter().collect()));
        Ok(tools::text(format!(
            "Loaded {name}: {} settings merged. The camera, lights, geometry and materials are unchanged.",
            values.len()
        )))
    }

    fn save_render(&mut self, args: &Value, host: &Host<'_>) -> Result<Value, String> {
        let path = absolute_path(&args["path"])?;
        let view = host.render_view().ok_or("Renders are not available.")?;
        if view.running.is_some() {
            return Err("Wait for the render to finish.".into());
        }
        if path.exists() && args["overwrite"] != true {
            return Err(format!(
                "{} already exists. Pass overwrite true to replace it.",
                path.display()
            ));
        }
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        match extension.as_deref() {
            Some("png") => {
                let image = view.image.ok_or("There is no finished render to save.")?;
                crate::render_job::write_png_with_alpha(&path, image, view.alpha)?;
            }
            Some("exr") => {
                let linear = view.linear.ok_or(
                    "This render has no linear data; save it as .png, or render with path tracing.",
                )?;
                linear.save(&path)?;
            }
            _ => return Err("Use a path ending in .png or .exr.".into()),
        }
        self.note(format!("Saved {}", path.display()), false);
        Ok(tools::text(format!("Saved {}.", path.display())))
    }

    fn start_render(&mut self, call: &Call, host: &mut Host<'_>) -> Option<Value> {
        let args = &call.arguments;
        let fail = |this: &mut Self, error: String| {
            this.note(format!("render: {error}"), true);
            Some(tools::error(error))
        };
        if host
            .render_view()
            .is_some_and(|view| view.running.is_some())
        {
            return fail(
                self,
                "A render is already running. Call get_render to wait for it, or cancel_render."
                    .into(),
            );
        }
        let options = match image_options(args, false) {
            Ok(options) => options,
            Err(error) => return fail(self, error),
        };
        let overrides = RenderOverride {
            width: args["width"].as_u64().map(|w| w as usize),
            samples: args["samples"]
                .as_u64()
                .map(|s| s.min(u32::MAX as u64) as u32),
        };
        let target_samples = overrides.samples.unwrap_or_else(|| {
            host.settings()
                .map_or(64., |s| number_or(&s["pathTraceSamples"], 64.)) as u32
        });
        self.next_request += 1;
        let id = self.next_request;
        if let Err(error) = host.request_render(RenderRequest { id, overrides }) {
            return fail(self, error);
        }
        let size = host
            .render_view()
            .map(|view| view.output_size)
            .unwrap_or_default();
        let width = overrides.width.unwrap_or(size[0]);
        self.note(
            format!("Rendering {width} px wide, {target_samples} samples"),
            false,
        );
        self.render = Some(ActiveRender {
            id,
            started: Instant::now(),
            progress: None,
            finished: None,
        });
        self.waits.push(Wait {
            reply: call.reply.clone(),
            deadline: deadline(&args["wait_seconds"], 45.),
            request: Some(id),
            options,
        });
        None
    }

    fn get_render(&mut self, call: &Call, host: &Host<'_>) -> Option<Value> {
        let options = match image_options(&call.arguments, true) {
            Ok(options) => options,
            Err(error) => return Some(tools::error(error)),
        };
        if host
            .render_view()
            .is_some_and(|view| view.running.is_some() && view.paused)
        {
            return Some(self.progress_result(host, options));
        }
        if host.render_view().is_none_or(|view| view.running.is_none()) {
            return Some(self.render_result(host, options));
        }
        self.waits.push(Wait {
            reply: call.reply.clone(),
            deadline: deadline(&call.arguments["wait_seconds"], 0.),
            request: None,
            options,
        });
        None
    }

    /// Follow the render this plugin requested.
    fn track_render(&mut self, host: &Host<'_>) {
        let Some(view) = host.render_view() else {
            return;
        };
        let Some(render) = self.render.as_mut().filter(|r| r.finished.is_none()) else {
            return;
        };
        match view.request {
            Some((id, Err(error))) if *id == render.id => {
                let error = error.clone();
                self.render = None;
                self.note(format!("render: {error}"), true);
            }
            Some((id, Ok(()))) if *id == render.id => {
                if let Some(progress) = &view.running {
                    render.progress = Some(progress.clone());
                } else {
                    render.finished = Some(render.started.elapsed());
                    let text = view.status.to_owned();
                    self.note(text, false);
                }
            }
            _ => {}
        }
    }

    fn resolve_waits(&mut self, host: &Host<'_>) {
        if self.waits.is_empty() {
            return;
        }
        let Some(view) = host.render_view() else {
            return;
        };
        let now = Instant::now();
        let waits = std::mem::take(&mut self.waits);
        for wait in waits {
            let outcome = wait
                .request
                .and_then(|id| view.request.filter(|(request, _)| *request == id));
            let result = match (wait.request, outcome) {
                // The request has not reached the app yet.
                (Some(_), None) if now < wait.deadline + Duration::from_secs(5) => {
                    self.waits.push(wait);
                    continue;
                }
                (Some(_), None) => Some(tools::error("The render request was not picked up.")),
                (_, Some((_, Err(error)))) => Some(tools::error(error.clone())),
                _ if view.running.is_none() => Some(self.render_result(host, wait.options)),
                _ if view.paused || now >= wait.deadline => {
                    Some(self.progress_result(host, wait.options))
                }
                _ => None,
            };
            match result {
                Some(result) => {
                    let _ = wait.reply.send(result);
                }
                None => self.waits.push(wait),
            }
        }
    }

    fn progress_result(&self, host: &Host<'_>, options: ImageOptions) -> Value {
        let view = host.render_view().expect("checked by the caller");
        let (samples, backend) = view.running.clone().unwrap_or_default();
        let ours = self.render.as_ref().filter(|r| r.finished.is_none());
        let target = view.target_samples;
        let elapsed = ours
            .map(|r| format!(" after {:.0} s", r.started.elapsed().as_secs_f32()))
            .unwrap_or_default();
        let state = if view.paused {
            "Render paused (in-flight work may finish)"
        } else {
            "Still rendering"
        };
        let mut content = vec![json!({"type": "text", "text": format!(
            "{state}: {samples} of {target} samples{elapsed} on {backend}. Call get_render with wait_seconds to keep waiting, or pause_render, resume_render, or cancel_render."
        )})];
        if options.progress_image
            && let Some(image) = view.progress
            && let Ok(block) =
                images::content(&images::rgba(image), options.max_edge, options.format)
        {
            content.push(block);
        }
        json!({"content": content, "isError": false})
    }

    fn render_result(&mut self, host: &Host<'_>, options: ImageOptions) -> Value {
        let view = host.render_view().expect("checked by the caller");
        let Some(image) = view.image else {
            let reason = if view.status.is_empty() {
                "There is no finished render yet; call render first.".to_owned()
            } else {
                format!(
                    "There is no finished render. Beaver3D says: {}",
                    view.status
                )
            };
            return tools::error(reason);
        };
        let rgba = images::rgba(image);
        let stats = images::stats(&rgba);
        let [width, height] = image.size;
        let mut text = format!("{width}×{height}. {}", view.status);
        if let Some(render) = &self.render
            && let Some(elapsed) = render.finished
        {
            text.push_str(&format!(" Took {:.1} s.", elapsed.as_secs_f32()));
        }
        text.push_str(&format!("\n{}", stats.describe()));
        if let Some(path) = self.settings.reference.clone() {
            match self.reference_image(&path) {
                Ok(reference) => {
                    let error = images::mean_error(&rgba, &reference, images::Fit::Cover);
                    text.push_str(&format!(
                        "\nMean absolute error against {}: {error:.1}/255 (compare_to_reference shows where).",
                        path.display()
                    ));
                }
                Err(error) => text.push_str(&format!("\nReference: {error}")),
            }
        }
        let mut content = vec![json!({"type": "text", "text": text})];
        match images::content(&rgba, options.max_edge, options.format) {
            Ok(block) => content.push(block),
            Err(error) => return tools::error(format!("Could not encode the image: {error}")),
        }
        json!({"content": content, "isError": false})
    }

    fn reference_image(&mut self, path: &Path) -> Result<image::RgbaImage, String> {
        let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        if let Some((cached, stamp, image)) = &self.reference
            && cached == path
            && *stamp == modified
        {
            return Ok(image.clone());
        }
        let image = images::load_reference(path)?;
        self.reference = Some((path.to_path_buf(), modified, image.clone()));
        Ok(image)
    }

    fn compare(&mut self, args: &Value, host: &Host<'_>) -> Result<Value, String> {
        let path = match &args["path"] {
            Value::Null => self
                .settings
                .reference
                .clone()
                .ok_or("Give the path of a reference image.")?,
            value => absolute_path(value)?,
        };
        let fit = images::Fit::parse(&args["fit"])?;
        let edge = args["max_edge"]
            .as_u64()
            .map_or(768, |e| e as u32)
            .clamp(128, 2048);
        let view = host.render_view().ok_or("Renders are not available.")?;
        let image = view
            .image
            .ok_or("There is no finished render to compare; call render first.")?;
        let render = images::rgba(image);
        let reference = self.reference_image(&path)?;
        let comparison = images::compare(&render, &reference, fit, edge);
        if self.settings.reference.as_ref() != Some(&path) {
            self.settings.reference = Some(path.clone());
            self.note(format!("Reference image: {}", path.display()), false);
        }
        Ok(json!({"content": [
            {"type": "text", "text": format!("{}\nFirst image: render (left) | reference (right). Second image: difference, 4× amplified; black matches.", comparison.text)},
            images::content(&comparison.side_by_side, edge * 2 + 8, images::Format::Jpeg)?,
            images::content(&comparison.difference, edge, images::Format::Jpeg)?,
        ], "isError": false}))
    }
}

/// The value a setting has now, with its default filled in.
fn effective(entry: &catalog::Entry, settings: &Value, light_angle: Option<f32>) -> Value {
    if entry.key == LIGHT_ANGLE {
        return light_angle.map_or(Value::Null, |angle| json!(angle));
    }
    match crate::setting_value(settings, entry.key) {
        value if !value.is_null() => value.clone(),
        _ => entry.default_value(),
    }
}

fn shown(key: &str, settings: &Value, light_angle: Option<f32>) -> Value {
    match catalog::find(key) {
        Some(entry) => effective(entry, settings, light_angle),
        None => settings.get(key).cloned().unwrap_or(Value::Null),
    }
}

fn labelled(change: &str, reason: &Value) -> String {
    match reason.as_str().map(str::trim).filter(|r| !r.is_empty()) {
        Some(reason) => format!(
            "{change} — {}",
            reason.chars().take(120).collect::<String>()
        ),
        None => change.to_owned(),
    }
}

fn input_value(input: &Value, default: V3) -> [f64; 3] {
    std::array::from_fn(|i| input["value"][i].as_f64().unwrap_or(default[i] as f64))
}

fn find_material(host: &Host<'_>, which: &Value) -> Result<usize, String> {
    material_index(which, host.document())
}

fn material_index(which: &Value, doc: &Document) -> Result<usize, String> {
    let materials = &doc.materials;
    if let Some(index) = which.as_u64() {
        let index = index as usize;
        return if index < materials.len() {
            Ok(index)
        } else {
            Err(format!(
                "There is no material {index}; get_scene lists them."
            ))
        };
    }
    let name = which
        .as_str()
        .ok_or("material must be an index or a name.")?;
    let matches = |exact: bool| -> Vec<usize> {
        materials
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                m["name"].as_str().is_some_and(|n| {
                    if exact {
                        n == name
                    } else {
                        n.eq_ignore_ascii_case(name)
                    }
                })
            })
            .map(|(i, _)| i)
            .collect()
    };
    let found = Some(matches(true))
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| matches(false));
    match found.as_slice() {
        [index] => Ok(*index),
        [] => Err(format!(
            "No material is named {name}; get_scene lists them."
        )),
        several => Err(format!(
            "{} materials are named {name}; use an index: {several:?}.",
            several.len()
        )),
    }
}

fn get_material(args: &Value, host: &Host<'_>) -> Result<Value, String> {
    let index = find_material(host, &args["material"])?;
    let material = &host.document().materials[index];
    let mut inputs = Map::new();
    for &(key, label, default) in material_inputs() {
        let input = &material["inputs"][key];
        let mut entry = json!({
            "label": label,
            "value": input_value(input, default),
            "default": default,
        });
        if input["value"].is_null() {
            entry["unset"] = json!(true);
        }
        if !input["texture"].is_null() {
            entry["texture"] = input["texture"]["filename"].clone();
            entry["textureSettings"] = catalog::summarize(&input["texture"]);
        }
        inputs.insert(key.into(), entry);
    }
    let out = json!({
        "index": index,
        "name": material["name"],
        "model": models::read(material).map(|m| m.name),
        "light": material["beaverAnalyticLight"] == true,
        "lightGroup": crate::pathtrace::light_group(material),
        "lightMask": crate::pathtrace::light_mask(material),
        "inputs": inputs,
        "painter": {
            "source": material["beaverPainterSource"],
            "textureSet": material["beaverPainterTextureSet"],
            "context": material["beaverPainterContext"],
        },
    });
    Ok(tools::text(catalog::tidy(&out).to_string()))
}

fn image_options(args: &Value, progress_default: bool) -> Result<ImageOptions, String> {
    Ok(ImageOptions {
        max_edge: images::max_edge(&args["max_edge"]),
        format: images::Format::parse(&args["format"])?,
        progress_image: args["include_progress_image"]
            .as_bool()
            .unwrap_or(progress_default),
    })
}

fn deadline(value: &Value, default: f64) -> Instant {
    Instant::now() + Duration::from_secs_f64(number_or(value, default).clamp(0., MAX_WAIT))
}

fn absolute_path(value: &Value) -> Result<PathBuf, String> {
    let path = PathBuf::from(
        value
            .as_str()
            .filter(|p| !p.is_empty())
            .ok_or("Give a file path.")?,
    );
    if !path.is_absolute() {
        return Err(format!(
            "Use an absolute path; {} is relative.",
            path.display()
        ));
    }
    Ok(path)
}

impl McpServer {
    fn draw_panel(&mut self, ui: &mut egui::Ui, host: &mut Host<'_>) {
        match (&self.server, &self.error) {
            (Some(server), _) => {
                ui.label(
                    RichText::new(format!("• Listening on 127.0.0.1:{}", server.port))
                        .color(Color32::from_rgb(130, 190, 140)),
                );
            }
            (None, Some(error)) => {
                ui.label(RichText::new(error).color(Color32::from_rgb(220, 120, 110)));
                if controls::button(ui, "Retry").clicked() {
                    self.start(host.egui().clone());
                }
            }
            (None, None) => {
                ui.label(RichText::new("Starting…").weak());
            }
        }
        let last = match &self.last_call {
            Some((at, tool)) => format!("Last request: {tool}, {}", ago(*at)),
            None => "No requests yet.".into(),
        };
        ui.label(RichText::new(last).small().weak());
        ui.add_space(4.);
        ui.checkbox(&mut self.settings.allow_changes, "Allow changes")
            .on_hover_text("Let clients change settings, the camera and materials, load presets and save renders. Reading and rendering are always allowed.");

        let undo_label = match self.history.last() {
            Some(change) => format!("Undo: {}", change.label.replace('→', "->")),
            None => "Nothing to undo".into(),
        };
        if controls::action(
            ui,
            !self.history.is_empty(),
            controls::PLUGIN,
            egui::Button::new(undo_label),
        )
        .clicked()
            && let Err(error) = self.undo(&json!({"steps": 1}), host)
        {
            self.note(error, true);
        }

        ui.add_space(6.);
        section(ui, "REFERENCE IMAGE");
        match &self.settings.reference {
            Some(path) => {
                ui.label(
                    RichText::new(
                        path.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                    )
                    .small(),
                )
                .on_hover_text(path.display().to_string());
            }
            None => {
                ui.label(
                    RichText::new("None. Renders are compared with it when set.")
                        .small()
                        .weak(),
                );
            }
        }
        ui.columns(2, |columns| {
            if controls::button(&mut columns[0], "Choose…").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter(
                        "Image",
                        &["png", "jpg", "jpeg", "tif", "tiff", "exr", "hdr"],
                    )
                    .pick_file()
            {
                self.settings.reference = Some(path);
            }
            if columns[1]
                .add_enabled(
                    self.settings.reference.is_some(),
                    egui::Button::new("Clear"),
                )
                .clicked()
            {
                self.settings.reference = None;
            }
        });

        ui.add_space(6.);
        section(ui, "CONNECT A CLIENT");
        let exe = std::env::current_exe().ok();
        // A development build is reached through a stable copy of the bridge,
        // so a client holding it open never blocks the next Cargo build.
        let bridge = exe.as_deref().and_then(extension::development_bridge);
        ui.columns(2, |columns| {
            let desktop_hint = if bridge.is_some() {
                "Copy the command that sets up this development build in Claude Desktop"
            } else {
                "Install the Beaver3D extension in Claude Desktop"
            };
            if controls::button(&mut columns[0], "Claude Desktop")
                .on_hover_text(desktop_hint)
                .clicked()
            {
                let message = if bridge.is_some() {
                    columns[0].ctx().copy_text(extension::SETUP_SCRIPT.to_owned());
                    "Development build: command copied. Run it from the repository root, then again after each build to refresh the bridge.".to_owned()
                } else if let Some(exe) = &exe {
                    let path = crate::preferences::directory()
                        .unwrap_or_else(std::env::temp_dir)
                        .join("Beaver3D.mcpb");
                    match extension::write_and_open(&exe.display().to_string(), &path) {
                        Ok(true) => "Opened the Beaver3D extension. Approve the install in Claude Desktop.".to_owned(),
                        Ok(false) => format!("Saved {}. Open it with Claude Desktop to install.", path.display()),
                        Err(error) => format!("Could not write the extension: {error}"),
                    }
                } else {
                    "Could not find the Beaver3D executable.".to_owned()
                };
                self.copied = Some((Instant::now(), message));
            }
            if controls::button(&mut columns[1], "Claude Code")
                .on_hover_text("Copy the claude mcp add command")
                .clicked()
            {
                let command = bridge
                    .as_deref()
                    .or(exe.as_deref())
                    .map_or_else(|| "Beaver3D".into(), |path| path.display().to_string());
                let name = if bridge.is_some() {
                    "beaver3d-dev"
                } else {
                    "beaver3d"
                };
                columns[1].ctx().copy_text(format!(
                    "claude mcp add --scope user {name} -- \"{command}\" --mcp"
                ));
                let message = if bridge.is_some() {
                    "Command copied. Run it in a terminal, and run python rust/tools/setup_mcp_bridge.py after each build to refresh the bridge."
                } else {
                    "Command copied. Run it in a terminal."
                };
                self.copied = Some((Instant::now(), message.to_owned()));
            }
        });
        if controls::button(ui, "OpenAI Codex")
            .on_hover_text("Copy the codex mcp add command for the Codex app, CLI and IDE extension (PowerShell on Windows)")
            .clicked()
        {
            let message = match bridge.as_deref().or(exe.as_deref()) {
                Some(path) => {
                    ui.ctx().copy_text(extension::codex_command(
                        &path.display().to_string(),
                        bridge.is_some(),
                    ));
                    if bridge.is_some() {
                        "Command copied. Run python rust/tools/setup_mcp_bridge.py from the repository root first, then run the copied command in a terminal and restart Codex."
                    } else {
                        "Command copied. Run it in a terminal, then restart Codex."
                    }
                }
                None => "Could not find the Beaver3D executable.",
            };
            self.copied = Some((Instant::now(), message.to_owned()));
        }
        match &self.copied {
            Some((at, message)) if at.elapsed() < Duration::from_secs(20) => {
                ui.label(RichText::new(message.as_str()).small());
            }
            _ => {
                ui.label(
                    RichText::new(
                        "Sets up your MCP client. Keep Beaver3D open while the client works.",
                    )
                    .small()
                    .weak(),
                );
            }
        }

        ui.add_space(6.);
        section(ui, "ACTIVITY");
        if self.log.is_empty() {
            ui.label(
                RichText::new("Changes and renders appear here.")
                    .small()
                    .weak(),
            );
        }
        egui::ScrollArea::vertical()
            .id_salt("mcp-activity")
            .max_height(220.)
            .show(ui, |ui| {
                for entry in &self.log {
                    // The UI font has no arrow glyph.
                    let line = entry.text.replace('→', "->");
                    let text = RichText::new(format!("{line}  ·  {}", ago(entry.at))).small();
                    ui.label(if entry.error {
                        text.color(Color32::from_rgb(220, 120, 110))
                    } else {
                        text
                    });
                }
            });
    }
}

#[cfg(test)]
mod tests;
