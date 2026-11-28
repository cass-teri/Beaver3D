//! Connects the plugin host to the application: the Plugins menu, panels,
//! per-frame updates, viewport overlays and persistence.

use super::{Host, PluginId, Plugins, RenderCommand, RenderView, Studio, ViewportView};
use crate::{BeaverApp, panel_layout::Panel};
use eframe::egui::{self, RichText};

impl BeaverApp {
    fn with_plugin_host<R>(
        &mut self,
        ctx: &egui::Context,
        call: impl FnOnce(&mut Plugins, &mut Host<'_>) -> R,
    ) -> R {
        let busy = self.import_in_progress();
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
            Some(RenderCommand::Cancel) => {
                if let Some(job) = &self.output_job {
                    job.cancel();
                    self.output_cancelling = true;
                }
            }
            None => {}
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
