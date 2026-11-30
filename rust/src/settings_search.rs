//! Search is a projection of the settings catalogue, not a second set of stored
//! values. Special controls keep their normal UI and application lifecycle.
use crate::{
    panel_layout::Panel,
    plugins::mcp::catalog::{self, Entry, Group, Kind},
    *,
};

pub(crate) struct Query(Vec<String>);

fn normalize(text: &str) -> String {
    let mut out = String::new();
    let mut previous_lower = false;
    for c in text.chars() {
        if c.is_uppercase() && previous_lower {
            out.push(' ');
        }
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else {
            out.push(' ');
        }
        previous_lower = c.is_lowercase() || c.is_numeric();
    }
    out
}

impl Query {
    pub(crate) fn new(text: &str) -> Self {
        Self(
            normalize(text)
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
        )
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn matches(&self, fields: &[&str]) -> bool {
        let text = fields
            .iter()
            .map(|field| {
                // Keep both split words and literal identifiers searchable.
                format!("{} {}", normalize(field), field.to_lowercase())
            })
            .collect::<Vec<_>>()
            .join(" ");
        self.0.iter().all(|word| text.contains(word))
    }
}

pub(crate) fn search_box(ui: &mut egui::Ui, id: impl std::hash::Hash, query: &mut String) -> bool {
    let mut changed = false;
    ui.push_id(("settings-search", id), |ui| {
        // Place the clear button first so the field takes exactly the width it
        // leaves. Estimating the button's width overflows with wider button
        // padding, and an overflowing row widens its dock on every frame.
        let height = ui.spacing().interact_size.y;
        let row = egui::vec2(ui.available_width(), height);
        ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let search_id = ui.make_persistent_id("query");
            // egui releases focus for Escape before widgets run this frame.
            if ui.memory(|memory| memory.has_focus(search_id) || memory.had_focus_last_frame(search_id))
                && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                query.clear();
                changed = true;
            }
            if ui.add_enabled(!query.is_empty(), egui::Button::new("×").min_size(egui::vec2(28., height)))
                .on_hover_text("Clear settings search").clicked() {
                query.clear();
                changed = true;
            }
            let response = ui.add_sized(
                [ui.available_width(), height],
                egui::TextEdit::singleline(query).id(search_id).hint_text("Search settings…"),
            ).on_hover_text("Filter by name, type, description or keywords. Use spaces to combine terms; Escape clears.");
            changed |= response.changed();
        });
    });
    changed
}

fn kind_words(kind: Kind) -> &'static str {
    match kind {
        Kind::Number(..) => "number float decimal slider",
        Kind::Integer(..) => "integer number count slider",
        Kind::Bool => "boolean bool checkbox toggle enabled disabled",
        Kind::Choice(_) | Kind::IntegerChoice(_) => "choice enum dropdown option selection",
        Kind::Color => "color colour rgb tint swatch",
        Kind::Region => "region rectangle pixels crop vector",
        Kind::Text => "text string name",
        Kind::NumberArray(..) => "vector array number",
        Kind::Object => "preset object collection",
    }
}

fn label(key: &str) -> String {
    let key = key.strip_prefix("rust").unwrap_or(key);
    let words = normalize(key);
    let mut chars = words.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}

fn entry_panel(entry: &Entry) -> Panel {
    match entry.key {
        "resolution" | "outputAspectRatio" | "rustFinalRegion" => Panel::Output,
        "exposure" => Panel::Lighting,
        _ => match entry.group {
            Group::Camera => Panel::Camera,
            Group::Lighting | Group::Environment => Panel::Lighting,
            _ => Panel::Renderer,
        },
    }
}

fn entry_matches(query: &Query, panel: Panel, entry: &Entry) -> bool {
    let options = match entry.kind {
        Kind::Choice(options) => options.join(" "),
        Kind::IntegerChoice(options) => format!("{options:?}"),
        _ => String::new(),
    };
    query.matches(&[
        panel.title(),
        entry.key,
        &label(entry.key),
        entry.group.name(),
        kind_words(entry.kind),
        entry.about,
        &options,
        entry.default,
        keywords(entry.key),
    ])
}

fn keywords(key: &str) -> &'static str {
    match key {
        "fStop"
        | "depthOfField"
        | "cameraApertureScale"
        | "rustApertureBlades"
        | "rustApertureAspect" => "dof bokeh aperture lens blur",
        "focusDistance" => "dof depth of field lens focus",
        "rustGiClamp" | "rustFireflyClamp" => "noise bright speckles fireflies clamp",
        "rustMaxSubdivisionLevel" | "rustAdaptiveLodBias" => {
            "mesh geometry detail tessellation subdivision lod"
        }
        "rustGpuBudgetMiB" => "memory vram graphics device budget",
        "rustShaderPreset" => "surface shader toon cartoon painterly openpbr painted cinema",
        "rustTraceProjection" => "panorama panoramic equirectangular stereo camera projection",
        "environmentRotation" | "environmentIntensity" => "hdri hdr ibl dome world lighting",
        _ => "",
    }
}

#[derive(Clone, Copy)]
enum Item {
    Setting(&'static Entry),
    Material(&'static str, &'static str, V3),
    MaterialProperty(&'static str, &'static str, Kind, f32),
    Section(Section),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Project,
    Asset,
    Models,
    Lights,
    Environment,
    Display,
    Lut,
    Presets,
    Sequence,
    Camera,
    Shutter,
    RendererPresets,
    Plugin(plugins::PluginId),
}

impl BeaverApp {
    fn search_items(&self, panel: Panel, query: &Query) -> Vec<Item> {
        let mut items = Vec::new();
        for entry in catalog::ENTRIES {
            // Managed controls retain their native UI and preparation steps.
            if entry.key == "viewTransform" || matches!(entry.kind, Kind::Object) {
                if panel == Panel::Renderer && entry_matches(query, panel, entry) {
                    let section = if entry.key == "viewTransform" {
                        Section::Display
                    } else {
                        Section::RendererPresets
                    };
                    if !items
                        .iter()
                        .any(|item| matches!(item, Item::Section(existing) if *existing == section))
                    {
                        items.push(Item::Section(section));
                    }
                }
                continue;
            }
            let belongs = entry_panel(entry) == panel
                || (panel == Panel::Asset
                    && matches!(
                        entry.key,
                        "rustMaxSubdivisionLevel" | "rustAdaptiveLodBias" | "rustUdimTileSize"
                    ));
            if belongs && entry_matches(query, panel, entry) {
                items.push(Item::Setting(entry));
            }
        }
        if panel == Panel::Material {
            for (key, title, default) in SURFACE_MAPS {
                let material = &self.doc.materials[self.selected];
                let texture = &material["inputs"][key]["texture"];
                let metadata = [
                    "filename",
                    "colorSpace",
                    "channel",
                    "texcoord",
                    "scale",
                    "offset",
                ]
                .iter()
                .filter(|key| !texture[*key].is_null())
                .map(|key| format!("{key}: {}", texture[key]))
                .collect::<Vec<_>>()
                .join(" ");
                let kind = material_kind(key);
                if query.matches(&[
                    "Material OpenPBR surface",
                    key,
                    title,
                    kind_words(kind),
                    "texture map image uv channel repeat offset",
                    &metadata,
                    material["name"].as_str().unwrap_or(""),
                    material_keywords(key),
                ]) {
                    items.push(Item::Material(key, title, default));
                }
            }
            for (key, title, kind, default, words) in [
                (
                    "name",
                    "Material name",
                    Kind::Text,
                    0.,
                    "name text string rename",
                ),
                (
                    "geometry_thin_walled",
                    "Thin-walled sheet",
                    Kind::Bool,
                    0.,
                    "thin shell sheet glass transmission boolean",
                ),
                (
                    "beaverGlassFrosting",
                    "Glass frosting",
                    Kind::Number(0., 1.),
                    0.,
                    "glass blur refraction frosted roughness",
                ),
                (
                    "beaverDielectricPriority",
                    "Dielectric priority",
                    Kind::Integer(-32., 32.),
                    0.,
                    "nested overlapping volumes glass priority",
                ),
                (
                    "beaverPhotonCaustics",
                    "Participate in photon caustics",
                    Kind::Bool,
                    1.,
                    "caustics photons participation boolean",
                ),
                (
                    "beaverLightGroup",
                    "Light group",
                    Kind::Integer(1., 8.),
                    1.,
                    "light linking emitter group",
                ),
                (
                    "beaverLightMask",
                    "Light mask",
                    Kind::Integer(0., 511.),
                    511.,
                    "light linking receive illumination mask environment",
                ),
            ]
            .into_iter()
            .chain(shader_presets::PAINT_MATERIAL_CONTROLS.into_iter().map(
                |(key, title, default)| {
                    (
                        key,
                        title,
                        Kind::Number(0., 1.),
                        default,
                        "painted cinema surface shading accent",
                    )
                },
            )) {
                if query.matches(&[
                    "Material OpenPBR surface",
                    key,
                    title,
                    kind_words(kind),
                    words,
                ]) {
                    items.push(Item::MaterialProperty(key, title, kind, default));
                }
            }
        }
        let mut section = |kind, fields: &[&str]| {
            if query.matches(fields)
                && !items
                    .iter()
                    .any(|item| matches!(item, Item::Section(existing) if *existing == kind))
            {
                items.push(Item::Section(kind));
            }
        };
        match panel {
            Panel::Project => section(
                Section::Project,
                &[
                    "Project files import append open save recent scene GoZ SubTools USD FBX OBJ beaver",
                ],
            ),
            Panel::Asset => section(
                Section::Asset,
                &[
                    "Asset scene metadata report USD variants frame time units axis diagnostics warnings",
                    &self.doc.name,
                    &self
                        .doc
                        .usd
                        .as_ref()
                        .map(Value::to_string)
                        .unwrap_or_default(),
                ],
            ),
            Panel::Scene => section(
                Section::Models,
                &[
                    "Scene model transform position translation rotation scale name image layer opacity move vector number",
                    &self
                        .doc
                        .materials
                        .iter()
                        .map(|m| m["name"].as_str().unwrap_or(""))
                        .collect::<Vec<_>>()
                        .join(" "),
                ],
            ),
            Panel::Lighting => {
                section(
                    Section::Lights,
                    &[
                        "Lighting scene area light name type rectangle disk sphere distant intensity color position target size width height group boolean enabled",
                        &editor_lights::all(&self.doc)
                            .iter()
                            .map(|(index, _)| {
                                self.doc.materials[*index]["name"].as_str().unwrap_or("")
                            })
                            .collect::<Vec<_>>()
                            .join(" "),
                    ],
                );
                section(
                    Section::Environment,
                    &[
                        "Lighting environment hdri hdr dome image load clear studio texture world ibl",
                    ],
                );
            }
            Panel::Renderer => {
                section(
                    Section::Display,
                    &[
                        "Renderer display view transform ACES OCIO OpenColorIO filmic reinhard color management choice",
                    ],
                );
                section(
                    Section::Lut,
                    &["Renderer display LUT lookup table cube color grading load clear strength"],
                );
                section(
                    Section::RendererPresets,
                    &[
                        "Renderer presets viewport preview final kernel backend bounce save load delete override object collection",
                    ],
                );
            }
            Panel::Camera => {
                section(
                    Section::Camera,
                    &[
                        "Camera authored scene cameras lens selection switch metadata",
                        &self.settings["sceneCameras"].to_string(),
                    ],
                );
                section(
                    Section::Shutter,
                    &["Camera motion blur capture shutter start reference geometry animation"],
                );
            }
            Panel::Presets => section(
                Section::Presets,
                &["Presets studio lighting renderer settings save load import export JSON"],
            ),
            Panel::SequenceExport => section(
                Section::Sequence,
                &[
                    "Sequence Export animation movie video MP4 H264 GIF format frames per second fps width resolution loop folder encoding",
                ],
            ),
            Panel::Plugin(id) => {
                let state = self.plugins.mcp_state();
                let metadata = state
                    .as_array()
                    .and_then(|entries| entries.iter().find(|entry| entry["id"] == id.as_str()))
                    .map(Value::to_string)
                    .unwrap_or_default();
                section(
                    Section::Plugin(id),
                    &[
                        id.manifest().name,
                        id.manifest().description,
                        &metadata,
                        "boolean number choice text settings",
                    ],
                );
            }
            _ => (),
        }
        items
    }

    pub(crate) fn search_panel(&mut self, ui: &mut egui::Ui, panel: Panel, query: &Query) -> bool {
        let items = self.search_items(panel, query);
        if items.is_empty() {
            return false;
        }
        theme::card().show(ui, |ui| {
            ui.push_id(("settings-results", panel), |ui| {
                controls::tint(ui, panel.tone());
                ui.label(RichText::new(panel.title()).strong().color(panel.tone()));
                for item in items {
                    ui.add_enabled_ui(!self.import_in_progress(), |ui| match item {
                        Item::Setting(entry) => {
                            ui.push_id(entry.key, |ui| self.search_setting(ui, entry));
                        }
                        Item::Material(key, title, default) => {
                            ui.push_id(key, |ui| {
                                ui.label(RichText::new(title).strong());
                                let material = &mut self.doc.materials[self.selected];
                                let mut value = json!(input(material, key, default));
                                let kind = material_kind(key);
                                if !matches!(kind, Kind::Color | Kind::NumberArray(..)) {
                                    value = value[0].clone();
                                }
                                if edit_value(ui, key, kind, &mut value) {
                                    let values = if value.is_array() {
                                        std::array::from_fn(|i| {
                                            value[i].as_f64().unwrap_or(default[i] as f64) as f32
                                        })
                                    } else {
                                        [value.as_f64().unwrap_or_default() as f32; 3]
                                    };
                                    set_input(material, key, values);
                                    self.dirty = true;
                                    self.unsaved = true;
                                }
                                self.texture_controls(ui, key, title);
                            });
                        }
                        Item::MaterialProperty(key, title, kind, default) => {
                            ui.push_id(key, |ui| {
                                ui.label(title).on_hover_text(key);
                                let material = &self.doc.materials[self.selected];
                                let mut value = match key {
                                    "geometry_thin_walled" => {
                                        json!(input(material, key, [0.; 3])[0] > 0.5)
                                    }
                                    "beaverGlassFrosting" => {
                                        json!(self.doc.glass_frosting(material))
                                    }
                                    "beaverDielectricPriority" => {
                                        json!(pathtrace::dielectric_priority(material))
                                    }
                                    "beaverPhotonCaustics" => {
                                        json!(pathtrace::caustics::participates(material))
                                    }
                                    "beaverLightGroup" => json!(pathtrace::light_group(material)),
                                    "beaverLightMask" => json!(pathtrace::light_mask(material)),
                                    _ => material.get(key).cloned().unwrap_or(json!(default)),
                                };
                                if edit_value(ui, key, kind, &mut value) {
                                    let material = &mut self.doc.materials[self.selected];
                                    if key == "geometry_thin_walled" {
                                        set_input(
                                            material,
                                            key,
                                            [if value == true { 1. } else { 0. }; 3],
                                        );
                                    } else {
                                        material[key] = value;
                                    }
                                    self.dirty = true;
                                    self.unsaved = true;
                                }
                            });
                        }
                        Item::Section(section) => match section {
                            Section::Project => self.project_menu(ui),
                            Section::Asset => self.asset_panel(ui),
                            Section::Models => self.models_panel(ui),
                            Section::Lights => self.scene_lights_panel(ui),
                            Section::Environment => self.environment_image_controls(ui),
                            Section::Display => self.display_transform_controls(ui),
                            Section::Lut => self.display_lut_controls(ui),
                            Section::Presets => self.studio_preset_menu(ui),
                            Section::Sequence => self.sequence_export_panel(ui),
                            Section::Camera => self.scene_cameras_menu(ui),
                            Section::Shutter => {
                                if ui.button("Capture shutter start").clicked() {
                                    self.shutter_geometry = Some(std::sync::Arc::new(
                                        pathtrace::motion::Geometry::capture(&self.doc),
                                    ));
                                    self.settings["rustShutterStartCamera"] = json!(self.camera);
                                    self.dirty = true;
                                    self.unsaved = true;
                                }
                            }
                            Section::RendererPresets => {
                                self.target_renderer_controls(ui, render_controls::Target::Preview);
                                self.target_renderer_controls(ui, render_controls::Target::Final);
                            }
                            Section::Plugin(id) => self.plugin_panel(ui, id),
                        },
                    });
                    ui.separator();
                }
            });
        });
        ui.add_space(4.);
        true
    }

    fn search_setting(&mut self, ui: &mut egui::Ui, entry: &Entry) {
        ui.label(label(entry.key))
            .on_hover_text(format!("{}\n{}", entry.key, entry.about));
        let stored = setting_value(&self.settings, entry.key);
        let mut value = if entry.key == preferences::IDLE_REFINEMENT {
            json!(self.preferences.idle_refinement())
        } else if entry.key == plugins::LIGHT_ANGLE {
            json!(self.light_angle)
        } else if stored.is_null() {
            entry.default_value()
        } else {
            stored.clone()
        };
        let mut changed = false;
        if entry.default_value().is_null() {
            let mut inherit = value.is_null();
            if ui
                .checkbox(&mut inherit, "Use scene / shared default")
                .changed()
            {
                value = if inherit {
                    Value::Null
                } else {
                    self.search_default(entry)
                };
                changed = true;
            }
        }
        if !value.is_null() {
            if matches!(
                entry.key,
                "rustRenderBackend" | "rustPreviewBackend" | "rustFinalBackend"
            ) {
                let mut choices = vec![
                    ("auto".to_owned(), "Auto / prefer GPU".to_owned()),
                    ("cpu".to_owned(), "CPU renderer".to_owned()),
                    ("all-gpus".to_owned(), "All GPUs".to_owned()),
                ];
                choices.extend(
                    self.render_devices
                        .iter()
                        .filter(|device| device.id != "auto")
                        .map(|device| (device.id.clone(), device.name.clone())),
                );
                changed |= edit_named_choice(ui, entry.key, &choices, &mut value);
            } else if entry.key == "rustRenderLayer" {
                let (names, objects) = pathtrace::info::object_names(&self.doc);
                let choices = names
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| objects.contains(i))
                    .map(|(_, name)| (name.clone(), name))
                    .collect::<Vec<_>>();
                changed |= edit_named_choice(ui, entry.key, &choices, &mut value);
            } else {
                changed |= edit_value(ui, entry.key, entry.kind, &mut value);
            }
        }
        if changed {
            match entry.check(&value) {
                Ok(value) => self.apply_search_setting(entry.key, value),
                Err(error) => self.status = error,
            }
        }
    }

    fn apply_search_setting(&mut self, key: &str, value: Value) {
        if key == preferences::IDLE_REFINEMENT {
            self.set_idle_refinement(value.as_bool().unwrap_or(false));
            return;
        }
        if key == "transparent" {
            self.settings["rustEnvironmentCameraVisible"] = json!(self.environment_background());
        }
        if key == plugins::LIGHT_ANGLE {
            self.light_angle = value.as_f64().unwrap_or(0.8) as f32;
            if let Some((index, mut light)) = editor_lights::all(&self.doc)
                .into_iter()
                .find(|(_, light)| light.studio_role.as_deref() == Some("key"))
            {
                let offset = sub(light.position, light.target);
                let radius = dot(offset, offset).sqrt().max(0.001);
                light.position = add(
                    light.target,
                    mul(
                        light_editor::unrotate(
                            &self.camera,
                            unit([self.light_angle.cos(), 0.8, self.light_angle.sin()]),
                        ),
                        radius,
                    ),
                );
                light.install(&mut self.doc, index);
            }
        } else {
            apply_setting(&mut self.settings, key, value.clone());
            if catalog::find(key).is_some_and(|entry| {
                matches!(
                    entry.group,
                    Group::Sampling
                        | Group::Transport
                        | Group::Denoise
                        | Group::Look
                        | Group::Preview
                        | Group::Output
                )
            }) {
                self.set_output_preference(key, value);
            }
        }
        self.dirty = true;
        self.unsaved = true;
    }

    fn search_default(&self, entry: &Entry) -> Value {
        let extent = self.doc.bounds().1;
        match entry.key {
            "rustPreviewBounces" | "rustFinalBounces" | "causticPhotonDepth" => {
                json!(self.trace_bounces())
            }
            "rustPreviewBackend" | "rustFinalBackend" => self
                .settings
                .get("rustRenderBackend")
                .cloned()
                .unwrap_or(json!("auto")),
            "outputAspectRatio" => json!(self.output_aspect()),
            "focusDistance" | "rustStereoConvergence" => json!(self.camera.distance * extent * 0.5),
            "causticRadius" => json!(extent / 200.),
            "rustInfoDepthRange" => json!(extent * 2.),
            "rustEnvironmentCameraVisible" => json!(self.environment_background()),
            "rustAdaptiveLodBias" => json!(0.),
            _ => seed_value(entry.kind),
        }
    }
}

fn material_keywords(key: &str) -> &'static str {
    if key.contains("normal") {
        "normal bump tangent space surface direction"
    } else if key.starts_with("subsurface") {
        "sss skin scattering wax radius"
    } else if key.starts_with("transmission") {
        "glass refraction absorption tint dispersion"
    } else if key.contains("ior") {
        "index of refraction fresnel dielectric"
    } else if key.contains("roughness") {
        "gloss glossiness smooth matte blur"
    } else if key.contains("metalness") {
        "metal metallic conductor"
    } else if key.starts_with("emission") {
        "emissive glow light luminance"
    } else {
        ""
    }
}

fn material_kind(key: &str) -> Kind {
    if key == "subsurface_radius_scale" {
        Kind::NumberArray(3, 0., 1.)
    } else if key.ends_with("color") || key == "transmission_scatter" {
        Kind::Color
    } else if key.contains("normal") || key.contains("tangent") {
        Kind::NumberArray(3, -1., 1.)
    } else if key.ends_with("ior") {
        Kind::Number(1., 4.)
    } else if key.contains("anisotropy") && !key.contains("roughness") {
        Kind::Number(-0.95, 0.95)
    } else if key == "emission_luminance" {
        Kind::Number(0., 100_000.)
    } else if key == "transmission_depth" || key == "subsurface_radius" {
        Kind::Number(0., 10_000.)
    } else if key.ends_with("abbe_number") {
        Kind::Number(1., 200.)
    } else if key == "thin_film_thickness" {
        Kind::Number(0., 10.)
    } else {
        Kind::Number(0., 1.)
    }
}

fn seed_value(kind: Kind) -> Value {
    match kind {
        Kind::Bool => json!(false),
        Kind::Number(min, max) | Kind::Integer(min, max) => json!(1_f64.clamp(min, max)),
        Kind::Choice(options) => json!(options.first().copied().unwrap_or("")),
        Kind::IntegerChoice(options) => json!(options.first().copied().unwrap_or(1)),
        Kind::Text => json!(""),
        Kind::Color => json!([1., 1., 1.]),
        Kind::Region => json!([0, 0, 256, 256]),
        Kind::NumberArray(len, min, max) => json!(vec![0_f64.clamp(min, max); len]),
        Kind::Object => json!({}),
    }
}

fn edit_named_choice(
    ui: &mut egui::Ui,
    id: &str,
    choices: &[(String, String)],
    value: &mut Value,
) -> bool {
    let mut selected = value.as_str().unwrap_or_default().to_owned();
    let previous = selected.clone();
    let title = choices
        .iter()
        .find(|(id, _)| *id == selected)
        .map_or(selected.as_str(), |(_, name)| name);
    egui::ComboBox::from_id_salt(id)
        .width(ui.available_width())
        .selected_text(title)
        .show_ui(ui, |ui| {
            for (id, title) in choices {
                ui.selectable_value(&mut selected, id.clone(), title);
            }
        });
    if selected != previous {
        *value = json!(selected);
        return true;
    }
    false
}

/// All edits happen only on a changed response; merely searching never writes.
fn edit_value(ui: &mut egui::Ui, id: &str, kind: Kind, value: &mut Value) -> bool {
    match kind {
        Kind::Bool => {
            let mut v = value.as_bool().unwrap_or(false);
            if ui.checkbox(&mut v, "Enabled").changed() {
                *value = json!(v);
                return true;
            }
        }
        Kind::Number(min, max) | Kind::Integer(min, max) => {
            let mut v = value.as_f64().unwrap_or(min);
            let mut drag = egui::DragValue::new(&mut v).range(min..=max).speed(
                if matches!(kind, Kind::Integer(..)) {
                    1.
                } else {
                    0.01
                },
            );
            if matches!(kind, Kind::Integer(..)) {
                drag = drag.max_decimals(0);
            }
            if controls::row(ui, drag).changed() {
                *value = if matches!(kind, Kind::Integer(..)) {
                    json!(v.round() as i64)
                } else {
                    json!(v)
                };
                return true;
            }
        }
        Kind::Choice(options) => {
            let mut v = value.as_str().unwrap_or("").to_owned();
            let previous = v.clone();
            egui::ComboBox::from_id_salt(id)
                .width(ui.available_width())
                .selected_text(&v)
                .show_ui(ui, |ui| {
                    for option in options {
                        ui.selectable_value(&mut v, (*option).into(), *option);
                    }
                });
            if v != previous {
                *value = json!(v);
                return true;
            }
        }
        Kind::IntegerChoice(options) => {
            let mut v = value.as_u64().unwrap_or(0) as u32;
            let previous = v;
            egui::ComboBox::from_id_salt(id)
                .width(ui.available_width())
                .selected_text(v.to_string())
                .show_ui(ui, |ui| {
                    for option in options {
                        ui.selectable_value(&mut v, *option, option.to_string());
                    }
                });
            if v != previous {
                *value = json!(v);
                return true;
            }
        }
        Kind::Text => {
            let mut v = value.as_str().unwrap_or("").to_owned();
            if ui
                .add(egui::TextEdit::singleline(&mut v).desired_width(f32::INFINITY))
                .changed()
            {
                *value = json!(v);
                return true;
            }
        }
        Kind::Color => {
            let mut v = std::array::from_fn(|i| value[i].as_f64().unwrap_or(1.) as f32);
            if controls::swatch(ui, &mut v).changed() {
                *value = json!(v);
                return true;
            }
        }
        Kind::NumberArray(len, min, max) => {
            let mut changed = false;
            ui.columns(len, |columns| {
                for (i, ui) in columns.iter_mut().enumerate() {
                    let mut v = value[i].as_f64().unwrap_or(0.);
                    if controls::row(
                        ui,
                        egui::DragValue::new(&mut v).range(min..=max).speed(0.01),
                    )
                    .changed()
                    {
                        value[i] = json!(v);
                        changed = true;
                    }
                }
            });
            return changed;
        }
        Kind::Region => {
            let mut changed = false;
            for (i, label) in ["X ", "Y ", "Width ", "Height "].into_iter().enumerate() {
                let mut v = value[i].as_u64().unwrap_or(0);
                if controls::row(
                    ui,
                    egui::DragValue::new(&mut v).prefix(label).range(if i < 2 {
                        0..=u32::MAX as u64
                    } else {
                        1..=u32::MAX as u64
                    }),
                )
                .changed()
                {
                    value[i] = json!(v);
                    changed = true;
                }
            }
            return changed;
        }
        Kind::Object => (),
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_refinement_search_control_reads_and_edits_only_the_user_preference() {
        let mut app = crate::model_editor::tests::app();
        // A legacy scene value must not determine the displayed checkbox.
        app.settings[preferences::IDLE_REFINEMENT] = json!(true);
        let ctx = egui::Context::default();
        let frame = |app: &mut BeaverApp, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800., 600.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        app.search_setting(
                            ui,
                            catalog::find(preferences::IDLE_REFINEMENT).unwrap(),
                        );
                    });
                },
            )
        };
        frame(&mut app, vec![]);
        let output = frame(&mut app, vec![]);
        assert!(!app.path_preview_enabled());
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == "Enabled" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .unwrap();
        for enabled in [true, false] {
            for pressed in [true, false] {
                frame(
                    &mut app,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
            assert_eq!(app.path_preview_enabled(), enabled);
            assert_eq!(app.settings[preferences::IDLE_REFINEMENT], enabled);
            assert!(
                !app.unsaved,
                "a viewport preference must not dirty the project"
            );
        }
    }

    #[test]
    fn a_search_result_edits_the_live_setting_and_escape_clears_search() {
        let mut app = crate::model_editor::tests::app();
        let before = app.settings.clone();
        let ctx = egui::Context::default();
        let frame = |app: &mut BeaverApp, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800., 600.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        app.search_panel(ui, Panel::Camera, &Query::new("orthographic"));
                    });
                },
            )
        };
        frame(&mut app, vec![]);
        let output = frame(&mut app, vec![]);
        let label = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == "Enabled" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("the matched boolean must have an editable checkbox");
        for pressed in [true, false] {
            frame(
                &mut app,
                vec![
                    egui::Event::PointerMoved(label),
                    egui::Event::PointerButton {
                        pos: label,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(app.settings["orthographic"], true);
        let mut expected = before;
        expected["orthographic"] = json!(true);
        assert_eq!(app.settings, expected);
        assert!(app.dirty && app.unsaved);

        let mut query = "focal".to_owned();
        let mut search_rect = egui::Rect::NOTHING;
        let search_frame = |query: &mut String, events, search_rect: &mut egui::Rect| {
            ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let start = ui.cursor().min;
                        search_box(ui, "test", query);
                        *search_rect = egui::Rect::from_min_size(start, egui::vec2(100., 20.));
                    });
                },
            )
        };
        search_frame(&mut query, vec![], &mut search_rect);
        let pos = search_rect.center();
        for pressed in [true, false] {
            search_frame(
                &mut query,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                &mut search_rect,
            );
        }
        search_frame(
            &mut query,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut search_rect,
        );
        assert!(query.is_empty());
    }

    #[test]
    fn matches_labels_types_metadata_keywords_and_combined_terms() {
        let app = crate::model_editor::tests::app();
        let has = |panel, query, key| {
            app.search_items(panel, &Query::new(query))
                .iter()
                .any(|item| matches!(item, Item::Setting(entry) if entry.key == key))
        };
        assert!(has(Panel::Camera, "focal length", "focalLength"));
        assert!(has(Panel::Camera, "focalLength", "focalLength"));
        assert!(has(Panel::Camera, "boolean", "depthOfField"));
        assert!(has(Panel::Camera, "bokeh", "fStop"));
        assert!(has(Panel::Renderer, "memory budget", "rustGpuBudgetMiB"));
        assert!(!has(Panel::Camera, "bokeh missing", "fStop"));
        assert!(Query::new(" \t ").is_empty());
        assert!(Query::new("COLOR").matches(&["color"]));
        let normal = app.search_items(Panel::Material, &Query::new("normal"));
        assert!(
            normal
                .iter()
                .any(|item| matches!(item, Item::Material("geometry_normal", _, _)))
        );
        assert!(
            !normal
                .iter()
                .any(|item| matches!(item, Item::Material("base_weight", _, _)))
        );
        let color = app.search_items(Panel::Material, &Query::new("color"));
        assert!(
            !color
                .iter()
                .any(|item| matches!(item, Item::Material("base_weight", _, _)))
        );
    }

    #[test]
    fn search_is_scoped_to_docked_panel_and_has_no_scene_side_effects() {
        let mut app = crate::model_editor::tests::app();
        let before = app.settings.clone();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(app.search_panel(ui, Panel::Camera, &Query::new("focal")));
                assert!(!app.search_panel(ui, Panel::Project, &Query::new("focal")));
                assert!(!app.search_panel(ui, Panel::Camera, &Query::new("no such setting")));
            });
        });
        assert_eq!(before, app.settings);
        assert!(!app.unsaved);
        assert!(!app.dirty);
    }

    #[test]
    fn search_edits_keep_saved_lighting_rig_in_sync() {
        let mut app = crate::model_editor::tests::app();
        app.settings["lighting"] = json!({"key":{"intensity":500.}});
        app.apply_search_setting("keyIntensity", json!(750.));
        assert_eq!(app.settings["lighting"]["key"]["intensity"], json!(750.));
        assert!(app.dirty && app.unsaved);
    }
}
