//! Dialog-free application operations. Executed after releasing the plugin host
//! borrow so they use the same application lifecycle as the panels.
use crate::{
    BeaverApp, assets, document::*, editor_lights, imager, models, plates, preferences::RecentKind,
    viewport::Camera,
};
use eframe::egui;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) fn is_tool(name: &str) -> bool {
    matches!(
        name,
        "get_application_state"
            | "project"
            | "scene_camera"
            | "environment"
            | "edit_light"
            | "edit_model"
            | "material_texture"
            | "material_properties"
            | "display_transform"
            | "animation"
            | "export_sequence"
            | "render_export"
            | "plugin"
            | "studio_preset"
            | "send_to_app"
    )
}

pub(crate) fn string<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{key} must be a nonempty string."))
}

pub(crate) fn path(args: &Value, key: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(string(args, key)?);
    if !path.is_absolute() {
        return Err(format!("{key} must be an absolute path."));
    }
    Ok(path)
}

pub(crate) fn vector<const N: usize>(value: &Value, key: &str) -> Result<[f32; N], String> {
    let array = value
        .as_array()
        .filter(|a| a.len() == N)
        .ok_or_else(|| format!("{key} must contain {N} finite numbers."))?;
    let mut result = [0.; N];
    for (slot, v) in result.iter_mut().zip(array) {
        *slot = v
            .as_f64()
            .filter(|v| v.is_finite() && v.abs() <= f32::MAX as f64)
            .ok_or_else(|| format!("{key} must contain finite numbers."))? as f32;
    }
    Ok(result)
}

pub(crate) fn fields(value: &Value, allowed: &[&str]) -> Result<(), String> {
    let fields = value
        .as_object()
        .ok_or("values/options must be an object.")?;
    if let Some(key) = fields.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!(
            "Unknown field {key}. Accepted fields: {}",
            allowed.join(", ")
        ));
    }
    Ok(())
}

pub(crate) fn number(
    args: &Value,
    key: &str,
    default: f64,
    min: f64,
    max: f64,
) -> Result<f64, String> {
    if args.get(key).is_none() {
        return Ok(default);
    }
    args[key]
        .as_f64()
        .filter(|v| v.is_finite() && (min..=max).contains(v))
        .ok_or_else(|| format!("{key} must be between {min} and {max}."))
}

pub(crate) fn boolean(args: &Value, key: &str, default: bool) -> Result<bool, String> {
    match args.get(key) {
        None => Ok(default),
        Some(v) => v.as_bool().ok_or_else(|| format!("{key} must be boolean.")),
    }
}

/// Create-new by default, including a final atomic no-clobber check.
pub(crate) fn write_file(path: &Path, bytes: &[u8], overwrite: bool) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or("Output must have a parent directory.")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    temp.write_all(bytes).map_err(|e| e.to_string())?;
    if overwrite {
        temp.persist(path)
    } else {
        temp.persist_noclobber(path)
    }
    .map_err(|e| e.to_string())?;
    Ok(())
}

impl BeaverApp {
    pub(crate) fn mcp_application_call(
        &mut self,
        tool: &str,
        args: &Value,
        ctx: &egui::Context,
    ) -> Result<Value, String> {
        if tool == "get_application_state" {
            return self.mcp_application_state(args);
        }
        let action = string(args, "action")?;
        // Imports replace mutable data. Cancellation and inspection remain usable.
        if self.import_in_progress() && !(tool == "project" && action == "cancel_import") {
            return Err("A scene import is running. Poll get_application_state or use project cancel_import.".into());
        }
        if self.output_job.is_some() && !matches!(tool, "export_sequence" | "send_to_app") {
            return Err(
                "A render is running. Wait for it or use cancel_render before editing the scene."
                    .into(),
            );
        }
        match tool {
            "project" => self.mcp_project(action, args),
            "scene_camera" => self.mcp_scene_camera(action, args),
            "environment" => self.mcp_environment(action, args),
            "edit_light" => self.mcp_light(action, args),
            "edit_model" => self.mcp_model(action, args),
            "material_texture" => self.mcp_texture(action, args),
            "material_properties" => self.mcp_material_properties(action, args),
            "display_transform" => self.mcp_display(action, args),
            "animation" => self.mcp_animation(action, args, ctx),
            "export_sequence" => self.mcp_sequence_export(action, args, ctx),
            "render_export" => self.mcp_render_export(action, args, ctx),
            "plugin" => self.mcp_plugin(action, args, ctx),
            "studio_preset" => self.mcp_studio_preset(action, args),
            "send_to_app" => self.mcp_send(action, args),
            _ => Err(format!("Unknown application tool {tool}.")),
        }
    }

    fn mcp_application_state(&mut self, args: &Value) -> Result<Value, String> {
        let section = args["section"].as_str().unwrap_or("all");
        if ![
            "all",
            "status",
            "cameras",
            "lights",
            "models",
            "display",
            "animation",
            "export",
            "plugins",
        ]
        .contains(&section)
        {
            return Err("Unknown state section.".into());
        }
        let mut out = json!({});
        let wants = |key| section == "all" || section == key;
        if wants("status") {
            let import_progress = self
                .usd_job
                .as_ref()
                .and_then(|j| j.progress.lock().ok().map(|s| s.clone()));
            let rendering = self.output_job.as_ref().map(|job| {
                let progress = job.progress();
                json!({
                    "samples": progress.samples,
                    "target": progress.target,
                    "targetSamples": progress.target,
                    "paused": job.is_paused(),
                    "progress": progress.fraction(),
                    "backend": job.backend(),
                    "elapsedSeconds": progress.elapsed.as_secs_f64(),
                    "estimatedTotalSeconds": progress.estimated_total.map(|t| t.as_secs_f64()),
                    "remainingSeconds": progress.remaining.map(|t| t.as_secs_f64()),
                })
            });
            out["status"] = json!({"message":self.status,"send":self.send.mcp_state(),"importing":self.import_in_progress(),"importProgress":import_progress,"rendering":rendering,"gpuShaders":crate::gpu::shader_status().map(|s| s.summary),"unsaved":self.unsaved,"projectPath":self.project_path,"warnings":self.assets.warnings,"deepAvailable":self.deep_render_available(),"layeredAvailable":self.layered_render_available()});
            out["devices"] = json!(
                self.render_devices
                    .iter()
                    .map(|d| json!({"id":d.id,"name":d.name}))
                    .collect::<Vec<_>>()
            );
            if let Some(usd) = &self.doc.usd {
                out["usd"] = json!({});
                for key in [
                    "fileName",
                    "version",
                    "upAxis",
                    "metersPerUnit",
                    "time",
                    "startTime",
                    "endTime",
                    "timeCodesPerSecond",
                    "variants",
                    "diagnostics",
                    "subdivisionLevels",
                    "requestedSubdivisionLevels",
                ] {
                    out["usd"][key] = usd[key].clone();
                }
                out["usd"]["primCount"] = json!(usd["prims"].as_array().map_or(0, Vec::len));
            }
        }
        if wants("cameras") {
            out["cameras"] = json!(self.mcp_cameras());
        }
        if wants("lights") {
            out["lights"] = json!(self.doc.materials.iter().enumerate().filter(|(_,m)| m["beaverAnalyticLight"] == true).map(|(index,m)| json!({"index":index,"name":m["name"],"editor":m["beaverEditorLight"],"inputs":m["inputs"],"lightGroup":crate::pathtrace::light_group(m),"imported":m["beaverEditorLight"].is_null()})).collect::<Vec<_>>());
        }
        if wants("models") {
            out["models"] = json!(models::all(&self.doc));
        }
        if wants("display") {
            for key in [
                "viewTransform",
                "rustAcesDisplay",
                "rustOcioDisplay",
                "rustDisplayLut",
            ] {
                let mut value = self.settings[key].clone();
                if let Some(fields) = value.as_object_mut() {
                    fields.remove("data");
                }
                out["display"][key] = value;
            }
        }
        if wants("animation") {
            out["animation"] = self.mcp_animation_state();
        }
        if wants("export") {
            out["export"] = self.mcp_sequence_export_state();
        }
        if wants("plugins") {
            out["plugins"] = self.plugins.mcp_state();
        }
        Ok(out)
    }

    fn mcp_send(&mut self, action: &str, args: &Value) -> Result<Value, String> {
        use crate::send::Target;
        let target = match action {
            "zbrush" => Target::ZBrush,
            "painter" => Target::Painter,
            "cancel" => {
                if !self.send.running() {
                    return Ok(json!({"message":"No send is running."}));
                }
                self.cancel_send();
                return Ok(json!({"message":self.status}));
            }
            _ => return Err("Unknown send_to_app action.".into()),
        };
        let models = match args.get("models") {
            None => None,
            Some(value) => Some(
                value
                    .as_array()
                    .ok_or("models must be an array of model ids.")?
                    .iter()
                    .map(|id| id.as_u64().ok_or("models must be an array of model ids."))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
        };
        if let Some(ids) = &models {
            let known = models::all(&self.doc);
            if let Some(id) = ids.iter().find(|id| !known.iter().any(|m| m.id == **id)) {
                return Err(format!(
                    "Model {id} not found; see get_application_state models."
                ));
            }
        }
        let plan = self.start_send(target, models, boolean(args, "new_project", false)?)?;
        Ok(json!({
            "state":"sending",
            "target":target.label(),
            "models":plan.ids,
            "summary":plan.summary,
            "message":self.status,
        }))
    }

    fn mcp_project(&mut self, action: &str, args: &Value) -> Result<Value, String> {
        match action {
            "open" | "append" => {
                let path = path(args, "path")?;
                if !path.exists() {
                    return Err("Scene/project path does not exist.".into());
                }
                if crate::append::SceneFormat::detect(&path).is_none() {
                    return Err("Unsupported scene/project format.".into());
                }
                if action == "open" && self.unsaved && !boolean(args, "discard_unsaved", false)? {
                    return Err(
                        "Save the current project first or set discard_unsaved=true.".into(),
                    );
                }
                self.open_scene(path, action == "append");
                Ok(json!({"state":"importing","message":self.status}))
            }
            "cancel_import" => {
                self.cancel_import();
                Ok(json!({"message":self.status}))
            }
            "reevaluate" => {
                let source = self
                    .doc
                    .usd_source
                    .clone()
                    .ok_or("The scene has no retained USD source.")?;
                if !self.doc.appended_models.is_empty()
                    || models::has_moves(&self.doc)
                    || !self.doc.animations.is_empty()
                {
                    return Err("Reevaluation is unavailable with appended/transformed models or timeline animation; reimport individual sources.".into());
                }
                if self.unsaved && !boolean(args, "discard_unsaved", false)? {
                    return Err(
                        "Save a checkpoint or set discard_unsaved=true before rebuilding from USD."
                            .into(),
                    );
                }
                let values = &args["values"];
                fields(values, &["time", "subdivisionLevels", "variants"])?;
                if values.get("time").is_some() {
                    number(values, "time", 0., -1e10, 1e10)?;
                }
                if let Some(v) = values.get("subdivisionLevels") {
                    if v.as_u64()
                        .is_none_or(|v| v > crate::usd::MAX_SUBDIVISION_LEVEL as u64)
                    {
                        return Err("Invalid subdivisionLevels.".into());
                    }
                }
                if let Some(variants) = values.get("variants") {
                    let variants = variants.as_array().ok_or("variants must be an array.")?;
                    for v in variants {
                        fields(v, &["prim", "set", "value"])?;
                        let prim = string(v, "prim")?;
                        let set = string(v, "set")?;
                        let value = string(v, "value")?;
                        if !self
                            .doc
                            .usd
                            .as_ref()
                            .and_then(|u| u["variants"].as_array())
                            .is_some_and(|options| {
                                options.iter().any(|o| {
                                    o["prim"] == prim
                                        && o["set"] == set
                                        && o["options"]
                                            .as_array()
                                            .is_some_and(|a| a.iter().any(|v| v == value))
                                })
                            })
                        {
                            return Err("Unknown USD variant selection; inspect get_application_state status.".into());
                        }
                    }
                }
                let mut request = self.usd_request.clone();
                for (k, v) in values.as_object().unwrap() {
                    request[k] = v.clone();
                }
                let options = crate::usd::import_options(
                    request.clone(),
                    self.max_subdivision_level(),
                    self.adaptive_lod_bias(),
                    self.udim_tile_size(),
                );
                self.usd_request = request;
                self.usd_job = Some(crate::usd::Job::reload(source, options));
                Ok(json!({"state":"importing"}))
            }
            "save" => {
                let path = path(args, "path")?;
                if path.extension().and_then(|s| s.to_str()) != Some("beaver") {
                    return Err("Project output must end in .beaver.".into());
                }
                let mut settings = self.settings.clone();
                settings["rustCamera"] = json!(self.camera);
                settings["rustLightAngle"] = json!(self.light_angle);
                if boolean(args, "overwrite", false)? {
                    self.doc.save_over(&path, &settings)?;
                } else {
                    self.doc.save(&path, &settings)?;
                }
                self.project_path = Some(path.clone());
                self.unsaved = false;
                self.record_recent(RecentKind::Project, &path);
                Ok(json!({"saved":path}))
            }
            "save_preset" => {
                let path = path(args, "path")?;
                let mut settings = self.settings.clone();
                for entry in super::catalog::ENTRIES {
                    let value = crate::setting_value(&self.settings, entry.key);
                    if !value.is_null() {
                        settings[entry.key] = value.clone();
                    }
                }
                for key in super::super::MANAGED_SETTINGS {
                    if !["rustAcesDisplay", "rustOcioDisplay", "rustDisplayLut"].contains(&key) {
                        settings.as_object_mut().unwrap().remove(key);
                    }
                }
                settings["beaverPreset"] = json!({"version":1,"scope":"render-settings"});
                write_file(
                    &path,
                    &serde_json::to_vec_pretty(&settings).map_err(|e| e.to_string())?,
                    boolean(args, "overwrite", false)?,
                )?;
                Ok(json!({"saved":path}))
            }
            "save_defaults" => {
                let mut values: serde_json::Map<String, Value> = super::catalog::ENTRIES
                    .iter()
                    .filter(|e| !super::super::MANAGED_SETTINGS.contains(&e.key))
                    .filter_map(|e| {
                        let value = crate::setting_value(&self.settings, e.key);
                        (!value.is_null()).then(|| (e.key.to_owned(), value.clone()))
                    })
                    .collect();
                for key in ["rustAcesDisplay", "rustOcioDisplay", "rustDisplayLut"] {
                    if !self.settings[key].is_null() {
                        values.insert(key.to_owned(), self.settings[key].clone());
                    }
                }
                self.preferences
                    .set_output_values(values)
                    .map_err(|e| e.to_string())?;
                Ok(json!({"savedDefaults":true}))
            }
            _ => Err("Unknown project action.".into()),
        }
    }

    fn mcp_cameras(&self) -> Vec<Value> {
        let mut cameras = Vec::new();
        for source in [
            self.doc.usd.as_ref().and_then(|v| v["cameras"].as_array()),
            self.settings["sceneCameras"].as_array(),
        ]
        .into_iter()
        .flatten()
        {
            for camera in source {
                if !cameras.iter().any(|v: &Value| {
                    v == camera || (camera["path"].is_string() && v["path"] == camera["path"])
                }) {
                    cameras.push(camera.clone());
                }
            }
        }
        cameras
    }

    fn mcp_scene_camera(&mut self, action: &str, args: &Value) -> Result<Value, String> {
        match action {
            "select" => {
                let cameras = self.mcp_cameras();
                let camera = if let Some(index) = args["camera"].as_u64() {
                    cameras.get(index as usize)
                } else if let Some(name) = args["camera"].as_str() {
                    let matches: Vec<_> = cameras
                        .iter()
                        .filter(|v| v["path"] == name || v["name"] == name)
                        .collect();
                    if matches.len() > 1 {
                        return Err("Camera name is ambiguous; use its exact path or index.".into());
                    }
                    matches.first().copied()
                } else {
                    None
                }
                .ok_or("Camera not found. Inspect get_application_state cameras.")?;
                if camera["worldTransform"].is_array() {
                    if Camera::from_usd(&self.doc, camera).is_none() {
                        return Err("Invalid camera transform/projection.".into());
                    }
                    self.use_scene_camera(camera);
                } else {
                    let (view, _) = Camera::from_legacy(
                        &self.doc,
                        &json!({"cameraTransform":camera["transform"]}),
                    )
                    .ok_or("Invalid legacy camera transform.")?;
                    self.camera = view;
                    let sensor = camera["sensorHeight"]
                        .as_f64()
                        .filter(|v| *v > 0.)
                        .unwrap_or(24.);
                    self.settings["rustCameraFilmScale"] = json!(33.333333 / sensor);
                    for key in ["focalLength", "focusDistance", "fStop"] {
                        self.settings[key] = camera[key].clone();
                    }
                    self.settings["depthOfField"] =
                        json!(camera["fStop"].as_f64().is_some_and(|v| v > 0.));
                    self.settings["orthographic"] = json!(false);
                }
            }
            "frame" => self.frame_asset(),
            "reset" => self.camera = Camera::default(),
            "capture_shutter" => {
                self.shutter_geometry = Some(Arc::new(
                    crate::pathtrace::motion::Geometry::capture(&self.doc),
                ));
                self.settings["rustShutterStartCamera"] = json!(self.camera);
            }
            "capture_motion" => {
                self.motion_reference =
                    Some(Arc::new(crate::pathtrace::info::MotionReference::capture(
                        &self.doc,
                        &self.camera,
                        self.output_options(),
                    )));
            }
            _ => return Err("Unknown camera action.".into()),
        }
        self.dirty = true;
        self.unsaved = true;
        Ok(
            json!({"camera":self.camera,"lens":{"focalLength":self.settings["focalLength"],"focusDistance":self.settings["focusDistance"],"fStop":self.settings["fStop"],"depthOfField":self.settings["depthOfField"],"filmScale":self.settings["rustCameraFilmScale"],"apertureScale":self.settings["cameraApertureScale"]}}),
        )
    }

    fn mcp_environment(&mut self, action: &str, args: &Value) -> Result<Value, String> {
        if matches!(action, "load_ao" | "clear_ao") {
            if action == "clear_ao" {
                self.settings["rustAoTexture"] = Value::Null;
            } else {
                use base64::Engine;
                let path = path(args, "path")?;
                let data = fs::read(&path).map_err(|e| e.to_string())?;
                assets::decode_image(&data)?;
                self.settings["rustAoTexture"] = json!({"name":path.file_name().unwrap_or_default().to_string_lossy(),"data":base64::engine::general_purpose::STANDARD.encode(data)});
            }
            self.dirty = true;
            self.unsaved = true;
            return Ok(json!({"completed":action}));
        }
        let file = match action {
            "load" => {
                let path = path(args, "path")?;
                Some(EnvironmentFile {
                    filename: format!(
                        "Environment.{}",
                        path.extension().and_then(|v| v.to_str()).unwrap_or("hdr")
                    ),
                    data: fs::read(path).map_err(|e| e.to_string())?,
                })
            }
            "studio" => Some(assets::studio_environment()?),
            "clear" | "reset_transform" => None,
            _ => return Err("Unknown environment action.".into()),
        };
        if action != "reset_transform" {
            let map = file
                .as_ref()
                .map(|f| assets::Environment::decode(&f.data).map(Arc::new))
                .transpose()?;
            self.doc.environment = file;
            self.assets.environment = map;
            self.assets
                .warnings
                .retain(|w| !w.starts_with("Environment."));
        }
        self.reset_environment_transform();
        self.dirty = true;
        self.unsaved = true;
        Ok(json!({"environment":self.doc.environment.as_ref().map(|f|&f.filename)}))
    }

    fn mcp_light(&mut self, action: &str, args: &Value) -> Result<Value, String> {
        if !["add", "set", "remove"].contains(&action) {
            return Err("Unknown light action.".into());
        }
        let empty = json!({});
        let values = args.get("values").unwrap_or(&empty);
        fields(
            values,
            &[
                "name",
                "position",
                "target",
                "size",
                "color",
                "intensity",
                "enabled",
                "lightGroup",
            ],
        )?;
        // Validate every supplied value before adding/removing anything.
        for key in ["position", "target", "color"] {
            if values.get(key).is_some() {
                vector::<3>(&values[key], key)?;
            }
        }
        if values.get("color").is_some()
            && vector::<3>(&values["color"], "color")?
                .iter()
                .any(|v| *v < 0.)
        {
            return Err("Light colors must be nonnegative.".into());
        }
        if values.get("size").is_some()
            && vector::<2>(&values["size"], "size")?
                .iter()
                .any(|v| *v <= 0.)
        {
            return Err("Light size must be positive.".into());
        }
        number(values, "intensity", 1., 0., 1e12)?;
        boolean(values, "enabled", true)?;
        if values.get("lightGroup").is_some()
            && values["lightGroup"]
                .as_u64()
                .is_none_or(|n| !(1..=8).contains(&n))
        {
            return Err("lightGroup must be an integer 1..8.".into());
        }
        if values.get("name").is_some() {
            string(values, "name")?;
        }
        let index = if action == "add" {
            editor_lights::add_light(&mut self.doc)
        } else {
            args["light"]
                .as_u64()
                .map(|i| i as usize)
                .filter(|&i| {
                    self.doc
                        .materials
                        .get(i)
                        .is_some_and(|m| m["beaverAnalyticLight"] == true)
                })
                .ok_or("Invalid light material index.")?
        };
        if action == "remove" {
            if editor_lights::AreaLight::read(&self.doc, index).is_none() {
                return Err("Only editor lights can be removed; disable imported emission with intensity=0.".into());
            }
            editor_lights::remove_light(&mut self.doc, index);
            self.selected = 0;
            self.selected_light = None;
        } else if let Some(mut light) = editor_lights::AreaLight::read(&self.doc, index) {
            for key in ["position", "target", "color"] {
                if values.get(key).is_some() {
                    let value = vector::<3>(&values[key], key)?;
                    match key {
                        "position" => light.position = value,
                        "target" => light.target = value,
                        _ => light.color = value,
                    }
                }
            }
            if values.get("size").is_some() {
                light.size = vector::<2>(&values["size"], "size")?;
            }
            light.intensity = number(values, "intensity", light.intensity as f64, 0., 1e12)? as f32;
            light.enabled = boolean(values, "enabled", light.enabled)?;
            if let Some(role) = &light.studio_role {
                if values.get("intensity").is_some() {
                    crate::apply_setting(
                        &mut self.settings,
                        &format!("{role}Intensity"),
                        json!(light.intensity),
                    );
                }
            }
            light.install(&mut self.doc, index);
        } else {
            if ["position", "target", "size"]
                .iter()
                .any(|key| values.get(*key).is_some())
            {
                return Err("Imported light transforms are authored in the source; editable fields are color, intensity, enabled, lightGroup.".into());
            }
            let material = &mut self.doc.materials[index];
            if values.get("color").is_some() {
                set_input(
                    material,
                    "emission_color",
                    vector::<3>(&values["color"], "color")?,
                );
            }
            if values.get("intensity").is_some() {
                let intensity = number(values, "intensity", 1., 0., 1e12)?;
                let input = json!({"value":[intensity,intensity,intensity]});
                if material["beaverMcpLightEnabled"] == false {
                    material["beaverMcpLightIntensity"] = input;
                } else {
                    material["inputs"]["emission_luminance"] = input;
                }
            }
            if values.get("enabled").is_some() {
                let was_enabled = material["beaverMcpLightEnabled"] != false;
                let enabled = boolean(values, "enabled", true)?;
                if !enabled && was_enabled {
                    material["beaverMcpLightIntensity"] =
                        material["inputs"]["emission_luminance"].clone();
                    set_input(material, "emission_luminance", [0.; 3]);
                } else if enabled && !was_enabled && material["beaverMcpLightIntensity"].is_object()
                {
                    material["inputs"]["emission_luminance"] =
                        material["beaverMcpLightIntensity"].clone();
                }
                material["beaverMcpLightEnabled"] = json!(enabled);
            }
        }
        if action != "remove" {
            for (key, stored) in [("name", "name"), ("lightGroup", "beaverLightGroup")] {
                if let Some(v) = values.get(key) {
                    self.doc.materials[index][stored] = v.clone();
                }
            }
        }
        self.assets = assets::SceneAssets::new(&self.doc);
        self.dirty = true;
        self.unsaved = true;
        Ok(json!({"light":index,"removed":action=="remove"}))
    }

    fn mcp_model(&mut self, action: &str, args: &Value) -> Result<Value, String> {
        if matches!(action, "add_matte" | "add_effect") {
            let options = self.output_options();
            let aspect = self.output_aspect();
            let id = plates::add_plate(
                &mut self.doc,
                &self.camera,
                &options,
                aspect,
                if action == "add_matte" {
                    plates::Kind::Matte
                } else {
                    plates::Kind::Effect
                },
                &path(args, "path")?,
            )?;
            self.selected_model = Some(id);
            self.assets = assets::SceneAssets::new(&self.doc);
            self.dirty = true;
            self.unsaved = true;
            return Ok(json!({"model":id}));
        }
        let id = args["model"].as_u64().ok_or("model must be an id.")?;
        let model = models::all(&self.doc)
            .into_iter()
            .find(|m| m.id == id)
            .ok_or("Model not found.")?;
        let index = self
            .doc
            .materials
            .iter()
            .position(|m| models::read(m).is_some_and(|m| m.id == id))
            .ok_or("Model material not found.")?;
        match action {
            "select" => {
                self.selected_model = Some(id);
                self.selected = index;
                self.selected_light = None;
            }
            "set" => {
                let read = |key, default| {
                    args.get(key)
                        .map(|v| vector::<3>(v, key))
                        .unwrap_or(Ok(default))
                };
                let position = read("position", model.position())?;
                let rotation = read("rotation", model.rotation)?;
                let scale = read("scale", model.scale)?;
                if args.get("name").is_some() {
                    string(args, "name")?;
                }
                models::set_transform(&mut self.doc, id, position, rotation, scale)?;
                if let Some(name) = args["name"].as_str() {
                    models::rename(&mut self.doc, id, name);
                }
                self.dirty = true;
                self.unsaved = true;
            }
            "remove_layer" => {
                if !plates::is_plate(&self.doc.materials[index]) {
                    return Err("Model is not an image layer.".into());
                }
                self.doc.remove_material_geometry(index);
                self.assets = assets::SceneAssets::new(&self.doc);
                self.selected = 0;
                self.selected_model = None;
                self.dirty = true;
                self.unsaved = true;
            }
            _ => return Err("Unknown model action.".into()),
        }
        Ok(json!({"model":id}))
    }

    fn mcp_texture(&mut self, action: &str, args: &Value) -> Result<Value, String> {
        let index = super::material_index(&args["material"], &self.doc)?;
        let key = string(args, "input")?;
        if !assets::SURFACE_MAPS.iter().any(|(k, _, _)| *k == key) {
            return Err("Unknown OpenPBR input.".into());
        }
        if self.doc.materials[index]["beaverAnalyticLight"] == true {
            return Err("Use edit_light for lights.".into());
        }
        let mut material = self.doc.materials[index].clone();
        match action {
            "load" => assets::attach_texture(&mut material, key, &path(args, "path")?)?,
            "clear" => {
                if let Some(input) = material["inputs"][key].as_object_mut() {
                    input.remove("texture");
                }
                if key == "geometry_normal" {
                    set_input(&mut material, key, [0., 0., 1.]);
                }
            }
            "configure" => {
                if !material["inputs"][key]["texture"].is_object() {
                    return Err("Input has no texture.".into());
                }
            }
            _ => return Err("Unknown texture action.".into()),
        }
        if let Some(options) = args.get("options") {
            fields(options, &["colorSpace", "uvSet", "channel", "uvTransform"])?;
            let texture = &mut material["inputs"][key]["texture"];
            if !texture.is_object() {
                return Err("Cannot configure a missing texture.".into());
            }
            if let Some(v) = options.get("colorSpace") {
                if !matches!(v.as_str(), Some("sRGB" | "linear")) {
                    return Err("colorSpace must be sRGB or linear.".into());
                }
                texture["colorSpace"] = v.clone();
            }
            if let Some(v) = options.get("uvSet") {
                if v.as_u64().is_none_or(|n| n > 1) {
                    return Err("uvSet must be 0 or 1.".into());
                }
                texture["texcoord"] = v.clone();
            }
            if let Some(v) = options.get("channel") {
                let channel = match v.as_str() {
                    Some("r") => 0,
                    Some("g") => 1,
                    Some("b") => 2,
                    Some("a") => 3,
                    Some("rgb") => 4,
                    _ => return Err("channel must be r/g/b/a/rgb.".into()),
                };
                texture["channel"] = json!(channel);
            }
            if let Some(v) = options.get("uvTransform") {
                let v = vector::<4>(v, "uvTransform")?;
                texture["scale"] = json!([v[0], v[1]]);
                texture["offset"] = json!([v[2], v[3]]);
            }
        }
        self.doc.materials[index] = material;
        self.assets = assets::SceneAssets::new(&self.doc);
        self.map_previews.clear();
        self.dirty = true;
        self.unsaved = true;
        Ok(
            json!({"material":index,"input":key,"texture":super::catalog::summarize(&self.doc.materials[index]["inputs"][key]["texture"])}),
        )
    }

    fn mcp_material_properties(&mut self, action: &str, args: &Value) -> Result<Value, String> {
        if action != "set" {
            return Err("Unknown material properties action.".into());
        }
        let index = super::material_index(&args["material"], &self.doc)?;
        let values = &args["values"];
        fields(values, &["name", "lightGroup", "lightMask"])?;
        if values.get("name").is_some() {
            string(values, "name")?;
        }
        if values.get("lightGroup").is_some()
            && values["lightGroup"]
                .as_u64()
                .is_none_or(|n| !(1..=8).contains(&n))
        {
            return Err("lightGroup must be an integer 1..8.".into());
        }
        if values.get("lightMask").is_some() && values["lightMask"].as_u64().is_none_or(|n| n > 511)
        {
            return Err("lightMask must be an integer 0..511.".into());
        }
        for (key, stored) in [
            ("name", "name"),
            ("lightGroup", "beaverLightGroup"),
            ("lightMask", "beaverLightMask"),
        ] {
            if let Some(value) = values.get(key) {
                self.doc.materials[index][stored] = value.clone();
            }
        }
        self.dirty = true;
        self.unsaved = true;
        Ok(
            json!({"material":index,"name":self.doc.materials[index]["name"],"lightGroup":crate::pathtrace::light_group(&self.doc.materials[index]),"lightMask":crate::pathtrace::light_mask(&self.doc.materials[index])}),
        )
    }

    fn mcp_display(&mut self, action: &str, args: &Value) -> Result<Value, String> {
        match action {
            "aces" | "ocio" => {
                let path = if action == "ocio" {
                    Some(path(args, "path")?)
                } else {
                    None
                };
                let mut table = imager::bake_display(
                    path.as_deref(),
                    args["display"].as_str().unwrap_or(""),
                    args["view"].as_str().unwrap_or(""),
                    args["input"].as_str().unwrap_or(""),
                )?;
                if let Some(path) = path {
                    table["path"] = json!(path);
                }
                self.settings[if action == "aces" {
                    "rustAcesDisplay"
                } else {
                    "rustOcioDisplay"
                }] = table;
                self.settings["viewTransform"] = json!(action);
            }
            "load_lut" => self.settings["rustDisplayLut"] = imager::load_lut(&path(args, "path")?)?,
            "clear_lut" => self.settings["rustDisplayLut"] = Value::Null,
            _ => return Err("Unknown display action.".into()),
        }
        self.dirty = true;
        self.unsaved = true;
        Ok(json!({"viewTransform":self.settings["viewTransform"]}))
    }

    fn mcp_render_export(
        &mut self,
        action: &str,
        args: &Value,
        ctx: &egui::Context,
    ) -> Result<Value, String> {
        let path = path(args, "path")?;
        if path.exists() || path.extension().and_then(|s| s.to_str()) != Some("exr") {
            return Err("Use a new .exr output path.".into());
        }
        if !path.parent().is_some_and(Path::is_dir) {
            return Err("Output parent directory does not exist.".into());
        }
        if self.timeline_busy() {
            return Err("Wait for the requested animation frame to finish loading.".into());
        }
        let request = self.trace_request(
            self.output_size(),
            self.number("pathTraceSamples", 64.)
                .clamp(1., crate::render_job::MAX_SAMPLES as f32) as u32,
            true,
        );
        let job = match action {
            "deep" if self.deep_render_available() => crate::render_job::RenderJob::start_deep(
                request,
                ctx.clone(),
                path.clone(),
                crate::pathtrace::deep::Settings {
                    samples_per_pixel: self.number("rustDeepSamples", 8.).clamp(1., 64.) as usize,
                    merge_tolerance: self.number("rustDeepMergeTolerance", 0.001).clamp(0., 1e6),
                },
            ),
            "layered" if self.layered_render_available() => {
                crate::render_job::RenderJob::start_layered(request, ctx.clone(), path.clone())
            }
            _ => return Err("Render export is unavailable for the current kernel/preset.".into()),
        };
        self.pause_animation();
        self.show_render = true;
        self.output_image = None;
        self.output_linear = None;
        self.output_alpha = None;
        self.output_texture = None;
        self.output_job = Some(job);
        Ok(json!({"state":"rendering","path":path}))
    }
}
