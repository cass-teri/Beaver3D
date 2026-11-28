use super::*;

impl BeaverApp {
    pub(crate) fn material_panel(&mut self, ui: &mut egui::Ui) {
        section(ui, "OPENPBR SURFACE");
        controls::menu(ui, "Apply material preset", |ui| {
            ui.set_width(220.);
            controls::tint(ui, controls::MATERIAL);
            if controls::button(ui, "UV checker").clicked() {
                ui.close();
                match checker_input() {
                    Ok(input) => {
                        self.doc.materials[self.selected]["inputs"]["base_color"] = input;
                        self.assets = SceneAssets::new(&self.doc);
                        self.dirty = true;
                        self.unsaved = true;
                    }
                    Err(e) => self.status = e,
                }
            }
            if controls::button(ui, "Skin").clicked() {
                ui.close();
                self.apply_skin();
            }
            for (name, color, metal, rough) in [
                ("Copper", [0.55, 0.19, 0.075], 0.85, 0.3),
                ("Porcelain", [0.8, 0.8, 0.76], 0., 0.18),
                ("Graphite", [0.04, 0.05, 0.06], 0.5, 0.5),
                ("Gold", [0.75, 0.48, 0.12], 1., 0.2),
                ("Clay", [0.4, 0.16, 0.1], 0., 0.8),
                ("Burnished copper", [0.55, 0.19, 0.075], 0.85, 0.3),
                ("Ceramic / Chalk", [0.72, 0.73, 0.7], 0., 0.25),
                ("Midnight polymer", [0.025, 0.04, 0.06], 0., 0.48),
                ("Brushed titanium", [0.48, 0.52, 0.57], 1., 0.36),
            ] {
                if controls::button(ui, name).clicked() {
                    ui.close();
                    self.apply_look(name, color, metal, rough);
                }
            }
        });
        ui.separator();
        let m = &mut self.doc.materials[self.selected];
        let mut name = m["name"].as_str().unwrap_or("Surface").to_owned();
        if ui
            .add(egui::TextEdit::singleline(&mut name).desired_width(f32::INFINITY))
            .changed()
        {
            m["name"] = json!(name);
            self.unsaved = true;
        }
        ui.add_space(10.);
        ui.label("Base color / tint");
        let mut color = input(m, "base_color", [0.8; 3]);
        if controls::swatch(ui, &mut color).changed() {
            set_input(m, "base_color", color);
            self.dirty = true;
            self.unsaved = true;
        }
        self.material_slider(ui, "base_weight", "BASE WEIGHT", 1.);
        self.material_slider(ui, "specular_weight", "SPECULAR WEIGHT", 1.);
        self.setting_material_ior(ui);
        self.material_slider(ui, "base_metalness", "METALLIC", 0.);
        self.material_slider(ui, "specular_roughness", "ROUGHNESS", 0.3);
        self.material_slider(
            ui,
            "specular_roughness_anisotropy",
            "SPECULAR ANISOTROPY",
            0.,
        );
        self.material_slider(ui, "transmission_weight", "TRANSMISSION", 0.);
        self.material_slider(ui, "coat_weight", "COAT WEIGHT", 0.);
        self.material_slider(ui, "coat_roughness", "COAT ROUGHNESS", 0.);
        self.material_slider(ui, "fuzz_weight", "FUZZ WEIGHT", 0.);
        self.material_slider(ui, "fuzz_roughness", "FUZZ ROUGHNESS", 0.5);
        self.material_slider(ui, "subsurface_weight", "SUBSURFACE WEIGHT", 0.);
        let mut frosting = self.doc.glass_frosting(&self.doc.materials[self.selected]);
        let m = &mut self.doc.materials[self.selected];
        if input(m, "transmission_weight", [0.; 3])[0] > 0.
            && input(m, "geometry_thin_walled", [0.; 3])[0] <= 0.5
        {
            ui.label("Glass frosting");
            if controls::slider(ui, egui::Slider::new(&mut frosting, 0.0..=1.0))
                .on_hover_text("Blurs refraction through solid glass while keeping its transmission weight and tint.")
                .changed()
            {
                m["beaverGlassFrosting"] = json!(frosting);
                self.dirty = true;
                self.unsaved = true;
            }
        }
        ui.label("Fuzz color");
        let mut fuzz_color = input(m, "fuzz_color", [1.; 3]);
        if controls::swatch(ui, &mut fuzz_color).changed() {
            set_input(m, "fuzz_color", fuzz_color);
            self.dirty = true;
            self.unsaved = true;
        }
        ui.collapsing("Subsurface scattering", |ui| {
            ui.label("Subsurface color");
            let mut color = input(m, "subsurface_color", [0.8; 3]);
            let mut radius = input(m, "subsurface_radius", [1.; 3])[0];
            let mut scale = input(m, "subsurface_radius_scale", [1., 0.5, 0.25]);
            let mut changed = controls::swatch(ui, &mut color).changed();
            changed |= controls::row(
                ui,
                egui::DragValue::new(&mut radius)
                    .range(0.0..=f32::MAX)
                    .speed(0.01)
                    .prefix("Radius ")
                    .suffix(" cm"),
            )
            .changed();
            ui.label("RGB radius scale");
            ui.columns(3, |columns| {
                for ((value, label), ui) in scale.iter_mut().zip(["R ", "G ", "B "]).zip(columns) {
                    changed |= controls::row(
                        ui,
                        egui::DragValue::new(value)
                            .range(0.0..=1.0)
                            .speed(0.01)
                            .prefix(label),
                    )
                    .changed();
                }
            });
            if changed {
                set_input(m, "subsurface_color", color);
                set_input(m, "subsurface_radius", [radius; 3]);
                set_input(m, "subsurface_radius_scale", scale);
                self.dirty = true;
                self.unsaved = true;
            }
        });
        ui.label("Glass absorption color");
        let mut tint = input(m, "transmission_color", [1.; 3]);
        if controls::swatch(ui, &mut tint).changed() {
            set_input(m, "transmission_color", tint);
            self.dirty = true;
            self.unsaved = true;
        }
        let mut depth = input(m, "transmission_depth", [0.; 3])[0];
        if controls::row(
            ui,
            egui::DragValue::new(&mut depth)
                .range(0.0..=10000.)
                .speed(0.01)
                .prefix("Absorption depth "),
        )
        .changed()
        {
            set_input(m, "transmission_depth", [depth; 3]);
            self.dirty = true;
            self.unsaved = true;
        }
        let mut thin = input(m, "geometry_thin_walled", [0.; 3])[0] > 0.5;
        if controls::row(ui, egui::Checkbox::new(&mut thin, "Thin-walled sheet")).changed() {
            set_input(m, "geometry_thin_walled", [if thin { 1. } else { 0. }; 3]);
            self.dirty = true;
            self.unsaved = true;
        }
        let mut priority = pathtrace::dielectric_priority(m);
        if !thin && ui.add(
            egui::DragValue::new(&mut priority).range(-32..=32).prefix("Dielectric priority "),
        ).on_hover_text("Higher priority takes precedence where closed glass volumes overlap. Custom priorities use the CPU renderer.")
            .changed()
        {
            m["beaverDielectricPriority"] = json!(priority);
            self.dirty = true;
            self.unsaved = true;
        }
        let mut photon_caustics = pathtrace::caustics::participates(m);
        if controls::row(
            ui,
            egui::Checkbox::new(&mut photon_caustics, "Participate in photon caustics"),
        )
        .on_hover_text("Allows this material to redirect or receive caustic photons.")
        .changed()
        {
            m["beaverPhotonCaustics"] = json!(photon_caustics);
            self.dirty = true;
            self.unsaved = true;
        }
        ui.collapsing("Painted Cinema", |ui| {
            let values = crate::shader_presets::paint_material(m);
            for ((key, label, _), mut value) in crate::shader_presets::PAINT_MATERIAL_CONTROLS
                .into_iter()
                .zip(values)
            {
                ui.label(label);
                if controls::slider(ui, egui::Slider::new(&mut value, 0.0..=1.0)).changed() {
                    m[key] = json!(value);
                    self.dirty = true;
                    self.unsaved = true;
                }
            }
        });
        self.light_mask_controls(ui);
        self.advanced_material_controls(ui);
        ui.add_space(12.);
        section(ui, "TEXTURE MAPS");
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 4.;
            for (key, label, _) in SURFACE_MAPS {
                self.texture_controls(ui, key, label);
            }
        });
        ui.add_space(18.);
        ui.label(
            RichText::new(
                "Opacity maps use a 0.5 cutout threshold. Normal maps use tangent-space +Y.",
            )
            .size(11.)
            .color(Color32::GRAY),
        );
    }
    fn advanced_material_controls(&mut self, ui: &mut egui::Ui) {
        ui.collapsing("Advanced OpenPBR inputs", |ui| {
            for (group, parameters) in [
                (
                    "Base and specular",
                    &[("base_diffuse_roughness", "Diffuse roughness", 0., 0., 1.)][..],
                ),
                (
                    "Coat",
                    &[
                        ("coat_ior", "IOR", 1.6, 1., 4.),
                        ("coat_roughness_anisotropy", "Anisotropy", 0., 0., 1.),
                        ("coat_darkening", "Darkening", 1., 0., 1.),
                    ][..],
                ),
                (
                    "Thin film",
                    &[
                        ("thin_film_weight", "Weight", 0., 0., 1.),
                        ("thin_film_thickness", "Thickness (µm)", 0.5, 0., 10.),
                        ("thin_film_ior", "IOR", 1.4, 1., 4.),
                    ][..],
                ),
                (
                    "Transmission and subsurface",
                    &[
                        (
                            "transmission_dispersion_scale",
                            "Dispersion scale",
                            0.,
                            0.,
                            1.,
                        ),
                        (
                            "transmission_dispersion_abbe_number",
                            "Abbe number",
                            20.,
                            1.,
                            200.,
                        ),
                        (
                            "transmission_scatter_anisotropy",
                            "Transmission scatter anisotropy",
                            0.,
                            -0.95,
                            0.95,
                        ),
                        (
                            "subsurface_scatter_anisotropy",
                            "Subsurface scatter anisotropy",
                            0.,
                            -0.95,
                            0.95,
                        ),
                    ][..],
                ),
                (
                    "Emission and opacity",
                    &[
                        ("emission_luminance", "Emission luminance", 0., 0., 100_000.),
                        ("geometry_opacity", "Opacity", 1., 0., 1.),
                    ][..],
                ),
            ] {
                ui.collapsing(group, |ui| {
                    for &(key, label, default, min, max) in parameters {
                        let material = &mut self.doc.materials[self.selected];
                        let mut value = input(material, key, [default; 3])[0];
                        if controls::row(
                            ui,
                            egui::DragValue::new(&mut value)
                                .prefix(format!("{label} "))
                                .range(min..=max)
                                .speed(0.01),
                        )
                        .changed()
                        {
                            set_input(material, key, [value; 3]);
                            self.dirty = true;
                            self.unsaved = true;
                        }
                    }
                });
            }
            ui.collapsing("Color inputs", |ui| {
                for (key, label, default) in [
                    ("specular_color", "Specular color", [1.; 3]),
                    ("coat_color", "Coat color", [1.; 3]),
                    ("transmission_scatter", "Transmission scatter", [0.; 3]),
                    ("emission_color", "Emission color", [1.; 3]),
                ] {
                    let material = &mut self.doc.materials[self.selected];
                    let mut color = input(material, key, default);
                    ui.horizontal(|ui| {
                        ui.label(label);
                        if controls::swatch(ui, &mut color).changed() {
                            set_input(material, key, color);
                            self.dirty = true;
                            self.unsaved = true;
                        }
                    });
                }
            });
            ui.collapsing("Geometry directions", |ui| {
                for (key, label, default) in [
                    ("geometry_normal", "Surface normal", [0., 0., 1.]),
                    ("geometry_tangent", "Surface tangent", [1., 0., 0.]),
                    ("geometry_coat_normal", "Coat normal", [0., 0., 1.]),
                    ("geometry_coat_tangent", "Coat tangent", [1., 0., 0.]),
                ] {
                    let material = &mut self.doc.materials[self.selected];
                    let mut value = input(material, key, default);
                    ui.label(label);
                    let mut reset = false;
                    ui.columns(3, |columns| {
                        let mut changed = false;
                        for ((axis, component), ui) in
                            ["X ", "Y ", "Z "].into_iter().zip(&mut value).zip(columns)
                        {
                            changed |= controls::row(
                                ui,
                                egui::DragValue::new(component)
                                    .range(-1.0..=1.0)
                                    .speed(0.01)
                                    .prefix(axis),
                            )
                            .changed();
                        }
                        if changed {
                            set_input(material, key, value);
                            self.dirty = true;
                            self.unsaved = true;
                        }
                    });
                    if material["inputs"][key].is_object()
                        && controls::button(ui, "Reset").clicked()
                    {
                        if let Some(inputs) = material["inputs"].as_object_mut() {
                            inputs.remove(key);
                        }
                        reset = true;
                    }
                    if reset {
                        self.assets = SceneAssets::new(&self.doc);
                        self.dirty = true;
                        self.unsaved = true;
                    }
                }
            });
        });
    }

    fn light_mask_controls(&mut self, ui: &mut egui::Ui) {
        let material = &mut self.doc.materials[self.selected];
        ui.collapsing("Light linking", |ui| {
            if light_group_control(ui, material) {
                self.dirty = true;
                self.unsaved = true;
            }
            let mut mask = pathtrace::light_mask(material);
            let original_mask = mask;
            ui.label("Receive illumination from");
            ui.horizontal_wrapped(|ui| {
                for group in 1..=pathtrace::LIGHT_GROUP_COUNT {
                    let bit = 1 << (group - 1);
                    if ui
                        .selectable_label(mask & bit != 0, group.to_string())
                        .on_hover_text(format!("Light group {group}"))
                        .clicked()
                    {
                        mask ^= bit;
                    }
                }
            });
            let mut environment = mask & pathtrace::ENVIRONMENT_LIGHT != 0;
            if ui.checkbox(&mut environment, "Environment").changed() {
                mask ^= pathtrace::ENVIRONMENT_LIGHT;
            }
            if mask != original_mask {
                material["beaverLightMask"] = json!(mask);
                self.dirty = true;
                self.unsaved = true;
            }
            ui.small("Masks apply to surfaces sharing this material in CPU path-traced renders.");
        });
    }

    pub(crate) fn lighting_panel(&mut self, ui: &mut egui::Ui) {
        self.scene_lights_panel(ui);
        if self
            .doc
            .materials
            .iter()
            .any(|m| m["beaverAnalyticLight"] == true && m["beaverEditorLight"].is_null())
        {
            let mut enabled = self.settings["sceneLightsEnabled"] != false;
            if controls::row(
                ui,
                egui::Checkbox::new(&mut enabled, "Imported scene lights"),
            )
            .changed()
            {
                self.settings["sceneLightsEnabled"] = json!(enabled);
                self.dirty = true;
                self.unsaved = true;
            }
        }
        section(ui, "STUDIO LIGHTING");
        self.setting_slider(
            ui,
            "environmentIntensity",
            "ENVIRONMENT STRENGTH",
            0.0..=3.0,
            1.,
        );
        ui.label("Key direction");
        if controls::slider(
            ui,
            egui::Slider::new(
                &mut self.light_angle,
                -std::f32::consts::PI..=std::f32::consts::PI,
            ),
        )
        .changed()
        {
            if let Some((index, mut light)) = editor_lights::all(&self.doc)
                .into_iter()
                .find(|(_, l)| l.studio_role.as_deref() == Some("key"))
            {
                let offset = sub(light.position, light.target);
                let radius = dot(offset, offset).sqrt().max(0.001);
                let direction = light_editor::unrotate(
                    &self.camera,
                    unit([self.light_angle.cos(), 0.8, self.light_angle.sin()]),
                );
                light.position = add(light.target, mul(direction, radius));
                light.install(&mut self.doc, index);
            }
            self.dirty = true;
            self.unsaved = true;
        }
        ui.add_space(12.);
        self.lighting_presets_menu(ui);
        self.setting_slider(ui, "shadowSoftness", "Key shadow softness", 0.0..=24., 0.);
        ui.add_space(12.);
        section(ui, "ENVIRONMENT");
        self.environment_image_controls(ui);
        self.setting_slider(
            ui,
            "environmentRotation",
            "ROTATION / DEGREES",
            -180.0..=180.0,
            0.,
        );
        let mut show = self.environment_background();
        if controls::row(
            ui,
            egui::Checkbox::new(&mut show, "Show environment to camera"),
        )
        .changed()
        {
            self.settings["rustEnvironmentCameraVisible"] = json!(show);
            self.dirty = true;
            self.unsaved = true;
        }
        let mut reflections = self.settings["rustEnvironmentReflections"] != false;
        if controls::row(
            ui,
            egui::Checkbox::new(&mut reflections, "Show environment in reflections"),
        )
        .changed()
        {
            self.settings["rustEnvironmentReflections"] = json!(reflections);
            self.dirty = true;
            self.unsaved = true;
        }
        ui.label(RichText::new("Radiance HDR, OpenEXR, PNG, JPEG or TIFF. Diffuse lighting and blurred reflections are approximated for preview.").size(11.).color(Color32::GRAY));
        ui.add_space(12.);
        self.setting_slider(ui, "exposure", "EXPOSURE / EV", -4.0..=4.0, 0.);
    }
    pub(crate) fn environment_image_controls(&mut self, ui: &mut egui::Ui) {
        ui.label(
            self.doc
                .environment
                .as_ref()
                .map_or("No environment image", |e| e.filename.as_str()),
        );
        ui.columns(2, |columns| {
            if controls::button(&mut columns[0], "Load HDRI…").clicked() {
                self.load_environment();
            }
            if controls::action(
                &mut columns[1],
                true,
                controls::REMOVE,
                egui::Button::new("Clear"),
            )
            .clicked()
            {
                self.reset_environment_transform();
                self.doc.environment = None;
                self.assets.environment = None;
                self.assets
                    .warnings
                    .retain(|w| !w.starts_with("Environment."));
                self.dirty = true;
                self.unsaved = true;
            }
        });
        if controls::button(ui, "Studio dome").clicked() {
            match studio_environment()
                .and_then(|file| Environment::decode(&file.data).map(|map| (file, map)))
            {
                Ok((file, map)) => {
                    self.reset_environment_transform();
                    self.doc.environment = Some(file);
                    self.assets.environment = Some(std::sync::Arc::new(map));
                    self.assets
                        .warnings
                        .retain(|w| !w.starts_with("Environment."));
                    self.dirty = true;
                    self.unsaved = true;
                    self.status = "Studio environment loaded".into();
                }
                Err(e) => self.status = e,
            }
        }
    }

    pub(crate) fn camera_panel(&mut self, ui: &mut egui::Ui) {
        self.projection_control(ui);
        self.setting_slider(ui, "focalLength", "Focal length (mm)", 20.0..=120.0, 50.);
        self.scene_cameras_menu(ui);
        let choices = [
            ("standard", "Standard"),
            ("panorama", "Equirectangular panorama"),
            ("stereo", "Side-by-side stereo"),
        ];
        let mut projection = choices
            .iter()
            .position(|(key, _)| self.settings["rustTraceProjection"] == *key)
            .unwrap_or(0);
        ui.label("Path traced projection");
        let previous = projection;
        egui::ComboBox::from_id_salt("trace-projection")
            .selected_text(choices[projection].1)
            .show_ui(ui, |ui| {
                for (index, (_, label)) in choices.iter().enumerate() {
                    ui.selectable_value(&mut projection, index, *label);
                }
            });
        if projection != previous {
            self.settings["rustTraceProjection"] = json!(choices[projection].0);
            self.dirty = true;
            self.unsaved = true;
        }
        if projection == 2 {
            let (_, extent) = self.doc.bounds();
            self.setting_slider(
                ui,
                "rustStereoSeparation",
                "Eye separation (scene units)",
                0.0..=extent,
                0.065,
            );
            self.setting_slider(
                ui,
                "rustStereoConvergence",
                "Convergence distance (scene units)",
                0.001..=(extent * 10.).max(0.01),
                self.camera.distance * extent * 0.5,
            );
        }
        if self.settings["depthOfField"] == true
            && self.settings["orthographic"] != true
            && projection != 1
        {
            let mut blades = self.number("rustApertureBlades", 0.).clamp(0., 12.) as u32;
            ui.label("Aperture blades");
            let previous = blades;
            egui::ComboBox::from_id_salt("aperture-blades")
                .selected_text(if blades == 0 {
                    "Circular".into()
                } else {
                    blades.to_string()
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut blades, 0, "Circular");
                    for count in 3..=12 {
                        ui.selectable_value(&mut blades, count, count.to_string());
                    }
                });
            if blades != previous {
                self.settings["rustApertureBlades"] = json!(blades);
                self.dirty = true;
                self.unsaved = true;
            }
            self.setting_slider(
                ui,
                "rustApertureAspect",
                "Aperture aspect ratio",
                0.25..=4.,
                1.,
            );
        }
        let mut motion_blur = self.settings["rustCameraMotionBlur"] == true;
        if controls::row(ui, egui::Checkbox::new(&mut motion_blur, "Motion blur")).changed() {
            self.settings["rustCameraMotionBlur"] = json!(motion_blur);
            self.dirty = true;
            self.unsaved = true;
        }
        if motion_blur {
            if ui.button("Capture shutter start").clicked() {
                self.shutter_geometry = Some(std::sync::Arc::new(
                    pathtrace::motion::Geometry::capture(&self.doc),
                ));
                self.settings["rustShutterStartCamera"] = json!(self.camera);
                self.dirty = true;
                self.unsaved = true;
            }
            if self.settings["rustShutterStartCamera"].is_null() {
                ui.label("Capture the start, then move the camera, edit models, or evaluate another USD frame.");
            }
            let close = self.number("rustShutterClose", 1.).clamp(0., 1.);
            self.setting_slider(
                ui,
                "rustShutterOpen",
                "Shutter open (fraction of motion)",
                0.0..=close,
                0.,
            );
            let open = self.number("rustShutterOpen", 0.).clamp(0., 1.);
            self.setting_slider(
                ui,
                "rustShutterClose",
                "Shutter close (fraction of motion)",
                open..=1.,
                1.,
            );
        }
    }

    pub(crate) fn output_panel(&mut self, ui: &mut egui::Ui) {
        let mut aspect = self.output_aspect();
        let previous_aspect = aspect;
        ui.label("Framing");
        egui::ComboBox::from_id_salt("Framing")
            .width(ui.available_width())
            .selected_text(if aspect >= 1.9 {
                "2:1"
            } else if aspect > 1.1 {
                "16:9 crop"
            } else {
                "Square"
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut aspect, 1., "Square");
                ui.selectable_value(&mut aspect, 16. / 9., "16:9 crop");
                ui.selectable_value(&mut aspect, 2., "2:1");
            });
        if aspect != previous_aspect {
            self.set_output_preference("outputAspectRatio", json!(aspect));
            self.dirty = true;
            self.unsaved = true;
        }
        let mut size = self.number("resolution", 2048.) as u32;
        ui.label("Resolution");
        egui::ComboBox::from_id_salt("Resolution")
            .width(ui.available_width())
            .selected_text(format!("{size} px wide"))
            .show_ui(ui, |ui| {
                for s in [512, 1024, 2048, 4096] {
                    ui.selectable_value(&mut size, s, format!("{s} px wide"));
                }
            });
        if self.number("resolution", 2048.) != size as f32 {
            self.set_output_preference("resolution", json!(size));
            self.unsaved = true;
        }
        self.render_region_controls(ui);
    }
    fn apply_skin(&mut self) {
        if self.usd_backup.is_some() {
            return;
        }
        let m = &mut self.doc.materials[self.selected];
        m["name"] = json!("Skin");
        if !m["inputs"]["base_color"]["texture"].is_object() {
            set_input(m, "base_color", [0.54, 0.29, 0.22]);
            set_input(m, "subsurface_color", [0.68, 0.36, 0.28]);
        } else if !m["inputs"]["subsurface_color"]["texture"].is_object() {
            m["inputs"]["subsurface_color"] = m["inputs"]["base_color"].clone();
        }
        for (key, value) in [
            ("base_metalness", [0.; 3]),
            ("base_weight", [1.; 3]),
            ("specular_weight", [1.; 3]),
            ("specular_ior", [1.4; 3]),
            ("specular_roughness", [0.42; 3]),
            ("transmission_weight", [0.; 3]),
            ("coat_weight", [0.; 3]),
            ("fuzz_weight", [0.; 3]),
            ("geometry_thin_walled", [0.; 3]),
            ("subsurface_weight", [0.55; 3]),
            ("subsurface_radius", [0.18; 3]),
            ("subsurface_radius_scale", [1., 0.5, 0.25]),
        ] {
            set_input(m, key, value);
        }
        self.assets = SceneAssets::new(&self.doc);
        self.dirty = true;
        self.unsaved = true;
    }
    pub(crate) fn apply_look(&mut self, name: &str, color: V3, metal: f32, rough: f32) {
        if self.usd_backup.is_some() {
            return;
        }
        let m = &mut self.doc.materials[self.selected];
        m["name"] = json!(name);
        for (key, value) in [
            ("base_color", color),
            ("base_metalness", [metal; 3]),
            ("specular_roughness", [rough; 3]),
        ] {
            m["inputs"][key] = json!({"value":value});
        }
        self.assets = SceneAssets::new(&self.doc);
        self.dirty = true;
        self.unsaved = true;
    }
}

impl BeaverApp {
    fn setting_material_ior(&mut self, ui: &mut egui::Ui) {
        let m = &mut self.doc.materials[self.selected];
        let mut ior = input(m, "specular_ior", [1.5; 3])[0];
        ui.label("Specular IOR");
        if controls::slider(
            ui,
            egui::Slider::new(&mut ior, 1.0..=3.0).clamping(egui::SliderClamping::Edits),
        )
        .changed()
        {
            set_input(m, "specular_ior", [ior; 3]);
            self.dirty = true;
            self.unsaved = true;
        }
        let mut tint = input(m, "specular_color", [1.; 3]);
        ui.label("Specular color");
        if controls::swatch(ui, &mut tint).changed() {
            set_input(m, "specular_color", tint);
            self.dirty = true;
            self.unsaved = true;
        }
        let mut emission = input(m, "emission_luminance", [0.; 3])[0];
        ui.horizontal(|ui| {
            ui.label("Emission luminance");
            if controls::row(
                ui,
                egui::DragValue::new(&mut emission)
                    .range(0.0..=f32::MAX)
                    .speed(0.1),
            )
            .changed()
            {
                set_input(m, "emission_luminance", [emission; 3]);
                self.dirty = true;
                self.unsaved = true;
            }
        });
        let mut color = input(m, "emission_color", [1.; 3]);
        if controls::swatch(ui, &mut color).changed() {
            set_input(m, "emission_color", color);
            self.dirty = true;
            self.unsaved = true;
        }
    }
}

pub(crate) fn light_group_control(ui: &mut egui::Ui, material: &mut serde_json::Value) -> bool {
    let mut group = pathtrace::light_group(material);
    let changed = controls::row(
        ui,
        egui::DragValue::new(&mut group)
            .range(1..=pathtrace::LIGHT_GROUP_COUNT)
            .prefix("Light group "),
    )
    .on_hover_text("Assigns this emitter to a group used by material light masks.")
    .changed();
    if changed {
        material["beaverLightGroup"] = json!(group);
    }
    changed
}
