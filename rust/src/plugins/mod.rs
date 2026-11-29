//! Plugin host.
//!
//! A plugin is a type implementing [`Plugin`], registered once in [`BUILTIN`].
//! Plugins are compiled into the application: Rust has no stable ABI for
//! loading arbitrary libraries, and an in-process registry keeps plugins on
//! the same release, sandbox and code-signing path as the app itself.
//!
//! The Plugins menu turns each plugin on or off; the choice and each plugin's
//! settings persist in preferences. While a plugin is on it gets:
//! - a dockable panel, placed and remembered like the built-in panels;
//! - [`Plugin::update`] every frame, for polling background work;
//! - [`Plugin::viewport_overlay`], for drawing over the 3D view.
//!
//! Plugins reach the scene only through [`Host`], which records what they
//! changed so the app can redraw, mark the project unsaved and keep its
//! import guards consistent. Through [`Studio`], the host also lends render
//! settings, the camera and the final render, and queues render requests.

mod app;
pub(crate) mod auto_uv;
pub(crate) mod mcp;
mod mesh_export;
pub(crate) mod retopology;
mod wireframe;

use crate::{
    document::*,
    models,
    panel_icons::Icon,
    rebuilt,
    render_controls::RenderOverride,
    viewport::{Camera, CameraBasis},
};
use eframe::egui;
use serde_json::{Map, Value, json};

/// Static description of a plugin, shown in the Plugins menu.
pub(crate) struct Manifest {
    /// Stable identifier, persisted in preferences and panel layouts. Never
    /// rename or reuse one.
    pub(crate) id: &'static str,
    pub(crate) name: &'static str,
    pub(crate) version: &'static str,
    pub(crate) description: &'static str,
    pub(crate) icon: Icon,
}

type Constructor = fn() -> Box<dyn Plugin>;

/// Every plugin the app ships, in menu order.
const BUILTIN: &[(&Manifest, Constructor)] = &[
    (&retopology::MANIFEST, retopology::create),
    (&auto_uv::MANIFEST, auto_uv::create),
    (&mcp::MANIFEST, mcp::create),
];

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct PluginId(&'static str);

impl PluginId {
    pub(crate) fn parse(id: &str) -> Option<Self> {
        BUILTIN
            .iter()
            .find(|(manifest, _)| manifest.id == id)
            .map(|(manifest, _)| Self(manifest.id))
    }

    pub(crate) fn as_str(self) -> &'static str {
        self.0
    }

    pub(crate) fn manifest(self) -> &'static Manifest {
        BUILTIN
            .iter()
            .find(|(manifest, _)| manifest.id == self.0)
            .map(|(manifest, _)| *manifest)
            .expect("plugin ids are only created from the registry")
    }
}

pub(crate) trait Plugin {
    fn application_result(&mut self, _tool: &str, _result: &Result<Value, String>) {}
    fn control(
        &mut self,
        _action: &str,
        _args: &Value,
        _host: &mut Host<'_>,
    ) -> Result<Value, String> {
        Err("This plugin does not provide that operation.".into())
    }

    fn state(&self) -> Value {
        self.settings()
    }
    /// Restore settings saved by [`Plugin::settings`]. Unknown or missing
    /// fields must fall back to defaults.
    fn load_settings(&mut self, _settings: &Value) {}

    /// Settings to persist in preferences; compared each frame, saved when changed.
    fn settings(&self) -> Value {
        Value::Null
    }

    /// Called when the plugin becomes active: when turned on, or on the
    /// first frame if it was left on in the previous session.
    fn on_enable(&mut self, _host: &mut Host<'_>) {}

    /// Stop background work; the plugin's panel and overlay disappear.
    fn on_disable(&mut self, _host: &mut Host<'_>) {}

    /// Called every frame while enabled, including when the panel is collapsed.
    fn update(&mut self, _host: &mut Host<'_>) {}

    fn panel(&mut self, ui: &mut egui::Ui, host: &mut Host<'_>);

    /// Draw over the 3D view. Painting is clipped to the view rectangle.
    fn viewport_overlay(&mut self, _painter: &egui::Painter, _view: &ViewportView<'_>) {}
}

/// The scene access a plugin gets for one call.
pub(crate) struct Host<'a> {
    doc: &'a mut Document,
    selected_model: Option<u64>,
    busy: bool,
    ctx: &'a egui::Context,
    studio: Option<Studio<'a>>,
    status: Option<String>,
    scene_changed: bool,
    view_changed: bool,
    render: Option<RenderCommand>,
    application_calls: Vec<mcp::server::Call>,
}

/// Render settings, camera and final render of the app, lent for one call.
pub(crate) struct Studio<'a> {
    pub(crate) settings: &'a mut Value,
    pub(crate) camera: &'a mut Camera,
    /// Studio key light direction around the subject, in radians.
    pub(crate) light_angle: &'a mut f32,
    pub(crate) render: RenderView<'a>,
}

/// The final render as the Render pane shows it.
pub(crate) struct RenderView<'a> {
    /// Samples finished so far and the backend, while a render runs.
    pub(crate) running: Option<(u32, String)>,
    pub(crate) paused: bool,
    pub(crate) target_samples: u32,
    /// The last completed render, display-referred.
    pub(crate) image: Option<&'a egui::ColorImage>,
    /// Its coverage, when the background was transparent.
    pub(crate) alpha: Option<&'a [u8]>,
    /// Its linear radiance, when the renderer produced it.
    pub(crate) linear: Option<&'a crate::render_job::LinearImage>,
    /// The running render's latest progressive preview.
    pub(crate) progress: Option<&'a egui::ColorImage>,
    /// The app's status line, which reports render completion and failures.
    pub(crate) status: &'a str,
    /// The outcome of the last [`RenderRequest`], by id.
    pub(crate) request: Option<&'a (u64, Result<(), String>)>,
    /// Final-render size from the Output settings.
    pub(crate) output_size: [usize; 2],
}

/// A final render a plugin asks for; the app starts it after the call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RenderRequest {
    pub(crate) id: u64,
    pub(crate) overrides: RenderOverride,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum RenderCommand {
    Start(RenderRequest),
    Pause(bool),
    Cancel,
}

/// What a plugin call changed, applied by the app afterwards.
pub(crate) struct HostChanges {
    pub(crate) application_calls: Vec<mcp::server::Call>,
    pub(crate) status: Option<String>,
    pub(crate) scene_changed: bool,
    /// Settings, camera or material values changed: redraw and mark unsaved.
    pub(crate) view_changed: bool,
    pub(crate) render: Option<RenderCommand>,
}

/// Settings the app derives or stores as baked data. They change through
/// their own controls, or (the camera and key direction) dedicated calls.
pub(crate) const MANAGED_SETTINGS: [&str; 10] = [
    "rustCamera",
    "lighting",
    "rustAcesDisplay",
    "rustOcioDisplay",
    "rustDisplayLut",
    "rustAoTexture",
    "rustShutterStartCamera",
    "sceneEnvironmentTransform",
    "sceneCameras",
    "beaverPreset",
];

/// The pseudo-setting that carries the studio key light direction.
pub(crate) const LIGHT_ANGLE: &str = "rustLightAngle";
const DEFAULT_LIGHT_ANGLE: f32 = 0.8;

impl<'a> Host<'a> {
    pub(crate) fn new(
        doc: &'a mut Document,
        selected_model: Option<u64>,
        busy: bool,
        ctx: &'a egui::Context,
    ) -> Self {
        Self {
            doc,
            selected_model,
            busy,
            ctx,
            studio: None,
            status: None,
            scene_changed: false,
            view_changed: false,
            render: None,
            application_calls: Vec::new(),
        }
    }

    /// Lend the app's render settings, camera and output for this call.
    pub(crate) fn with_studio(mut self, studio: Studio<'a>) -> Self {
        self.studio = Some(studio);
        self
    }

    pub(crate) fn finish(self) -> HostChanges {
        HostChanges {
            application_calls: self.application_calls,
            status: self.status,
            scene_changed: self.scene_changed,
            view_changed: self.view_changed,
            render: self.render,
        }
    }

    fn studio_mut(&mut self) -> Result<&mut Studio<'a>, String> {
        if self.busy {
            return Err("Wait for the scene import to finish.".into());
        }
        self.studio
            .as_mut()
            .ok_or_else(|| "Render settings are not available here.".into())
    }

    /// The scene's render settings.
    pub(crate) fn settings(&self) -> Option<&Value> {
        self.studio.as_ref().map(|studio| &*studio.settings)
    }

    pub(crate) fn request_application(&mut self, call: mcp::server::Call) {
        self.application_calls.push(call);
    }

    pub(crate) fn camera(&self) -> Option<&Camera> {
        self.studio.as_ref().map(|studio| &*studio.camera)
    }

    pub(crate) fn light_angle(&self) -> Option<f32> {
        self.studio.as_ref().map(|studio| *studio.light_angle)
    }

    pub(crate) fn render_view(&self) -> Option<&RenderView<'a>> {
        self.studio.as_ref().map(|studio| &studio.render)
    }

    /// Change render settings; `null` restores a default. [`LIGHT_ANGLE`]
    /// sets the key light direction. Returns each key's previous value, for
    /// undo. Nothing changes if any key is managed by the app.
    pub(crate) fn update_settings(
        &mut self,
        values: &Map<String, Value>,
    ) -> Result<Vec<(String, Value)>, String> {
        if values.contains_key(crate::preferences::IDLE_REFINEMENT) {
            return Err("Idle viewport refinement is a user-only preference. Change the Refine viewport while idle checkbox in Beaver3D.".into());
        }
        if let Some(key) = values
            .keys()
            .find(|key| MANAGED_SETTINGS.contains(&key.as_str()))
        {
            return Err(format!(
                "{key} is managed by Beaver3D and cannot be set directly."
            ));
        }
        self.write_settings(values)
    }

    /// Merge a render-settings preset, as Presets → Load studio preset does
    /// for `beaverPreset.scope = "render-settings"`. Presets may carry baked
    /// display tables. Returns each key's previous value.
    pub(crate) fn apply_settings_preset(
        &mut self,
        values: &Map<String, Value>,
    ) -> Result<Vec<(String, Value)>, String> {
        self.write_settings(values)
    }

    fn write_settings(
        &mut self,
        values: &Map<String, Value>,
    ) -> Result<Vec<(String, Value)>, String> {
        let angle = match values.get(LIGHT_ANGLE) {
            None => None,
            Some(Value::Null) => Some(DEFAULT_LIGHT_ANGLE),
            Some(value) => Some(
                value
                    .as_f64()
                    .filter(|angle| angle.is_finite())
                    .ok_or(format!("{LIGHT_ANGLE} must be a number of radians."))?
                    as f32,
            ),
        };
        let studio = self.studio_mut()?;
        let mut previous = Vec::with_capacity(values.len());
        for (key, value) in values {
            if key == crate::preferences::IDLE_REFINEMENT {
                continue;
            }
            if key == LIGHT_ANGLE {
                previous.push((key.clone(), json!(*studio.light_angle)));
                let pi = std::f32::consts::PI;
                *studio.light_angle = angle.unwrap_or(DEFAULT_LIGHT_ANGLE).clamp(-pi, pi);
                continue;
            }
            previous.push((
                key.clone(),
                crate::setting_value(studio.settings, key).clone(),
            ));
            crate::apply_setting(studio.settings, key, value.clone());
        }
        self.view_changed = true;
        Ok(previous)
    }

    /// Move the view camera. Returns the previous camera.
    pub(crate) fn set_camera(&mut self, mut camera: Camera) -> Result<Camera, String> {
        if [camera.yaw, camera.pitch, camera.roll, camera.distance]
            .iter()
            .chain(&camera.pan)
            .chain(&camera.target)
            .any(|v| !v.is_finite())
        {
            return Err("Camera values must be finite numbers.".into());
        }
        camera.pitch = camera.pitch.clamp(-1.56, 1.56);
        camera.distance = camera.distance.clamp(0.02, 200.);
        let studio = self.studio_mut()?;
        let previous = std::mem::replace(studio.camera, camera);
        self.view_changed = true;
        Ok(previous)
    }

    /// The JSON of a material input (`{"value": [r, g, b], ...}`), or null.
    pub(crate) fn material_input(&self, material: usize, key: &str) -> Value {
        self.doc
            .materials
            .get(material)
            .map_or(Value::Null, |m| m["inputs"][key].clone())
    }

    /// Replace one OpenPBR input of a material; null removes it so the
    /// default applies. Lights are edited through their own controls.
    /// Returns the previous input.
    pub(crate) fn set_material_input(
        &mut self,
        material: usize,
        key: &str,
        input: Value,
    ) -> Result<Value, String> {
        if self.busy {
            return Err("Wait for the scene import to finish.".into());
        }
        let Some(current) = self.doc.materials.get(material) else {
            return Err(format!("There is no material {material}."));
        };
        if current["beaverEditorLight"].is_object() || current["beaverAnalyticLight"] == true {
            return Err("Use the edit_light MCP tool to change lights.".into());
        }
        let constant = crate::assets::CONSTANT_INPUTS
            .iter()
            .any(|(name, _, _)| *name == key);
        if !constant
            && !crate::assets::SURFACE_MAPS
                .iter()
                .any(|(name, _, _)| *name == key)
        {
            return Err(format!("{key} is not an OpenPBR input Beaver3D renders."));
        }
        if constant && input.get("texture").is_some() {
            return Err(format!("{key} takes no texture."));
        }
        let valid = match &input {
            Value::Null => true,
            Value::Object(fields) => fields.get("value").is_none_or(|value| {
                value.as_array().is_some_and(|v| {
                    v.len() == 3 && v.iter().all(|c| c.as_f64().is_some_and(f64::is_finite))
                })
            }),
            _ => false,
        };
        if !valid {
            return Err("An input value must be three finite numbers.".into());
        }
        let inputs = &mut self.doc.materials[material]["inputs"];
        let previous = inputs[key].clone();
        if input.is_null() {
            if let Some(inputs) = inputs.as_object_mut() {
                inputs.remove(key);
            }
        } else {
            inputs[key] = input;
        }
        self.view_changed = true;
        Ok(previous)
    }

    /// Ask the app to start a final render after this call. The outcome is
    /// reported in [`RenderView::request`] from the next call on.
    pub(crate) fn request_render(&mut self, request: RenderRequest) -> Result<(), String> {
        let studio = self.studio_mut()?;
        if studio.render.running.is_some() {
            return Err("A render is already running.".into());
        }
        self.render = Some(RenderCommand::Start(request));
        Ok(())
    }

    pub(crate) fn pause_render(&mut self, paused: bool) {
        self.render = Some(RenderCommand::Pause(paused));
    }

    /// Ask the app to cancel the running final render.
    pub(crate) fn cancel_render(&mut self) {
        self.render = Some(RenderCommand::Cancel);
    }

    pub(crate) fn document(&self) -> &Document {
        self.doc
    }

    /// The model selected in the Scene panel.
    pub(crate) fn selected_model(&self) -> Option<u64> {
        self.selected_model
    }

    /// True while a scene import or append is running; plugins must not edit
    /// the scene then, because the import will replace it.
    pub(crate) fn busy(&self) -> bool {
        self.busy
    }

    pub(crate) fn egui(&self) -> &egui::Context {
        self.ctx
    }

    pub(crate) fn set_status(&mut self, status: impl Into<String>) {
        self.status = Some(status.into());
    }

    /// Material slots that belong to model `id`.
    pub(crate) fn model_slots(&self, id: u64) -> Vec<bool> {
        self.doc
            .materials
            .iter()
            .map(|m| models::read(m).is_some_and(|model| model.id == id))
            .collect()
    }

    /// Replace every triangle of model `id`. New triangles must use the
    /// model's existing material slots. Order of other geometry is preserved.
    /// An animated model's next pose lays its own triangles down again unless
    /// the new ones were installed with [`Host::install_rebuilt`].
    pub(crate) fn replace_model_triangles(
        &mut self,
        id: u64,
        triangles: Vec<Triangle>,
    ) -> Result<(), String> {
        if self.busy {
            return Err("Wait for the import to finish before changing the scene.".into());
        }
        let slots = self.model_slots(id);
        if !slots.contains(&true) {
            return Err("The model no longer exists.".into());
        }
        if triangles.iter().any(|t| {
            !slots.get(t.material).copied().unwrap_or(false)
                || t.positions
                    .iter()
                    .chain(&t.normals)
                    .flatten()
                    .any(|v| !v.is_finite())
        }) {
            return Err("New geometry uses materials outside the model or invalid values.".into());
        }
        let first = self
            .doc
            .triangles
            .iter()
            .position(|t| slots[t.material])
            .unwrap_or(self.doc.triangles.len());
        let mut kept = Vec::with_capacity(self.doc.triangles.len() + triangles.len());
        let mut inserted = false;
        let mut pending = Some(triangles);
        for (index, triangle) in std::mem::take(&mut self.doc.triangles)
            .into_iter()
            .enumerate()
        {
            if index == first
                && let Some(new) = pending.take()
            {
                kept.extend(new);
                inserted = true;
            }
            if !slots[triangle.material] {
                kept.push(triangle);
            }
        }
        if !inserted && let Some(new) = pending.take() {
            kept.extend(new);
        }
        self.doc.triangles = kept;
        self.scene_changed = true;
        Ok(())
    }

    /// The model's original triangles in its current placement and pose, and
    /// which of them its animation drives. For a rebuilt model these come from
    /// its record rather than the rebuilt geometry in the scene.
    pub(crate) fn original_triangles(&self, id: u64) -> Result<(Vec<Triangle>, Vec<bool>), String> {
        let slots = rebuilt::model_slots(self.doc, id);
        if slots.is_empty() {
            return Err("The model no longer exists.".into());
        }
        let clips = rebuilt::animations_of(self.doc, &slots);
        if clips.len() > 1 {
            return Err("Models driven by more than one animation cannot be rebuilt.".into());
        }
        let moving: Vec<usize> = clips
            .first()
            .map(|&c| {
                self.doc.animations[c]
                    .slots
                    .iter()
                    .map(|(_, s)| *s)
                    .collect()
            })
            .unwrap_or_default();
        let Some(record) = rebuilt::find(self.doc, id) else {
            let triangles: Vec<Triangle> = self
                .doc
                .triangles
                .iter()
                .filter(|t| slots.contains(&t.material))
                .cloned()
                .collect();
            let animated = triangles
                .iter()
                .map(|t| moving.contains(&t.material))
                .collect();
            return Ok((triangles, animated));
        };
        let now = models::all(self.doc)
            .into_iter()
            .find(|m| m.id == id)
            .ok_or("The model no longer exists.")?;
        let mut original = record
            .original_triangles(&slots)
            .ok_or("The saved original of this model is damaged.")?;
        rebuilt::retarget(&mut original, &record.placement, &now);
        let animated = record.animated_flags();
        if let Some(&clip) = clips.first()
            && animated.iter().any(|&a| a)
        {
            let animation = &self.doc.animations[clip];
            let mut pose = animation.evaluate(animation.take, animation.frame)?;
            pose.retain(|t| slots.contains(&t.material));
            self.doc.pose_to_world(&mut pose);
            if pose.len() != animated.iter().filter(|&&a| a).count() {
                return Err("The animation no longer matches the rebuilt model.".into());
            }
            let mut pose = pose.into_iter();
            for (t, &moves) in original.iter_mut().zip(&animated) {
                if moves && let Some(posed) = pose.next() {
                    *t = posed;
                }
            }
        }
        Ok((original, animated))
    }

    /// Replace a model's triangles with rebuilt geometry and keep `record`
    /// (with what it replaced) in the document, replacing any earlier one.
    /// Animated models are allowed: the record's binding carries each pose.
    pub(crate) fn install_rebuilt(
        &mut self,
        mut record: rebuilt::Rebuilt,
        triangles: Vec<Triangle>,
    ) -> Result<(), String> {
        let id = record.model;
        let slots = rebuilt::model_slots(self.doc, id);
        if slots.len() != record.slots {
            return Err("The model's materials changed while it was rebuilt.".into());
        }
        if rebuilt::animations_of(self.doc, &slots).len() > 1 {
            return Err("Models driven by more than one animation cannot be rebuilt.".into());
        }
        self.replace_model_triangles(id, triangles)?;
        record.signature = rebuilt::model_signature(self.doc, id);
        if record.is_animated()
            && let Some(now) = models::all(self.doc).into_iter().find(|m| m.id == id)
        {
            record.posed = Some(std::sync::Arc::new(record.positions(&now)));
        }
        self.doc.rebuilt.retain(|r| r.model != id);
        self.doc.rebuilt.push(record);
        Ok(())
    }

    /// Give model `id`'s rebuilt mesh new corner UVs (four per polygon) and
    /// record how they were made, keeping everything else. The model's
    /// triangles in the scene take the same UVs where they are now, so this
    /// also works mid-animation.
    pub(crate) fn relayout_rebuilt(
        &mut self,
        id: u64,
        uvs: &[[[f32; 2]; 4]],
        unwrap: Option<rebuilt::Unwrap>,
    ) -> Result<(), String> {
        if self.busy {
            return Err("Wait for the import to finish before changing the scene.".into());
        }
        if rebuilt::find(self.doc, id).is_none() {
            return Err("The model changed; it no longer matches its rebuilt mesh.".into());
        }
        let index = self
            .doc
            .rebuilt
            .iter()
            .position(|r| r.model == id)
            .ok_or("The model no longer exists.")?;
        let mut mesh = self.doc.rebuilt[index].mesh.as_ref().clone();
        if uvs.len() != mesh.polygons.len()
            || uvs.iter().flatten().flatten().any(|v| !v.is_finite())
        {
            return Err("The UVs do not match the rebuilt mesh.".into());
        }
        for (polygon, uv) in mesh.polygons.iter_mut().zip(uvs) {
            for (corner, &uv) in polygon.corners.iter_mut().zip(uv) {
                corner.uv = uv;
            }
        }
        // The scene holds the mesh's render triangles in polygon order.
        let mut member = vec![false; self.doc.materials.len()];
        for slot in rebuilt::model_slots(self.doc, id) {
            member[slot] = true;
        }
        let placed: Vec<usize> = (0..self.doc.triangles.len())
            .filter(|&i| member[self.doc.triangles[i].material])
            .collect();
        let expected: usize = mesh.polygons.iter().map(|p| p.sides as usize - 2).sum();
        if placed.len() != expected {
            return Err("The model's triangles no longer match its rebuilt mesh.".into());
        }
        let mut placed = placed.into_iter();
        for polygon in &mesh.polygons {
            for tri in mesh.split(polygon).chunks(3) {
                let triangle = &mut self.doc.triangles[placed.next().unwrap_or_default()];
                triangle.uv = [tri[0], tri[1], tri[2]].map(|c| polygon.corners[c].uv);
            }
        }
        let signature = rebuilt::model_signature(self.doc, id);
        let record = &mut self.doc.rebuilt[index];
        record.mesh = std::sync::Arc::new(mesh);
        record.unwrap = unwrap;
        record.signature = signature;
        self.scene_changed = true;
        Ok(())
    }

    /// Put model `id`'s original geometry back and forget its record.
    pub(crate) fn revert_rebuilt(&mut self, id: u64) -> Result<(), String> {
        let (original, animated) = self.original_triangles(id)?;
        if rebuilt::find(self.doc, id).is_none() {
            return Err("The model changed after it was rebuilt; nothing to revert.".into());
        }
        self.doc.rebuilt.retain(|r| r.model != id);
        let kept: Vec<Triangle> = original
            .into_iter()
            .zip(&animated)
            .filter(|(_, a)| !**a)
            .map(|(t, _)| t)
            .collect();
        self.replace_model_triangles(id, kept)?;
        // The animation lays its own triangles back down at its current pose.
        let slots = rebuilt::model_slots(self.doc, id);
        for clip in rebuilt::animations_of(self.doc, &slots) {
            let (take, frame) = (
                self.doc.animations[clip].take,
                self.doc.animations[clip].frame,
            );
            self.doc.evaluate_fbx_frame(clip, take, frame)?;
        }
        Ok(())
    }

    /// Forget records whose model was removed, re-imported or edited.
    pub(crate) fn prune_rebuilt(&mut self) {
        if self.busy || self.doc.rebuilt.is_empty() {
            return;
        }
        let before = self.doc.rebuilt.len();
        let keep: Vec<bool> = self
            .doc
            .rebuilt
            .iter()
            .map(|r| rebuilt::find(self.doc, r.model).is_some())
            .collect();
        let mut keep = keep.into_iter();
        self.doc.rebuilt.retain(|_| keep.next().unwrap_or(false));
        if self.doc.rebuilt.len() != before {
            self.scene_changed = true;
        }
    }
}

/// The 3D view's camera, for projecting overlay geometry.
pub(crate) struct ViewportView<'a> {
    pub(crate) rect: egui::Rect,
    pub(crate) doc: &'a Document,
    camera: &'a Camera,
    projection: Projection,
}

/// The 3D view's projection on its own, without the scene, so overlay work
/// can use it on another thread.
pub(crate) struct Projection {
    basis: CameraBasis,
    pan: [f32; 2],
    distance: f32,
    center: V3,
    scale: f32,
    ortho: bool,
    focal: f32,
    rect: egui::Rect,
}

impl Projection {
    fn new(rect: egui::Rect, doc: &Document, camera: &Camera, ortho: bool, focal: f32) -> Self {
        let (center, extent) = doc.bounds();
        Self {
            basis: CameraBasis::new(camera),
            pan: camera.pan,
            distance: camera.distance,
            center: add(center, mul(camera.target, extent * 0.5)),
            scale: 2. / extent,
            ortho,
            focal,
            rect,
        }
    }

    /// View space: x right, y up, z the distance in front of the eye.
    pub(crate) fn view_point(&self, world: V3) -> V3 {
        let v = self.basis.rotate(mul(sub(world, self.center), self.scale));
        [v[0] + self.pan[0], v[1] + self.pan[1], self.distance - v[2]]
    }

    /// Screen position of a view-space point, or `None` behind the near plane.
    pub(crate) fn screen(&self, view: V3) -> Option<egui::Pos2> {
        if view[2] < 0.05 {
            return None;
        }
        let divisor = if self.ortho { self.distance } else { view[2] };
        let scale = self.rect.height() * (self.focal / 50.) * 1.5 / divisor;
        Some(self.rect.center() + egui::vec2(view[0] * scale, -view[1] * scale))
    }
}

impl<'a> ViewportView<'a> {
    pub(crate) fn new(
        rect: egui::Rect,
        doc: &'a Document,
        camera: &'a Camera,
        ortho: bool,
        focal: f32,
    ) -> Self {
        Self {
            rect,
            doc,
            camera,
            projection: Projection::new(rect, doc, camera, ortho, focal),
        }
    }

    /// This view's projection, which does not borrow the scene. Its
    /// `view_point` and `screen` map world positions into the view.
    pub(crate) fn projection(&self) -> Projection {
        Projection::new(
            self.rect,
            self.doc,
            self.camera,
            self.projection.ortho,
            self.projection.focal,
        )
    }

    pub(crate) fn camera(&self) -> &Camera {
        self.camera
    }

    pub(crate) fn orthographic(&self) -> bool {
        self.projection.ortho
    }

    pub(crate) fn focal(&self) -> f32 {
        self.projection.focal
    }
}

struct Entry {
    id: PluginId,
    plugin: Box<dyn Plugin>,
    enabled: bool,
    /// `on_enable` has run since the plugin was last turned on.
    active: bool,
    saved: Value,
}

pub(crate) struct Plugins {
    entries: Vec<Entry>,
    dirty: bool,
}

impl Plugins {
    pub(crate) fn mcp_state(&self) -> Value {
        json!(self.entries.iter().map(|e|json!({"id":e.id.as_str(),"name":e.id.manifest().name,"enabled":e.enabled,"settings":e.plugin.settings(),"state":e.plugin.state()})).collect::<Vec<_>>())
    }
    /// Instantiate every built-in plugin and apply stored state:
    /// `{"enabled": [ids], "settings": {id: value}}`.
    pub(crate) fn load(stored: Option<&Value>) -> Self {
        let enabled: Vec<&str> = stored
            .and_then(|v| v["enabled"].as_array())
            .map(|ids| ids.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let entries = BUILTIN
            .iter()
            .map(|(manifest, create)| {
                let mut plugin = create();
                if let Some(settings) = stored.map(|v| &v["settings"][manifest.id])
                    && !settings.is_null()
                {
                    plugin.load_settings(settings);
                }
                Entry {
                    id: PluginId(manifest.id),
                    saved: plugin.settings(),
                    plugin,
                    enabled: enabled.contains(&manifest.id),
                    active: false,
                }
            })
            .collect();
        Self {
            entries,
            dirty: false,
        }
    }

    pub(crate) fn ids(&self) -> impl Iterator<Item = PluginId> + '_ {
        self.entries.iter().map(|entry| entry.id)
    }

    pub(crate) fn is_enabled(&self, id: PluginId) -> bool {
        self.entries.iter().any(|e| e.id == id && e.enabled)
    }

    pub(crate) fn any_enabled(&self) -> bool {
        self.entries.iter().any(|e| e.enabled)
    }

    /// Returns true when the state changed.
    pub(crate) fn set_enabled(&mut self, id: PluginId, enabled: bool, host: &mut Host<'_>) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            return false;
        };
        if entry.enabled == enabled {
            return false;
        }
        entry.enabled = enabled;
        entry.active = enabled;
        if enabled {
            entry.plugin.on_enable(host);
        } else {
            entry.plugin.on_disable(host);
        }
        self.dirty = true;
        true
    }

    pub(crate) fn update(&mut self, host: &mut Host<'_>) {
        for entry in self.entries.iter_mut().filter(|e| e.enabled) {
            if !std::mem::replace(&mut entry.active, true) {
                entry.plugin.on_enable(host);
            }
            entry.plugin.update(host);
        }
    }

    pub(crate) fn panel(&mut self, id: PluginId, ui: &mut egui::Ui, host: &mut Host<'_>) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id && e.enabled) {
            entry.plugin.panel(ui, host);
        }
    }

    pub(crate) fn draw_overlays(&mut self, painter: &egui::Painter, view: &ViewportView<'_>) {
        for entry in self.entries.iter_mut().filter(|e| e.enabled) {
            entry.plugin.viewport_overlay(painter, view);
        }
    }

    /// Persisted state when something changed since the last call.
    pub(crate) fn take_changes(&mut self) -> Option<Value> {
        for entry in &mut self.entries {
            let settings = entry.plugin.settings();
            if settings != entry.saved {
                entry.saved = settings;
                self.dirty = true;
            }
        }
        if !std::mem::take(&mut self.dirty) {
            return None;
        }
        let settings: Map<String, Value> = self
            .entries
            .iter()
            .filter(|e| !e.saved.is_null())
            .map(|e| (e.id.as_str().to_owned(), e.saved.clone()))
            .collect();
        Some(json!({
            "enabled": self.entries.iter().filter(|e| e.enabled).map(|e| e.id.as_str()).collect::<Vec<_>>(),
            "settings": settings,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_ids_are_unique_and_round_trip() {
        let mut ids: Vec<&str> = BUILTIN.iter().map(|(m, _)| m.id).collect();
        for (manifest, create) in BUILTIN {
            let id = PluginId::parse(manifest.id).unwrap();
            assert_eq!(id.as_str(), manifest.id);
            assert_eq!(id.manifest().name, manifest.name);
            assert!(!manifest.id.contains(':'));
            drop(create());
        }
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), BUILTIN.len());
        assert_eq!(PluginId::parse("no_such_plugin"), None);
    }

    #[test]
    fn enabled_state_and_settings_persist() {
        let ctx = egui::Context::default();
        let mut doc = Document::sphere();
        let mut plugins = Plugins::load(None);
        let id = PluginId::parse(retopology::MANIFEST.id).unwrap();
        assert!(!plugins.is_enabled(id));
        assert_eq!(plugins.take_changes(), None);
        let mut host = Host::new(&mut doc, None, false, &ctx);
        assert!(plugins.set_enabled(id, true, &mut host));
        assert!(!plugins.set_enabled(id, true, &mut host));
        let stored = plugins.take_changes().unwrap();
        assert_eq!(stored["enabled"], json!([retopology::MANIFEST.id]));
        assert_eq!(plugins.take_changes(), None);
        let reloaded = Plugins::load(Some(&stored));
        assert!(reloaded.is_enabled(id));
        let ignored = Plugins::load(Some(&json!({"enabled": ["missing"], "settings": 3})));
        assert!(!ignored.any_enabled());
    }

    #[test]
    fn replacing_model_geometry_keeps_other_models_in_place() {
        let ctx = egui::Context::default();
        let mut doc = Document::sphere();
        models::ensure(&mut doc);
        let incoming = Document::obj("v 2 0 0\nv 3 0 0\nv 2 1 0\nf 1 2 3", "Piece".into()).unwrap();
        doc.append_model(incoming).unwrap();
        let ids: Vec<u64> = models::all(&doc).iter().map(|m| m.id).collect();
        let appended = doc.triangles.last().unwrap().clone();
        let sphere_slot = doc.triangles[0].material;
        let mut replacement = doc.triangles[0].clone();
        replacement.positions[0][0] += 0.5;
        let mut host = Host::new(&mut doc, Some(ids[0]), false, &ctx);
        host.replace_model_triangles(ids[0], vec![replacement.clone(); 3])
            .unwrap();
        let wrong = Triangle {
            material: appended.material,
            ..replacement.clone()
        };
        assert!(host.replace_model_triangles(ids[0], vec![wrong]).is_err());
        let changes = host.finish();
        assert!(changes.scene_changed);
        assert_eq!(doc.triangles.len(), 4);
        assert!(doc.triangles[..3].iter().all(|t| t.material == sphere_slot));
        assert_eq!(doc.triangles[3].positions, appended.positions);
        let mut busy = Host::new(&mut doc, None, true, &ctx);
        assert!(busy.replace_model_triangles(ids[1], vec![]).is_err());
    }

    #[test]
    fn view_projection_matches_light_editor_projection() {
        let doc = Document::sphere();
        let camera = Camera {
            pan: [0.1, -0.2],
            target: [0.4, -0.5, 0.7],
            ..Camera::default()
        };
        let rect = egui::Rect::from_min_size(egui::pos2(10., 20.), egui::vec2(640., 360.));
        let (center, extent) = doc.bounds();
        for ortho in [false, true] {
            let view = ViewportView::new(rect, &doc, &camera, ortho, 50.).projection();
            for p in [[0.3, 0.2, -0.4], [0., 0., 0.], [-0.6, 0.5, 0.1]] {
                let expected = crate::light_editor::project(
                    &camera,
                    mul(sub(p, center), 2. / extent),
                    rect,
                    ortho,
                    50.,
                )
                .unwrap();
                let actual = view.screen(view.view_point(p)).unwrap();
                assert!(actual.distance(expected) < 1e-3);
            }
            // Depth grows away from the camera.
            let toward = unit(CameraBasis::new(&camera).unrotate([0., 0., 1.]));
            assert!(view.view_point(toward)[2] < view.view_point(mul(toward, -1.))[2]);
        }
    }
}
