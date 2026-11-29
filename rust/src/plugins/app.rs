//! Connects the plugin host to the application: the Plugins menu, panels,
//! per-frame updates, viewport overlays and persistence.

use super::{Host, PluginId, Plugins, RenderCommand, RenderView, Studio, ViewportView};
use crate::{BeaverApp, panel_layout::Panel};
use eframe::egui::{self, RichText};

// Accept f32 representation rounding while rejecting invalid types and ranges.
fn same_plugin_settings(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => match (a.as_f64(), b.as_f64()) {
            (Some(a), Some(b)) => (a - b).abs() <= 1e-7 * b.abs().max(1.),
            _ => false,
        },
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, value)| b.get(key).is_some_and(|b| same_plugin_settings(value, b)))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_plugin_settings(a, b))
        }
        _ => a == b,
    }
}

impl BeaverApp {
    pub(crate) fn mcp_plugin(
        &mut self,
        action: &str,
        args: &serde_json::Value,
        ctx: &egui::Context,
    ) -> Result<serde_json::Value, String> {
        use super::mcp::application::{fields, string};
        let id = super::PluginId::parse(string(args, "id")?).ok_or("Unknown plugin id.")?;
        if id.as_str() == "mcp_server" {
            return Err("MCP cannot reconfigure or disable its own access controls.".into());
        }
        if matches!(action, "enable" | "disable") {
            self.set_plugin_enabled(ctx, id, action == "enable");
            return Ok(self.plugins.mcp_state());
        }
        self.with_plugin_host(ctx,|plugins,host|{
            let entry=plugins.entries.iter_mut().find(|e|e.id==id).unwrap();
            if action=="configure" {
                let mut settings=entry.plugin.settings();
                let keys=settings.as_object().ok_or("Plugin has no settings object.")?.keys().map(String::as_str).collect::<Vec<_>>();
                fields(&args["values"],&keys)?;
                for(key,value)in args["values"].as_object().unwrap(){settings[key]=value.clone();}
                // Round-trip through the plugin's sanitizer, refusing silent coercion.
                let previous=entry.plugin.settings();entry.plugin.load_settings(&settings);
                if !same_plugin_settings(&entry.plugin.settings(), &settings) {entry.plugin.load_settings(&previous);return Err("Invalid plugin settings; inspect get_application_state plugins for accepted values.".into());}
                plugins.dirty=true;return Ok(entry.plugin.settings());
            }
            if !entry.enabled {return Err("Enable the plugin before running it.".into());}
            entry.plugin.control(action,args,host)
        })
    }

    fn with_plugin_host<R>(
        &mut self,
        ctx: &egui::Context,
        call: impl FnOnce(&mut Plugins, &mut Host<'_>) -> R,
    ) -> R {
        let busy = self.import_in_progress();
        self.preferences.apply_idle_refinement(&mut self.settings);
        let output_size = self.output_size();
        let running = self
            .output_job
            .as_ref()
            .map(|job| (job.samples(), job.backend()));
        let studio = Studio {
            settings: &mut self.settings,
            camera: &mut self.camera,
            light_angle: &mut self.light_angle,
            render: RenderView {
                target_samples: self.output_job.as_ref().map_or(0, |job| job.target),
                paused: self.output_job.as_ref().is_some_and(|job| job.is_paused()),
                running,
                image: self.output_image.as_ref(),
                alpha: self.output_alpha.as_deref(),
                linear: self.output_linear.as_ref(),
                progress: self.output_progress.as_ref(),
                status: &self.status,
                request: self.plugin_render.as_ref(),
                output_size,
            },
        };
        let mut host = Host::new(&mut self.doc, self.selected_model, busy, ctx).with_studio(studio);
        let result = call(&mut self.plugins, &mut host);
        let changes = host.finish();
        if let Some(status) = changes.status {
            self.status = status;
        }
        if changes.scene_changed {
            // Captured motion data refers to the old triangles.
            self.motion_reference = None;
            self.shutter_geometry = None;
        }
        if changes.scene_changed || changes.view_changed {
            self.dirty = true;
            self.unsaved = true;
        }
        match changes.render {
            Some(RenderCommand::Start(request)) => {
                let outcome = self.start_render(ctx, Some(request.overrides));
                if let Err(error) = &outcome {
                    self.status = error.clone();
                }
                self.plugin_render = Some((request.id, outcome));
            }
            Some(RenderCommand::Pause(paused)) => {
                if let Some(job) = &self.output_job {
                    job.set_paused(paused);
                }
            }
            Some(RenderCommand::Cancel) => {
                if let Some(job) = &self.output_job {
                    job.cancel();
                    self.output_cancelling = true;
                }
            }
            None => {}
        }
        for call in changes.application_calls {
            let outcome = self.mcp_application_call(&call.tool, &call.arguments, ctx);
            if let Some(entry) = self
                .plugins
                .entries
                .iter_mut()
                .find(|e| e.id.as_str() == "mcp_server")
            {
                entry.plugin.application_result(&call.tool, &outcome);
            }
            let result = outcome
                .map(|value| super::mcp::tools::text(value.to_string()))
                .unwrap_or_else(super::mcp::tools::error);
            let _ = call.reply.send(result);
        }
        result
    }

    pub(crate) fn update_plugins(&mut self, ctx: &egui::Context) {
        if self.plugins.any_enabled() {
            self.with_plugin_host(ctx, |plugins, host| plugins.update(host));
        }
        // Save settings once a slider drag ends rather than on every frame of it.
        if !ctx.input(|input| input.pointer.any_down())
            && let Some(stored) = self.plugins.take_changes()
        {
            self.remember_preference("plugins", stored);
        }
    }

    pub(crate) fn plugin_panel(&mut self, ui: &mut egui::Ui, id: PluginId) {
        let ctx = ui.ctx().clone();
        let busy = self.import_in_progress();
        if busy {
            ui.label(
                RichText::new("Unavailable while a scene imports.")
                    .small()
                    .weak(),
            );
        }
        ui.add_enabled_ui(!busy, |ui| {
            self.with_plugin_host(&ctx, |plugins, host| plugins.panel(id, ui, host));
        });
    }

    pub(crate) fn draw_plugin_overlays(&mut self, ui: &egui::Ui, rect: egui::Rect) {
        if !self.plugins.any_enabled() {
            return;
        }
        let options = self.output_options();
        let view = ViewportView::new(rect, &self.doc, &self.camera, options.ortho, options.focal);
        let painter = ui.painter().with_clip_rect(rect);
        self.plugins.draw_overlays(&painter, &view);
    }

    pub(crate) fn plugins_menu(&mut self, ui: &mut egui::Ui) {
        ui.set_width(300.);
        let ctx = ui.ctx().clone();
        let ids: Vec<PluginId> = self.plugins.ids().collect();
        for id in ids {
            let manifest = id.manifest();
            let mut enabled = self.plugins.is_enabled(id);
            let label = manifest
                .icon
                .label(ui, manifest.name, ui.visuals().text_color());
            if ui
                .checkbox(&mut enabled, label)
                .on_hover_text(format!("{} {}", manifest.name, manifest.version))
                .changed()
            {
                self.set_plugin_enabled(&ctx, id, enabled);
            }
            ui.label(RichText::new(manifest.description).small().weak());
        }
        ui.separator();
        ui.label(
            RichText::new("An enabled plugin adds its own panel to the docks.")
                .small()
                .weak(),
        );
    }

    pub(super) fn set_plugin_enabled(&mut self, ctx: &egui::Context, id: PluginId, enabled: bool) {
        if !self.with_plugin_host(ctx, |plugins, host| plugins.set_enabled(id, enabled, host)) {
            return;
        }
        let name = id.manifest().name;
        if enabled {
            if self.panel_layout.add_plugin_panels(std::iter::once(id)) {
                self.remember_preference("panelLayout", self.panel_layout.saved());
            }
            self.reveal_panel = Some(Panel::Plugin(id));
            self.status = format!("{name} enabled");
        } else {
            self.status = format!("{name} disabled");
        }
        if let Some(stored) = self.plugins.take_changes() {
            self.remember_preference("plugins", stored);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_editor::tests::app;

    fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn enabled_plugin_panel_renders_in_the_dock() {
        let mut app = app();
        let ctx = egui::Context::default();
        crate::panel_icons::install(&ctx);
        let id = PluginId::parse(super::super::retopology::MANIFEST.id).unwrap();
        let frame = |app: &mut BeaverApp| {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 1200.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    app.update_plugins(ctx);
                    app.panel_docks(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let rect = ui.max_rect();
                        app.draw_plugin_overlays(ui, rect);
                    });
                },
            );
            texts(&output.shapes)
        };
        assert!(
            !frame(&mut app)
                .iter()
                .any(|t| t.contains("Auto Retopology"))
        );
        app.set_plugin_enabled(&ctx, id, true);
        frame(&mut app);
        let shown = frame(&mut app);
        assert!(
            shown.iter().any(|t| t.contains("Auto Retopology")),
            "{shown:?}"
        );
        assert!(shown.iter().any(|t| t == "Retopologize"), "{shown:?}");
        assert!(shown.iter().any(|t| t == "Target quads"), "{shown:?}");
        // The wireframe toggle is there before anything has been rebuilt.
        assert!(shown.iter().any(|t| t == "Show wireframe"), "{shown:?}");
        app.set_plugin_enabled(&ctx, id, false);
        assert!(
            !frame(&mut app)
                .iter()
                .any(|t| t.contains("Auto Retopology"))
        );
    }

    #[test]
    fn auto_uv_panel_renders_and_shows_its_result() {
        let mut app = app();
        let ctx = egui::Context::default();
        crate::panel_icons::install(&ctx);
        let id = PluginId::parse(super::super::auto_uv::MANIFEST.id).unwrap();
        app.set_plugin_enabled(&ctx, id, true);
        let frame = |app: &mut BeaverApp| {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 1200.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    app.update_plugins(ctx);
                    app.panel_docks(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let rect = ui.max_rect();
                        app.draw_plugin_overlays(ui, rect);
                    });
                },
            );
            texts(&output.shapes)
        };
        frame(&mut app);
        let shown = frame(&mut app);
        for label in [
            "Auto UV",
            "Unwrap UVs",
            "Chart angle",
            "Show seams",
            "Per material",
        ] {
            assert!(
                shown.iter().any(|t| t.contains(label)),
                "{label}: {shown:?}"
            );
        }
        assert!(!shown.iter().any(|t| t == "RESULT"), "{shown:?}");
        // Unwrap through MCP's route into the plugin, then the result shows.
        let model = crate::models::all(&app.doc)[0].id;
        app.mcp_plugin(
            "start",
            &serde_json::json!({"id": "auto_uv", "model": model}),
            &ctx,
        )
        .unwrap();
        let started = std::time::Instant::now();
        while app.doc.rebuilt.is_empty() {
            assert!(started.elapsed().as_secs() < 60, "unwrapping timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
            frame(&mut app);
        }
        let shown = frame(&mut app);
        assert!(shown.iter().any(|t| t == "RESULT"), "{shown:?}");
        assert!(shown.iter().any(|t| t == "Export…"), "{shown:?}");
        assert!(app.status.starts_with("Unwrapped"), "{}", app.status);
    }

    #[test]
    fn enabling_a_plugin_adds_and_reveals_its_panel() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = PluginId::parse(super::super::retopology::MANIFEST.id).unwrap();
        assert!(
            !(app.panel_layout.contains(Panel::Plugin(id)) && app.panel_visible(Panel::Plugin(id)))
        );
        app.set_plugin_enabled(&ctx, id, true);
        assert!(app.plugins.is_enabled(id));
        assert!(
            (app.panel_layout.contains(Panel::Plugin(id)) && app.panel_visible(Panel::Plugin(id)))
        );
        assert_eq!(app.reveal_panel, Some(Panel::Plugin(id)));
        app.update_plugins(&ctx);
        app.set_plugin_enabled(&ctx, id, false);
        assert!(!app.plugins.is_enabled(id));
        assert!(
            !(app.panel_layout.contains(Panel::Plugin(id)) && app.panel_visible(Panel::Plugin(id)))
        );
    }
}
