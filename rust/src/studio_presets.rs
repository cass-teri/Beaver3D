use super::*;

#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LightingPreset {
    pub name: String,
    rig: Value,
    environment_data: Option<String>,
    environment_extension: Option<String>,
}

const ROLES: [(&str, &str, f32); 3] = [
    ("key", "keyIntensity", 1300.),
    ("fill", "fillIntensity", 450.),
    ("rim", "rimIntensity", 900.),
];

// Render-settings presets merge into the scene's settings. Full studio presets
// retain the existing replacement behavior, including camera and studio rig.
fn preset_settings(current: &Value, preset: Value) -> Result<(Value, bool), String> {
    let Value::Object(mut values) = preset else {
        return Err("Invalid studio preset".into());
    };
    let preserves_scene = match values.remove("beaverPreset") {
        None => false,
        Some(metadata) if metadata["version"] == 1 && metadata["scope"] == "render-settings" => {
            true
        }
        Some(_) => return Err("Unsupported settings preset version or scope".into()),
    };
    let mut next = if preserves_scene {
        current.clone()
    } else {
        settings()
    };
    next.as_object_mut()
        .ok_or("Invalid scene settings")?
        .extend(values);
    Ok((next, preserves_scene))
}

fn direction(azimuth: f32, elevation: f32) -> V3 {
    let (sin_a, cos_a) = azimuth.to_radians().sin_cos();
    let (sin_e, cos_e) = elevation.to_radians().sin_cos();
    [sin_a * cos_e, sin_e, cos_a * cos_e]
}

fn bundled() -> [LightingPreset; 5] {
    let light = |intensity, azimuth, elevation, enabled| {
        json!({"intensity": intensity, "azimuth": azimuth, "elevation": elevation,
               "enabled": enabled, "red": 1., "green": 1., "blue": 1.})
    };
    let classic = json!({
        "key": light(1300, 37, 45, true), "fill": light(450, -76, 26, true),
        "rim": light(900, 155, 35, false),
        "environmentIntensity": 1., "environmentRotation": 0., "shadowSoftness": 6.
    });
    [
        "Classic Studio",
        "Soft Studio",
        "Dramatic",
        "Warm / Cool",
        "Rim Highlight",
    ]
    .map(|name| {
        let mut rig = classic.clone();
        match name {
            "Soft Studio" => {
                rig["key"]["intensity"] = json!(1000);
                rig["fill"]["intensity"] = json!(700);
                rig["shadowSoftness"] = json!(12);
            }
            "Dramatic" => {
                rig["key"] = light(1800, 70, 45, true);
                rig["fill"]["intensity"] = json!(100);
                rig["rim"]["enabled"] = json!(true);
                rig["environmentIntensity"] = json!(0.2);
            }
            "Warm / Cool" => {
                rig["key"]["green"] = json!(0.73);
                rig["key"]["blue"] = json!(0.45);
                rig["fill"]["red"] = json!(0.45);
                rig["fill"]["green"] = json!(0.65);
                rig["rim"]["enabled"] = json!(true);
            }
            "Rim Highlight" => {
                rig["key"]["intensity"] = json!(450);
                rig["fill"]["intensity"] = json!(150);
                rig["rim"] = light(2200, 155, 35, true);
                rig["environmentIntensity"] = json!(0.25);
            }
            _ => {}
        }
        LightingPreset {
            name: name.into(),
            rig,
            environment_data: None,
            environment_extension: None,
        }
    })
}

impl BeaverApp {
    pub(crate) fn mcp_studio_preset(
        &mut self,
        action: &str,
        args: &Value,
    ) -> Result<Value, String> {
        use crate::plugins::mcp::application::{boolean, path, string, write_file};
        match action {
            "list" => {
                return Ok(
                    json!({"bundled":bundled().iter().map(|p|&p.name).collect::<Vec<_>>(),"saved":self.preferences.lighting_presets().iter().map(|p|&p.name).collect::<Vec<_>>()}),
                );
            }
            "apply_lighting" => {
                let name = string(args, "name")?;
                let preset = bundled()
                    .into_iter()
                    .chain(self.preferences.lighting_presets().iter().cloned())
                    .find(|p| p.name == name)
                    .ok_or("Lighting preset not found.")?;
                self.apply_lighting_preset(&preset)?;
            }
            "capture_lighting" => {
                let preset = self.capture_lighting_preset(string(args, "name")?.to_owned());
                self.preferences
                    .add_lighting_preset(preset)
                    .map_err(|e| e.to_string())?;
            }
            "remove_lighting" => {
                let name = string(args, "name")?;
                let index = self
                    .preferences
                    .lighting_presets()
                    .iter()
                    .position(|p| p.name == name)
                    .ok_or("Saved lighting preset not found.")?;
                self.preferences
                    .remove_lighting_preset(index)
                    .map_err(|e| e.to_string())?;
            }
            "load" => {
                let bytes = fs::read(path(args, "path")?).map_err(|e| e.to_string())?;
                let preset = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
                let (settings, preserves) = preset_settings(&self.settings, preset)?;
                self.settings = settings;
                self.preferences.apply_idle_refinement(&mut self.settings);
                if !preserves {
                    self.light_angle = self.number("rustLightAngle", 0.8);
                    self.restore_saved_camera();
                    let rig = self.settings["lighting"].clone();
                    self.install_studio_rig(&rig, rig.is_object());
                }
                self.dirty = true;
                self.unsaved = true;
            }
            "save" => {
                let mut preset = self.settings.clone();
                preset["rustCamera"] = json!(self.camera);
                preset["rustLightAngle"] = json!(self.light_angle);
                preset["lighting"] = self.capture_lighting_preset(String::new()).rig;
                write_file(
                    &path(args, "path")?,
                    &serde_json::to_vec_pretty(&preset).map_err(|e| e.to_string())?,
                    boolean(args, "overwrite", false)?,
                )?;
            }
            _ => return Err("Unknown studio preset action.".into()),
        }
        Ok(json!({"completed":action}))
    }

    pub(crate) fn install_studio_rig(&mut self, rig: &Value, replace: bool) {
        let previous = editor_lights::all(&self.doc);
        let added = editor_lights::ensure_studio(&mut self.doc, &self.camera, self.light_angle);
        self.assets
            .materials
            .extend((0..added).map(|_| Default::default()));
        for (index, mut light) in editor_lights::all(&self.doc) {
            let Some(role) = light.studio_role.as_deref() else {
                continue;
            };
            if !replace
                && previous
                    .iter()
                    .any(|(_, existing)| existing.studio_role.as_deref() == Some(role))
            {
                continue;
            }
            let value = &rig[role];
            if let (Some(azimuth), Some(elevation)) =
                (value["azimuth"].as_f64(), value["elevation"].as_f64())
            {
                let offset = sub(light.position, light.target);
                let radius = dot(offset, offset).sqrt().max(0.001);
                light.position = add(
                    light.target,
                    mul(direction(azimuth as f32, elevation as f32), radius),
                );
            }
            light.enabled = value["enabled"].as_bool().unwrap_or(light.enabled);
            light.color =
                ["red", "green", "blue"].map(|key| value[key].as_f64().unwrap_or(1.) as f32);
            light.install(&mut self.doc, index);
        }
    }

    fn apply_lighting_preset(&mut self, preset: &LightingPreset) -> Result<(), String> {
        use base64::Engine;
        let environment = preset
            .environment_data
            .as_ref()
            .map(|encoded| {
                let data = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|e| e.to_string())?;
                let map = Environment::decode(&data)?;
                let extension = preset.environment_extension.as_deref().unwrap_or("hdr");
                let extension = if extension.bytes().all(|b| b.is_ascii_alphanumeric()) {
                    extension
                } else {
                    "hdr"
                };
                Ok::<_, String>((
                    EnvironmentFile {
                        filename: format!("Environment.{extension}"),
                        data,
                    },
                    std::sync::Arc::new(map),
                ))
            })
            .transpose()?;
        let (file, map) = environment.unzip();
        self.reset_environment_transform();
        self.doc.environment = file;
        self.assets.environment = map;
        self.assets
            .warnings
            .retain(|warning| !warning.starts_with("Environment."));
        self.settings["lighting"] = preset.rig.clone();
        self.install_studio_rig(&preset.rig, true);
        self.dirty = true;
        self.unsaved = true;
        self.status = format!("Applied {}", preset.name);
        Ok(())
    }

    fn capture_lighting_preset(&self, name: String) -> LightingPreset {
        use base64::Engine;
        let mut rig = json!({
            "environmentIntensity": self.number("environmentIntensity", 1.),
            "environmentRotation": self.number("environmentRotation", 0.),
            "shadowSoftness": self.number("shadowSoftness", 0.),
        });
        for (_, light) in editor_lights::all(&self.doc) {
            let Some(role) = light.studio_role.as_deref() else {
                continue;
            };
            let Some((_, key, default)) = ROLES.iter().find(|(candidate, _, _)| *candidate == role)
            else {
                continue;
            };
            let [x, y, z] = mul(light.basis().2, -1.);
            rig[role] = json!({
                "enabled": light.enabled, "intensity": self.number(key, *default),
                "red": light.color[0], "green": light.color[1], "blue": light.color[2],
                "azimuth": x.atan2(z).to_degrees(), "elevation": y.clamp(-1., 1.).asin().to_degrees(),
            });
        }
        let environment = self.doc.environment.as_ref();
        LightingPreset {
            name,
            rig,
            environment_data: environment
                .map(|file| base64::engine::general_purpose::STANDARD.encode(&file.data)),
            environment_extension: environment
                .and_then(|file| file.filename.rsplit_once('.'))
                .map(|(_, ext)| ext.into()),
        }
    }

    pub(crate) fn lighting_presets_menu(&mut self, ui: &mut egui::Ui) {
        controls::menu(ui, "Apply lighting preset", |ui| {
            ui.set_width(230.);
            controls::tint(ui, controls::LIGHTING);
            for preset in bundled() {
                if controls::button(ui, &preset.name).clicked() {
                    if let Err(error) = self.apply_lighting_preset(&preset) {
                        self.status = error;
                    }
                    ui.close();
                }
            }
            let mut action = None;
            for (index, preset) in self.preferences.lighting_presets().iter().enumerate() {
                ui.columns(2, |columns| {
                    if controls::button(&mut columns[0], &preset.name).clicked() {
                        action = Some((index, false));
                    }
                    if controls::action(
                        &mut columns[1],
                        true,
                        controls::REMOVE,
                        egui::Button::new("Delete"),
                    )
                    .clicked()
                    {
                        action = Some((index, true));
                    }
                });
            }
            if let Some((index, delete)) = action {
                let result = if delete {
                    self.preferences
                        .remove_lighting_preset(index)
                        .map_err(|error| error.to_string())
                } else {
                    let preset = self.preferences.lighting_presets()[index].clone();
                    self.apply_lighting_preset(&preset)
                };
                if let Err(error) = result {
                    self.status = error;
                }
                ui.close();
            }
        });
        ui.add(
            egui::TextEdit::singleline(&mut self.lighting_preset_name)
                .hint_text("Preset name")
                .desired_width(f32::INFINITY),
        );
        let name = self.lighting_preset_name.trim().to_owned();
        if controls::action(
            ui,
            !name.is_empty(),
            controls::LIGHTING,
            egui::Button::new("Save preset"),
        )
        .clicked()
        {
            let preset = self.capture_lighting_preset(name);
            match self.preferences.add_lighting_preset(preset) {
                Ok(()) => self.lighting_preset_name.clear(),
                Err(error) => self.status = error.to_string(),
            }
        }
    }

    pub(crate) fn studio_preset_menu(&mut self, ui: &mut egui::Ui) {
        if controls::action(
            ui,
            true,
            controls::BEAVER,
            egui::Button::new("Save studio preset…"),
        )
        .clicked()
        {
            ui.close();
            if let Some(path) = rfd::FileDialog::new()
                .set_file_name("Studio.json")
                .add_filter("Studio preset", &["json"])
                .save_file()
            {
                let mut preset = self.settings.clone();
                preset["rustCamera"] = json!(self.camera);
                preset["rustLightAngle"] = json!(self.light_angle);
                self.install_studio_rig(&Value::Null, false);
                let lighting = self.capture_lighting_preset(String::new());
                if lighting.rig["key"].is_object() {
                    preset["lighting"] = lighting.rig;
                }
                let result = serde_json::to_vec_pretty(&preset)
                    .map_err(|e| e.to_string())
                    .and_then(|bytes| fs::write(path, bytes).map_err(|e| e.to_string()));
                self.status = result.err().unwrap_or_else(|| "Studio preset saved".into());
            }
        }
        if controls::action(
            ui,
            true,
            controls::BEAVER,
            egui::Button::new("Load studio preset…"),
        )
        .clicked()
        {
            ui.close();
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Studio preset", &["json"])
                .pick_file()
            {
                let result = fs::read(path)
                    .map_err(|e| e.to_string())
                    .and_then(|bytes| {
                        serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string())
                    })
                    .and_then(|preset| preset_settings(&self.settings, preset));
                match result {
                    Ok((settings, preserves_scene)) => {
                        self.settings = settings;
                        self.preferences.apply_idle_refinement(&mut self.settings);
                        if !preserves_scene {
                            self.light_angle = self.number("rustLightAngle", 0.8);
                            self.restore_saved_camera();
                            let rig = self.settings["lighting"].clone();
                            self.install_studio_rig(&rig, rig.is_object());
                        }
                        self.dirty = true;
                        self.unsaved = true;
                        self.status = if preserves_scene {
                            "Render settings preset loaded"
                        } else {
                            "Studio preset loaded"
                        }
                        .into();
                    }
                    Err(error) => self.status = error,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playground_preset_retains_authored_camera_lighting_and_environment() {
        let original = json!({
            "rustCamera":{"yaw":0.2}, "focalLength":37., "rustCameraFilmScale":1.3,
            "depthOfField":true, "fStop":8., "focusDistance":2., "outputAspectRatio":1.9,
            "lighting":{"key":{"enabled":false}}, "rustLightAngle":0.1,
            "sceneEnvironmentTransform":[1,2,3], "sceneEnvironmentIntensity":0.7,
            "keyIntensity":0., "fillIntensity":0., "pathTraceSamples":16
        });
        let preset: Value =
            serde_json::from_str(include_str!("../presets/OpenPBR-Playground-Final.json")).unwrap();
        let (updated, preserves_scene) = preset_settings(&original, preset).unwrap();
        assert!(preserves_scene);
        for (key, value) in original.as_object().unwrap() {
            if key != "pathTraceSamples" {
                assert_eq!(&updated[key], value, "authored setting {key}");
            }
        }
        assert!(updated["pathTraceSamples"].as_u64().unwrap() > 16);
        assert!(updated["beaverPreset"].is_null());
        assert!(
            imager::Cache::default()
                .display(&updated["rustOcioDisplay"])
                .is_some()
        );
    }

    #[test]
    fn legacy_studio_presets_replace_settings_and_unknown_versions_are_rejected() {
        let current = json!({"focalLength":37., "rustCamera":{"yaw":0.2}});
        let (updated, preserves_scene) = preset_settings(&current, json!({"exposure":1.})).unwrap();
        assert!(!preserves_scene);
        assert_eq!(updated["focalLength"], 50.);
        assert!(updated["rustCamera"].is_null());
        assert!(
            preset_settings(
                &current,
                json!({
                    "beaverPreset":{"scope":"render-settings","version":2}
                })
            )
            .is_err()
        );
    }
}
