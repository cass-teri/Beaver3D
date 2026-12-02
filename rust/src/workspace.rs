use super::*;

impl BeaverApp {
    pub(crate) fn frame_asset(&mut self) {
        self.doc.framing_bounds = None;
        self.camera = Camera::default();
        self.dirty = true;
        self.unsaved = true;
    }

    pub(crate) fn workspace_chrome(&mut self, ctx: &egui::Context) {
        // A fullscreen viewport keeps its toolbar; the timeline and docks hide themselves.
        if self.viewport_fullscreen.is_none() {
            self.project_bar(ctx);
            self.status_bar(ctx);
        }
        self.timeline_bar(ctx);
        self.panel_docks(ctx);
        self.viewport_toolbar(ctx);
    }

    /// Fill the screen with the viewport and its toolbar, or restore the workspace.
    /// Leaving keeps the window fullscreen if it already was on entry.
    pub(crate) fn toggle_viewport_fullscreen(&mut self, ctx: &egui::Context) {
        if let Some(window_was_fullscreen) = self.viewport_fullscreen.take() {
            if !window_was_fullscreen {
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
        } else {
            let window_fullscreen = ctx.input(|i| i.viewport().fullscreen == Some(true));
            if !window_fullscreen {
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
            }
            self.viewport_fullscreen = Some(window_fullscreen);
        }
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
            .frame(theme::bar(8))
            .show(ctx, |ui| {
                let action_style = ui.style().clone();
                egui::MenuBar::new()
                    .config(egui::containers::menu::MenuConfig::new().style(controls::menu_style))
                    .style(|style: &mut egui::Style| {
                        egui::containers::menu::menu_style(style);
                        style.spacing.button_padding = egui::vec2(10., 6.);
                    })
                    .ui(ui, |ui| {
                        ui.menu_button("File", |ui| {
                            ui.set_width(220.);
                            self.project_menu(ui);
                            ui.separator();
                            self.studio_preset_menu(ui);
                        });
                        ui.menu_button("Plugins", |ui| self.plugins_menu(ui));
                        ui.scope(|ui| {
                            ui.set_style(action_style);
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add_enabled(
                                            self.output_job.is_none() && !self.import_in_progress(),
                                            egui::Button::new(
                                                RichText::new("Render").color(Color32::BLACK),
                                            )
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
                                    if self.output_image.is_some()
                                        && ui.button("Save PNG…").clicked()
                                    {
                                        self.save_render();
                                    }
                                    if self.output_linear.is_some()
                                        && ui.button("Save EXR…").clicked()
                                    {
                                        self.save_linear_render();
                                    }
                                    if self.unsaved {
                                        ui.label(
                                            RichText::new("Unsaved changes").small().color(ACCENT),
                                        );
                                    }
                                },
                            );
                        });
                    });
            });
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        let progress = self
            .output_job
            .as_ref()
            .map(render_job::RenderJob::progress);
        let status = if let Some(job) = &self.output_job {
            if job.is_paused() && !self.output_cancelling {
                format!(
                    "Render paused · {:.0}% · {} elapsed · {}",
                    progress.unwrap().fraction() * 100.,
                    format_duration(progress.unwrap().elapsed),
                    job.backend()
                )
            } else {
                render_status(progress.unwrap(), &job.backend(), self.output_cancelling)
            }
        } else {
            self.status.clone()
        };
        let completed = self.output_job.is_none()
            && self
                .output_completion
                .as_ref()
                .is_some_and(|(message, time)| {
                    *message == self.status && time.elapsed() < std::time::Duration::from_secs(5)
                });
        if progress.is_some() || completed {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        egui::TopBottomPanel::bottom("status")
            .exact_height(34.)
            .frame(theme::bar(4))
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
                        if let Some(shaders) = crate::gpu::shader_status() {
                            ui.label(RichText::new(&shaders.summary).small())
                                .on_hover_text(shaders.detail);
                            ui.separator();
                            // Advance the elapsed time without repainting every frame.
                            ctx.request_repaint_after(std::time::Duration::from_secs(1));
                        }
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
                        if let Some(job) = &self.output_job {
                            let paused = job.is_paused();
                            if ui.add_enabled(
                                !self.output_cancelling && !job.finished(),
                                egui::Button::new(if paused { "Resume render" } else { "Pause render" }),
                            ).on_hover_text("Pause after in-flight work finishes; resume with accumulated samples intact.")
                                .clicked() {
                                job.set_paused(!paused);
                            }
                        }
                        if self.import_in_progress() && ui.button("Cancel import").clicked() {
                            self.cancel_import();
                        }
                        if self.send.running() && ui.button("Cancel send").clicked() {
                            self.cancel_send();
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
                        if let Some(fraction) =
                            progress.map(|p| p.fraction()).or(completed.then_some(1.))
                        {
                            let width = (ui.available_width() * 0.25).clamp(60., 150.);
                            ui.add(
                                egui::ProgressBar::new(fraction)
                                    .desired_width(width)
                                    .desired_height(18.)
                                    .fill(progress_color(fraction))
                                    .text(
                                        RichText::new(format!("{:.0}%", fraction * 100.))
                                            .color(Color32::BLACK),
                                    ),
                            )
                            .on_hover_text(&status);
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
        for target in [send::Target::ZBrush, send::Target::Painter] {
            if controls::action(
                ui,
                self.send_available(),
                if target == send::Target::ZBrush {
                    controls::GOZ
                } else {
                    controls::MATERIAL
                },
                egui::Button::new(format!("Send to {}…", target.label())),
            )
            .on_hover_text(match target {
                send::Target::ZBrush => "Send models to ZBrush with GoZ; SubTools from ZBrush update in place",
                send::Target::Painter => "Reload the mesh of the Painter project the models came from, or start a new project",
            })
            .clicked()
            {
                ui.close();
                self.open_send_dialog(target);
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
            .frame(theme::bar(6))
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
                        controls::menu_style(ui.style_mut());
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
                        if controls::button(ui, "Turntable…").clicked() {
                            self.timeline.turntable_open = true;
                            ui.close();
                        }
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
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let fullscreen = self.viewport_fullscreen.is_some();
                        let (icon, fullscreen_hint) = if fullscreen {
                            (Icon::Minimize, "Exit fullscreen (F11)")
                        } else {
                            (Icon::Maximize, "Fullscreen viewport (F11)")
                        };
                        if ui
                            .add(egui::Button::new(icon.symbol()).selected(fullscreen))
                            .on_hover_text(fullscreen_hint)
                            .clicked()
                        {
                            self.toggle_viewport_fullscreen(ctx);
                        }
                        if let Some(job) = &self.preview_job {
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
                        }
                    });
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

pub(crate) fn format_duration(duration: std::time::Duration) -> String {
    let seconds = duration.as_secs_f64().ceil() as u64;
    if seconds >= 3600 {
        format!(
            "{}h {:02}m {:02}s",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else if seconds >= 60 {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

fn render_status(progress: render_job::RenderProgress, backend: &str, cancelling: bool) -> String {
    let elapsed = format_duration(progress.elapsed);
    if cancelling {
        format!("Cancelling render… · {elapsed} elapsed · {backend}")
    } else if progress.samples >= progress.target {
        format!("Finishing render · {elapsed} elapsed · {backend}")
    } else if let (Some(total), Some(remaining)) = (progress.estimated_total, progress.remaining) {
        format!(
            "Rendering · {elapsed} elapsed · ~{} remaining · Est. total ~{} · {backend}",
            format_duration(remaining),
            format_duration(total)
        )
    } else {
        format!("Preparing render · {elapsed} elapsed · Estimating duration… · {backend}")
    }
}

fn progress_color(fraction: f32) -> Color32 {
    let fraction = fraction.clamp(0., 1.);
    let (from, to, t) = if fraction <= 0.5 {
        ([225., 75., 65.], [240., 174., 45.], fraction * 2.)
    } else {
        ([240., 174., 45.], [80., 190., 110.], (fraction - 0.5) * 2.)
    };
    let rgb: [u8; 3] = std::array::from_fn(|i| (from[i] + (to[i] - from[i]) * t).round() as u8);
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn top_level_menus_use_menu_bar_styling_and_open_without_changing_the_scene() {
        for width in [1000., 1440.] {
            let mut app = model_editor::tests::app();
            let before = json!(app.doc);
            let ctx = egui::Context::default();
            BeaverApp::apply_style(&ctx);
            panel_icons::install(&ctx);
            let draw = |app: &mut BeaverApp, events| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 680.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        app.project_bar(ctx);
                        app.viewport_toolbar(ctx);
                    },
                )
            };
            let text = |output: &egui::FullOutput, label: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|s| {
                        if let egui::epaint::Shape::Text(t) = &s.shape
                            && t.galley.text() == label
                        {
                            return Some(egui::Rect::from_min_size(t.pos, t.galley.size()));
                        }
                        None
                    })
                    .unwrap_or_else(|| panic!("Missing {label} at width {width}"))
            };
            let mut frames = Vec::new();
            for _ in 0..12 {
                frames.push(draw(&mut app, vec![]));
            }
            let idle = frames.last().unwrap();
            let framed = |label: &str| {
                let at = text(idle, label).center();
                idle.shapes.iter().any(|s| {
                    matches!(&s.shape,egui::epaint::Shape::Rect(r)
                    if r.rect.contains(at) && r.rect.width()<180. && r.rect.height()<40.
                    && (r.fill.a()>0 || r.stroke.width>0.))
                })
            };
            assert!(
                !idle
                    .shapes
                    .iter()
                    .any(|s| matches!(&s.shape,egui::epaint::Shape::Text(t)
                if t.galley.text()=="Beaver3D"))
            );
            assert!(
                text(idle, "File").left() < 48.,
                "File should start the menu bar"
            );
            assert!(!framed("File"), "File still looks like an action button");
            assert!(
                !framed("Plugins"),
                "Plugins still looks like an action button"
            );
            assert!(
                !idle
                    .shapes
                    .iter()
                    .any(|s| matches!(&s.shape,egui::epaint::Shape::Text(t)
                if t.galley.text()=="Turntable…"))
            );
            assert!(framed("Render"));
            assert!(text(idle, "Render").right() < width);
            let click_frames = std::cell::RefCell::new(Vec::new());
            let click = |app: &mut BeaverApp, at: egui::Pos2| {
                for pressed in [true, false] {
                    let frame = draw(
                        app,
                        vec![
                            egui::Event::PointerMoved(at),
                            egui::Event::PointerButton {
                                pos: at,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: Default::default(),
                            },
                        ],
                    );
                    click_frames.borrow_mut().push(frame);
                }
            };
            click(&mut app, text(idle, "File").center());
            let mut file_frames = frames.clone();
            file_frames.extend(click_frames.borrow_mut().drain(..));
            for _ in 0..12 {
                file_frames.push(draw(
                    &mut app,
                    vec![egui::Event::PointerMoved(egui::pos2(width * 0.5, 600.))],
                ));
            }
            let file = file_frames.last().unwrap();
            for label in [
                "Import scene…",
                "Append model…",
                "Open project…",
                "Save project",
                "Save studio preset…",
            ] {
                let rect = text(file, label);
                assert!(
                    file.shapes.iter().all(
                        |s| !matches!(&s.shape,egui::epaint::Shape::Rect(r)
                    if r.rect.contains_rect(rect.shrink(0.5)) && r.rect.height()<40. && r.rect.width()<300.
                    && (r.fill.a()>0 || r.stroke.width>0.))
                    ),
                    "{label} is still a boxed action button"
                );
                assert!(
                    (rect.left() - text(file, "Import scene…").left()).abs() < 1.,
                    "{label} is not left-aligned"
                );
            }
            if std::env::var_os("BEAVER_UI_QA").is_some() && width == 1440. {
                crate::ui_test_support::export_meshes(
                    &ctx,
                    &file_frames,
                    egui::vec2(width, 680.),
                    "file-menu",
                );
            }
            click(&mut app, egui::pos2(width * 0.5, 600.));
            let closed = draw(&mut app, vec![]);
            click(&mut app, text(&closed, "Plugins").center());
            let plugins = draw(&mut app, vec![]);
            assert!(
                plugins
                    .shapes
                    .iter()
                    .any(|s| matches!(&s.shape,egui::epaint::Shape::Text(t)
                if t.galley.text().contains("MCP Server")))
            );
            click(&mut app, egui::pos2(width * 0.5, 600.));
            let closed = draw(&mut app, vec![]);
            click(
                &mut app,
                text(&closed, panel_icons::Icon::Presets.symbol().text()).center(),
            );
            let view = draw(&mut app, vec![]);
            click(&mut app, text(&view, "Turntable…").center());
            assert!(app.timeline.turntable_open);
            assert_eq!(json!(app.doc), before);
            assert!(!app.unsaved);
        }
    }

    #[test]
    fn fullscreen_button_fills_the_screen_with_the_viewport_and_restores_the_workspace() {
        use panel_icons::Icon;

        for window_was_fullscreen in [false, true] {
            let mut app = model_editor::tests::app();
            let before = json!(app.doc);
            let ctx = egui::Context::default();
            BeaverApp::apply_style(&ctx);
            panel_icons::install(&ctx);
            let size = egui::vec2(1440., 900.);
            let draw = |app: &mut BeaverApp, events| {
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    events,
                    ..Default::default()
                };
                input.viewports.insert(
                    egui::ViewportId::ROOT,
                    egui::ViewportInfo {
                        fullscreen: Some(window_was_fullscreen),
                        ..Default::default()
                    },
                );
                ctx.run(input, |ctx| {
                    app.workspace_chrome(ctx);
                    app.draw_workspace_viewport(ctx);
                })
            };
            // Dock headers put their icon glyph before the title.
            let find = |output: &egui::FullOutput, label: &str| {
                output.shapes.iter().find_map(|s| match &s.shape {
                    egui::epaint::Shape::Text(t) if t.galley.text().ends_with(label) => {
                        Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
                    }
                    _ => None,
                })
            };
            // Click a toolbar icon; returns the window commands it sent.
            let click = |app: &mut BeaverApp, icon: Icon| {
                let at = find(&draw(app, vec![]), icon.symbol().text())
                    .unwrap_or_else(|| panic!("Missing {}", icon.symbol().text()))
                    .center();
                let mut commands = Vec::new();
                for pressed in [true, false] {
                    let mut output = draw(
                        app,
                        vec![
                            egui::Event::PointerMoved(at),
                            egui::Event::PointerButton {
                                pos: at,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: Default::default(),
                            },
                        ],
                    );
                    commands.append(
                        &mut output
                            .viewport_output
                            .remove(&egui::ViewportId::ROOT)
                            .unwrap()
                            .commands,
                    );
                }
                commands
            };
            for _ in 0..3 {
                draw(&mut app, vec![]);
            }
            let workspace = draw(&mut app, vec![]);
            for label in ["File", "Render", "Scene", "Material"] {
                assert!(find(&workspace, label).is_some(), "Missing {label}");
            }
            let toolbar_top = find(&workspace, Icon::Maximize.symbol().text())
                .unwrap()
                .top();

            let commands = click(&mut app, Icon::Maximize);
            assert_eq!(app.viewport_fullscreen, Some(window_was_fullscreen));
            assert_eq!(
                commands.contains(&egui::ViewportCommand::Fullscreen(true)),
                !window_was_fullscreen
            );
            let fullscreen = draw(&mut app, vec![]);
            for label in ["File", "Render", "Scene", "Material"] {
                assert!(find(&fullscreen, label).is_none(), "{label} still shown");
            }
            let exit = find(&fullscreen, Icon::Minimize.symbol().text()).unwrap();
            assert!(
                exit.top() < toolbar_top,
                "The toolbar should move up into the project bar's place"
            );
            assert!(exit.right() < size.x);

            let commands = click(&mut app, Icon::Minimize);
            assert_eq!(app.viewport_fullscreen, None);
            assert_eq!(
                commands.contains(&egui::ViewportCommand::Fullscreen(false)),
                !window_was_fullscreen
            );
            assert!(!commands.contains(&egui::ViewportCommand::Fullscreen(true)));
            let restored = draw(&mut app, vec![]);
            for label in ["File", "Render", "Scene", "Material"] {
                assert!(find(&restored, label).is_some(), "{label} not restored");
            }
            assert_eq!(json!(app.doc), before);
            assert!(!app.unsaved);
        }
    }

    #[test]
    fn status_bar_pause_resume_and_cancel_buttons_control_the_running_job() {
        for width in [600., 1440.] {
            let mut app = model_editor::tests::app();
            let mut request = render_job::tests::request();
            request.samples = render_job::MAX_SAMPLES;
            let job = render_job::RenderJob::start(request, None);
            job.set_paused(true);
            app.output_job = Some(job);
            let ctx = egui::Context::default();
            BeaverApp::apply_style(&ctx);
            let draw = |app: &mut BeaverApp, events| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 600.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| app.status_bar(ctx),
                )
            };
            let button = |output: &egui::FullOutput, label: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                            let center = text.pos + text.galley.size() * 0.5;
                            assert!(shape.clip_rect.contains(center), "{label} is clipped");
                            assert!((0. ..width).contains(&center.x));
                            Some(center)
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("Missing {label} at width {width}"))
            };
            let click = |app: &mut BeaverApp, label: &str| {
                let pos = button(&draw(app, vec![]), label);
                for pressed in [true, false] {
                    draw(
                        app,
                        vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: Default::default(),
                            },
                        ],
                    );
                }
            };
            draw(&mut app, vec![]);
            click(&mut app, "Resume render");
            assert!(!app.output_job.as_ref().unwrap().is_paused());
            click(&mut app, "Pause render");
            assert!(app.output_job.as_ref().unwrap().is_paused());
            click(&mut app, "Cancel render");
            assert!(app.output_cancelling);
            let job = app.output_job.as_ref().unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !job.finished() {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(job.outcome(), Some(render_job::Outcome::Cancelled));
        }
    }

    #[test]
    fn render_progress_status_distinguishes_preparation_finishing_and_cancellation() {
        let mut progress = render_job::RenderProgress {
            samples: 0,
            target: 100,
            elapsed: Duration::from_secs(65),
            estimated_total: None,
            remaining: None,
        };
        assert!(render_status(progress, "GPU", false).contains("Estimating duration…"));
        progress.samples = 25;
        progress.estimated_total = Some(Duration::from_secs(260));
        progress.remaining = Some(Duration::from_secs(195));
        let status = render_status(progress, "GPU", false);
        assert!(status.contains("1m 05s elapsed · ~3m 15s remaining · Est. total ~4m 20s"));
        let status = render_status(progress, "GPU", true);
        assert!(status.starts_with("Cancelling render…"));
        assert!(!status.contains("remaining"));
        progress.samples = 100;
        let status = render_status(progress, "GPU", false);
        assert!(status.starts_with("Finishing render"));
        assert!(!status.contains("remaining"));
        assert_eq!(format_duration(Duration::from_millis(1)), "1s");
        assert_eq!(format_duration(Duration::from_secs(3661)), "1h 01m 01s");
    }

    #[test]
    fn render_progress_worker_outcome_controls_completion_and_mcp_timing() {
        let ctx = egui::Context::default();
        for cancel in [false, true] {
            let mut app = model_editor::tests::app();
            let mut request = render_job::tests::request();
            request.full_render = true;
            if cancel {
                request.samples = render_job::MAX_SAMPLES;
            }
            let job = render_job::RenderJob::start(request, None);
            if cancel {
                job.cancel();
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            while !job.finished() {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            let progress = job.progress();
            app.output_job = Some(job);
            let state = app
                .mcp_application_call("get_application_state", &json!({"section":"status"}), &ctx)
                .unwrap();
            let rendering = &state["status"]["rendering"];
            assert_eq!(rendering["samples"], progress.samples);
            assert_eq!(rendering["target"], progress.target);
            assert_eq!(rendering["elapsedSeconds"], progress.elapsed.as_secs_f64());
            assert_eq!(rendering["progress"], progress.fraction());
            app.poll_render(&ctx);
            assert!(app.output_job.is_none());
            assert_eq!(app.output_completion.is_some(), !cancel);
            assert_eq!(app.status.starts_with("Render complete"), !cancel);
            if cancel {
                assert_eq!(app.status, "Render cancelled.");
            }
        }
    }

    #[test]
    fn render_progress_completion_bar_expires_and_does_not_cover_later_statuses() {
        let mut app = model_editor::tests::app();
        app.status = "Render complete".into();
        app.output_completion = Some((app.status.clone(), Instant::now()));
        let ctx = egui::Context::default();
        let draw = |app: &mut BeaverApp, width| {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 600.),
                    )),
                    ..Default::default()
                },
                |ctx| app.status_bar(ctx),
            );
            output.shapes.iter().any(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => text.galley.job.text == "100%",
                _ => false,
            })
        };
        assert!(draw(&mut app, 1000.));
        assert!(draw(&mut app, 600.));
        app.status = "Importing a new scene".into();
        assert!(!draw(&mut app, 1000.));
        let (message, time) = app.output_completion.as_mut().unwrap();
        app.status = message.clone();
        *time = Instant::now() - Duration::from_secs(6);
        assert!(!draw(&mut app, 1000.));
    }

    #[test]
    fn render_progress_color_moves_smoothly_from_red_through_amber_to_green() {
        assert_eq!(progress_color(0.), Color32::from_rgb(225, 75, 65));
        assert_eq!(progress_color(0.5), Color32::from_rgb(240, 174, 45));
        assert_eq!(progress_color(1.), Color32::from_rgb(80, 190, 110));
        assert_eq!(progress_color(-1.), progress_color(0.));
        assert_eq!(progress_color(2.), progress_color(1.));
        for midpoint in [0.25, 0.75] {
            let a = progress_color(midpoint - 0.001).to_array();
            let b = progress_color(midpoint + 0.001).to_array();
            assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1));
        }
    }
}
