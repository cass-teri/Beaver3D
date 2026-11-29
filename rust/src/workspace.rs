use super::*;

impl BeaverApp {
    pub(crate) fn frame_asset(&mut self) {
        self.doc.framing_bounds = None;
        self.camera = Camera::default();
        self.dirty = true;
        self.unsaved = true;
    }

    pub(crate) fn workspace_chrome(&mut self, ctx: &egui::Context) {
        self.project_bar(ctx);
        self.status_bar(ctx);
        self.timeline_bar(ctx);
        self.panel_docks(ctx);
        self.viewport_toolbar(ctx);
    }

    fn recent_menu(&mut self, ui: &mut egui::Ui, label: &str, kind: RecentKind) {
        let tone = match kind {
            RecentKind::Scene => controls::SCENE,
            RecentKind::Project => controls::BEAVER,
        };
        let selected = ui
            .scope(|ui| {
                controls::tint(ui, tone);
                controls::menu(ui, label, |ui| {
                    ui.set_width(220.);
                    controls::tint(ui, tone);
                    let recent = self.preferences.recent(kind);
                    if recent.is_empty() {
                        controls::action(ui, false, tone, egui::Button::new("No recent items"));
                    }
                    for path in recent {
                        let name = path
                            .file_name()
                            .unwrap_or(path.as_os_str())
                            .to_string_lossy();
                        if controls::button(ui, name)
                            .on_hover_text(path.display().to_string())
                            .clicked()
                        {
                            return Some(path.clone());
                        }
                    }
                    None
                })
            })
            .inner;
        if let Some(path) = selected.flatten() {
            ui.close();
            match path.try_exists() {
                Ok(true) => self.import(path),
                Ok(false) => self.status = format!("Recent item is missing: {}", path.display()),
                Err(error) => self.status = format!("Could not access {}: {error}", path.display()),
            }
        }
    }

    fn project_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("menu")
            .exact_height(48.)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(RichText::new("Beaver3D").size(18.).strong());
                    ui.separator();
                    ui.menu_button("File", |ui| {
                        ui.set_width(220.);
                        self.project_menu(ui);
                        ui.separator();
                        self.studio_preset_menu(ui);
                    });
                    ui.menu_button("Plugins", |ui| self.plugins_menu(ui));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                self.output_job.is_none() && !self.import_in_progress(),
                                egui::Button::new(RichText::new("Render").color(Color32::BLACK))
                                    .fill(controls::OUTPUT),
                            )
                            .on_hover_text("F12")
                            .clicked()
                        {
                            self.begin_render(ctx);
                        }
                        if self.layered_render_available()
                            && ui.button("Render EXR layers…").clicked()
                        {
                            self.begin_layered_render(ctx);
                        }
                        if self.output_image.is_some() && ui.button("Save PNG…").clicked() {
                            self.save_render();
                        }
                        if self.output_linear.is_some() && ui.button("Save EXR…").clicked() {
                            self.save_linear_render();
                        }
                        if self.unsaved {
                            ui.label(RichText::new("Unsaved changes").small().color(ACCENT));
                        }
                    });
                });
            });
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        let status = if let Some(job) = &self.output_job {
            if self.output_cancelling {
                "Cancelling render…".to_owned()
            } else if job.samples() >= job.target {
                format!("Finishing render · {}", job.backend())
            } else {
                format!(
                    "Rendering · {:.0}% · {}",
                    100. * job.samples() as f32 / job.target.max(1) as f32,
                    job.backend()
                )
            }
        } else {
            self.status.clone()
        };
        egui::TopBottomPanel::bottom("status")
            .exact_height(34.)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} triangles  ·  {} materials",
                                self.doc.triangles.len(),
                                self.doc.materials.len()
                            ))
                            .small()
                            .weak(),
                        );
                        ui.separator();
                        if let Some(job) = &self.output_job
                            && ui
                                .scope(|ui| {
                                    // Keep the status bar's button size; only borrow the tint.
                                    let padding = ui.spacing().button_padding;
                                    controls::tint(ui, controls::CANCEL);
                                    ui.spacing_mut().button_padding = padding;
                                    ui.add_enabled(
                                        !self.output_cancelling,
                                        egui::Button::new("Cancel render"),
                                    )
                                })
                                .inner
                                .clicked()
                        {
                            job.cancel();
                            self.output_cancelling = true;
                        }
                        if self.import_in_progress() && ui.button("Cancel import").clicked() {
                            self.cancel_import();
                        }
                        if !self.import_in_progress()
                            && self.painter_retry.is_some()
                            && ui
                                .button("Retry Painter")
                                .on_hover_text("Save the open Painter project first")
                                .clicked()
                            && let Some((path, append)) = self.painter_retry.take()
                        {
                            self.open_scene(path, append);
                        }
                        if status.contains('\n') && ui.small_button("Copy details").clicked() {
                            ui.ctx().copy_text(status.clone());
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let summary = status.lines().next().unwrap_or_default();
                            ui.add(egui::Label::new(RichText::new(summary).small()).truncate())
                                .on_hover_text(&status);
                        });
                    });
                });
            });
    }

    pub(crate) fn project_menu(&mut self, ui: &mut egui::Ui) {
        for (label, append) in [("Import scene…", false), ("Append model…", true)] {
            if controls::action(
                ui,
                !append || !self.import_in_progress(),
                controls::SCENE,
                egui::Button::new(label),
            )
            .clicked()
            {
                ui.close();
                self.pick_scene(append);
            }
        }
        for (label, append) in [
            ("Import GoZ SubTools…", false),
            ("Append GoZ SubTools…", true),
        ] {
            if controls::action(
                ui,
                !self.import_in_progress(),
                controls::GOZ,
                egui::Button::new(label),
            )
            .clicked()
            {
                ui.close();
                if let Some(paths) = rfd::FileDialog::new()
                    .add_filter("GoZ mesh", &["goz", "GoZ"])
                    .pick_files()
                {
                    self.receive_goz(paths, append);
                }
            }
        }
        #[cfg(target_os = "macos")]
        for (label, append) in [("Import latest GoZ", false), ("Append latest GoZ", true)] {
            if controls::action(
                ui,
                !self.import_in_progress(),
                controls::GOZ,
                egui::Button::new(label),
            )
            .clicked()
            {
                ui.close();
                self.receive_latest_goz(append);
            }
        }
        self.recent_menu(ui, "Recent Scenes", RecentKind::Scene);
        ui.separator();
        for (label, append) in [("Open project…", false), ("Append project…", true)] {
            if controls::action(
                ui,
                !append || !self.import_in_progress(),
                controls::BEAVER,
                egui::Button::new(label),
            )
            .clicked()
            {
                ui.close();
                self.pick_project(append);
            }
        }
        self.recent_menu(ui, "Recent Projects", RecentKind::Project);
        let shortcut = ui.ctx().format_shortcut(&egui::KeyboardShortcut::new(
            egui::Modifiers::COMMAND,
            egui::Key::S,
        ));
        if controls::action(
            ui,
            true,
            controls::BEAVER,
            egui::Button::new("Save project").shortcut_text(shortcut),
        )
        .clicked()
        {
            ui.close();
            self.save();
        }
        if controls::action(ui, true, controls::BEAVER, egui::Button::new("Save as…")).clicked() {
            ui.close();
            self.save_as();
        }
    }

    pub(crate) fn pick_scene(&mut self, append: bool) {
        let extensions: Vec<_> = append::SCENE_FORMATS
            .iter()
            .map(|(extension, _)| *extension)
            .collect();
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Scene or GoZ transfer", &extensions)
            .pick_file()
        {
            self.open_scene(path, append);
        }
    }

    pub(crate) fn pick_project(&mut self, append: bool) {
        let dialog = rfd::FileDialog::new();
        #[cfg(target_os = "macos")]
        let path = dialog
            .add_filter("Beaver3D Project", &["beaver"])
            .pick_file_or_folder();
        #[cfg(not(target_os = "macos"))]
        let path = dialog.pick_folder();
        if let Some(path) = path {
            self.open_scene(path, append);
        }
    }

    pub(crate) fn asset_panel(&mut self, ui: &mut egui::Ui) {
        ui.add(egui::Label::new(RichText::new(&self.doc.name).weak()).truncate())
            .on_hover_text(&self.doc.name);
        self.usd_scene_report(ui);
        if !self.assets.warnings.is_empty() {
            ui.collapsing(
                format!("Asset warnings ({})", self.assets.warnings.len()),
                |ui| {
                    for warning in &self.assets.warnings {
                        ui.colored_label(ACCENT, warning);
                    }
                },
            );
        }
    }

    pub(crate) fn material_slots(&mut self, ui: &mut egui::Ui) {
        ui.add(
            egui::TextEdit::singleline(&mut self.search)
                .hint_text("Search materials…")
                .desired_width(f32::INFINITY),
        );
        egui::ScrollArea::vertical()
            .id_salt("material-slots")
            .max_height(140.)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let needle = self.search.to_lowercase();
                for (i, material) in self.doc.materials.iter().enumerate() {
                    if !material["beaverEditorLight"].is_null() {
                        continue;
                    }
                    let name = material["name"].as_str().unwrap_or("Surface");
                    if name.to_lowercase().contains(&needle)
                        && scene_row(ui, self.selected == i, name).clicked()
                    {
                        self.selected = i;
                    }
                }
            });
    }

    fn usd_scene_report(&mut self, ui: &mut egui::Ui) {
        let loading = self.import_in_progress();
        let limit = self.max_subdivision_level();
        let lod_bias = self.adaptive_lod_bias();
        let udim_tile_size = self.udim_tile_size();
        let Some(usd) = &self.doc.usd else { return };
        ui.collapsing("USD scene report", |ui| {
            ui.label(format!("OpenUSD {} · frame {}", usd["version"], usd["time"]));
            if let Some(timings) = usd["timings"].as_object() {
                for (key, value) in timings {
                    if let Some(ms) = value.as_f64() {
                        ui.small(format!("{key}: {:.2} s", ms / 1000.));
                    }
                }
            }

            let mut time = self.usd_request["time"]
                .as_f64()
                .unwrap_or_else(|| usd["time"].as_f64().unwrap_or(0.));
            ui.horizontal(|ui| {
                ui.label("Frame");
                if controls::row(ui, egui::DragValue::new(&mut time).speed(0.1)).changed() {
                    self.usd_request["time"] = json!(time);
                }
            });
            let mut levels = self.usd_request["subdivisionLevels"]
                .as_u64()
                .or_else(|| usd["requestedSubdivisionLevels"].as_u64())
                .or_else(|| usd["subdivisionLevels"].as_u64())
                .unwrap_or(1);
            ui.horizontal(|ui| {
                ui.label("Subdivision");
                if controls::row(
                    ui,
                    egui::DragValue::new(&mut levels).range(0..=u64::from(usd::MAX_SUBDIVISION_LEVEL)),
                )
                .changed()
                {
                    self.usd_request["subdivisionLevels"] = json!(levels);
                }
            });
            if levels > u64::from(limit) {
                ui.small(format!("Output subdivision limit is {limit}."));
            }
            if let Some(bias) = usd["adaptiveLodBias"].as_f64() {
                ui.small(format!("Evaluated with adaptive LOD bias {bias:+.2}."));
            }
            if let Some(variants) = usd["variants"].as_array() {
                for (i, variant) in variants.iter().enumerate() {
                    let mut value = self.usd_request["variants"][i]["value"]
                        .as_str()
                        .unwrap_or(variant["selected"].as_str().unwrap_or(""))
                        .to_owned();
                    egui::ComboBox::from_id_salt(("usdvariant", i))
                        .width(ui.available_width())
                        .selected_text(&value)
                        .show_ui(ui, |ui| {
                            if let Some(options) = variant["options"].as_array() {
                                for option in options.iter().filter_map(Value::as_str) {
                                    ui.selectable_value(&mut value, option.to_owned(), option);
                                }
                            }
                        });
                    if self.usd_request["variants"].is_null() {
                        self.usd_request["variants"] = json!([]);
                    }
                    let selections = self.usd_request["variants"].as_array_mut().unwrap();
                    selections.resize_with(selections.len().max(i + 1), || json!({}));
                    selections[i] = json!({
                        "prim": variant["prim"], "set": variant["set"], "value": value
                    });
                }
            }

            let edited = !self.doc.appended_models.is_empty() || models::has_moves(&self.doc);
            // Re-evaluating rebuilds the document from USD, which has no animation.
            let animated = !self.doc.animations.is_empty();
            if controls::action(ui,
                !loading && self.doc.usd_source.is_some() && !edited && !animated, controls::SCENE,
                egui::Button::new("Apply frame, variants and subdivision"),
            ).clicked() && let Some(source) = &self.doc.usd_source {
                let mut options =
                    usd::import_options(self.usd_request.clone(), limit, lod_bias, udim_tile_size);
                options["subdivisionLevels"] = json!(levels);
                self.usd_job = Some(usd::Job::reload(source.clone(), options));
            }
            if animated {
                ui.small("Animated scenes take their geometry from the animation timeline. Reimport the source file to change subdivision.");
            } else if edited {
                ui.small("Reimport appended or repositioned models individually to change their frame or variants.");
            }

            if let Some(warnings) = usd["diagnostics"].as_array() {
                for warning in warnings.iter().filter_map(Value::as_str) {
                    ui.colored_label(ACCENT, warning);
                }
            }
            if let Some(prims) = usd["prims"].as_array() {
                ui.label(format!("{} scene nodes", prims.len()));
                for prim in prims {
                    ui.small(format!(
                        "{}  {}",
                        prim["type"].as_str().unwrap_or(""),
                        prim["path"].as_str().unwrap_or("")
                    ));
                }
            }
        });
    }

    fn viewport_toolbar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("viewport-tools")
            .exact_height(40.)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    use panel_icons::Icon;

                    section(ui, "VIEWPORT");
                    let viewport_hint = if self.show_viewport {
                        "Hide viewport"
                    } else {
                        "Show viewport"
                    };
                    if ui
                        .add(egui::Button::new(Icon::Scene.symbol()).selected(self.show_viewport))
                        .on_hover_text(viewport_hint)
                        .clicked()
                    {
                        self.show_viewport = !self.show_viewport;
                        if !self.show_viewport {
                            self.reset_refinement();
                        }
                    }
                    if self.has_render_preview() {
                        let render_hint = if self.show_render {
                            "Hide render preview"
                        } else {
                            "Show render preview"
                        };
                        if ui
                            .add(
                                egui::Button::new(Icon::Camera.symbol()).selected(self.show_render),
                            )
                            .on_hover_text(render_hint)
                            .clicked()
                        {
                            self.show_render = !self.show_render;
                        }
                    }
                    ui.separator();
                    if ui
                        .button(Icon::Frame.symbol())
                        .on_hover_text("Frame asset (F)")
                        .clicked()
                    {
                        self.frame_asset();
                    }
                    self.panels_menu(ui);
                    ui.menu_button(Icon::Presets.symbol(), |ui| {
                        ui.set_width(220.);
                        if ui.button("Save view").clicked() {
                            self.saved_view = Some(self.camera.clone());
                            self.status = "Camera view saved".into();
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                self.saved_view.is_some(),
                                egui::Button::new("Restore view"),
                            )
                            .clicked()
                            && let Some(camera) = &self.saved_view
                        {
                            self.camera = camera.clone();
                            self.dirty = true;
                            self.unsaved = true;
                            ui.close();
                        }
                        self.scene_cameras_menu(ui);
                        ui.separator();
                        if ui
                            .checkbox(&mut self.wire, "Wireframe overlay")
                            .on_hover_text("Uses raster preview")
                            .changed()
                        {
                            self.dirty = true;
                            self.remember_preference("wireframe", json!(self.wire));
                        }
                        if ui.checkbox(&mut self.grid, "Composition guides").changed() {
                            self.remember_preference("compositionGuides", json!(self.grid));
                        }
                        ui.separator();
                        ui.menu_button("Navigation shortcuts", |ui| {
                            ui.label("Left drag to orbit");
                            ui.label("Middle drag to pan");
                            ui.label("Scroll to dolly");
                            ui.label("F to frame the asset");
                        });
                    })
                    .response
                    .on_hover_text("View");
                    if let Some(job) = &self.preview_job {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!(
                                        "{} / {} samples",
                                        job.samples(),
                                        job.target
                                    ))
                                    .small()
                                    .weak(),
                                )
                                .truncate(),
                            )
                            .on_hover_text(job.backend());
                        });
                    }
                });
            });
    }

    pub(crate) fn scene_cameras_menu(&mut self, ui: &mut egui::Ui) {
        let usd = self
            .doc
            .usd
            .as_ref()
            .and_then(|metadata| metadata["cameras"].as_array());
        let legacy = self.settings["sceneCameras"].as_array();
        let cameras = usd.filter(|cameras| !cameras.is_empty()).or(legacy);
        let Some(cameras) = cameras.filter(|cameras| !cameras.is_empty()) else {
            return;
        };
        let selected = controls::menu(ui, "Scene cameras", |ui| {
            for camera in cameras {
                let name = camera["name"].as_str().unwrap_or("Camera");
                if ui
                    .button(name)
                    .on_hover_text(camera["path"].as_str().unwrap_or(name))
                    .clicked()
                {
                    ui.close();
                    return Some(camera.clone());
                }
            }
            None
        });
        if let Some(camera) = selected.flatten() {
            if camera["worldTransform"].is_array() {
                self.use_scene_camera(&camera);
            } else if let Some((view, _)) =
                Camera::from_legacy(&self.doc, &json!({"cameraTransform":camera["transform"]}))
            {
                self.camera = view;
                let sensor = camera["sensorHeight"]
                    .as_f64()
                    .filter(|value| *value > 0.)
                    .unwrap_or(24.);
                self.settings["rustCameraFilmScale"] = json!(33.333333 / sensor);
                self.settings["focalLength"] = camera["focalLength"].clone();
                self.settings["focusDistance"] = camera["focusDistance"].clone();
                self.settings["fStop"] = camera["fStop"].clone();
                self.settings["depthOfField"] =
                    json!(camera["fStop"].as_f64().is_some_and(|value| value > 0.));
                self.settings["orthographic"] = json!(false);
                self.dirty = true;
                self.unsaved = true;
            }
        }
    }

    pub(crate) fn projection_control(&mut self, ui: &mut egui::Ui) {
        let mut ortho = self.settings["orthographic"].as_bool().unwrap_or(false);
        if controls::row(ui, egui::Checkbox::new(&mut ortho, "Orthographic camera")).changed() {
            self.settings["orthographic"] = json!(ortho);
            self.dirty = true;
            self.unsaved = true;
        }
        let mut depth = self.settings["depthOfField"] == true;
        if ui
            .add_enabled(!ortho, egui::Checkbox::new(&mut depth, "Depth of field"))
            .on_hover_text("Visible in the path-traced viewport and exports")
            .changed()
        {
            self.settings["depthOfField"] = json!(depth);
            self.dirty = true;
            self.unsaved = true;
        }
        if depth && !ortho {
            self.setting_slider(ui, "fStop", "F-stop", 0.7..=32., 5.6);
            let (_, extent) = self.doc.bounds();
            let default = self.camera.distance * extent * 0.5;
            let max = (self.number("focusDistance", default) * 2.).max(extent * 8.);
            self.setting_slider(
                ui,
                "focusDistance",
                "Focus distance (scene units)",
                0.0001..=max,
                default,
            );
        }
    }
}

pub(crate) fn scene_row(ui: &mut egui::Ui, selected: bool, name: &str) -> egui::Response {
    ui.add(
        egui::Button::new(name)
            .selected(selected)
            .min_size(egui::vec2(ui.available_width(), 26.))
            .truncate(),
    )
    .on_hover_text(name)
}
