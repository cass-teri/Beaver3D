//! Shared neutral surfaces and control states for the desktop workspace.
//! Existing panel and action palettes are applied on top of these surfaces.
use eframe::egui::{self, Color32, CornerRadius, FontId, Margin, RichText, Stroke, Ui};

pub(crate) const BACKGROUND: Color32 = Color32::from_rgb(26, 28, 33);
pub(crate) const SURFACE: Color32 = Color32::from_rgb(33, 36, 42);
pub(crate) const WELL: Color32 = Color32::from_rgb(19, 21, 25);
pub(crate) const BORDER: Color32 = Color32::from_rgb(56, 61, 69);
pub(crate) const TEXT: Color32 = Color32::from_rgb(222, 226, 233);
pub(crate) const MUTED: Color32 = Color32::from_rgb(146, 154, 168);
pub(crate) const FAINT: Color32 = Color32::from_rgb(102, 111, 125);
pub(crate) const HOVER: Color32 = Color32::from_rgb(43, 48, 55);
pub(crate) const SELECTED: Color32 = Color32::from_rgb(51, 58, 67);
pub(crate) const SUCCESS: Color32 = Color32::from_rgb(130, 190, 140);
pub(crate) const ERROR: Color32 = Color32::from_rgb(220, 120, 110);

pub(crate) fn widget_visuals(visuals: &mut egui::Visuals) {
    visuals.selection.bg_fill = SELECTED;
    visuals.selection.stroke = Stroke::new(1_f32, TEXT);
    for (state, fill, border) in [
        (&mut visuals.widgets.noninteractive, BACKGROUND, BORDER),
        (&mut visuals.widgets.inactive, WELL, BORDER),
        (&mut visuals.widgets.hovered, HOVER, MUTED),
        (&mut visuals.widgets.active, SELECTED, MUTED),
        (&mut visuals.widgets.open, SURFACE, MUTED),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1_f32, border);
        state.fg_stroke = Stroke::new(1_f32, TEXT);
        state.corner_radius = CornerRadius::same(6);
        state.expansion = 0.;
    }
}

pub(crate) fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut style = (*ctx.style()).clone();
    let mut visuals = egui::Visuals::dark();
    widget_visuals(&mut visuals);
    visuals.selection.bg_fill = Color32::from_rgb(82, 62, 43);
    visuals.selection.stroke = Stroke::new(1_f32, crate::ACCENT);
    visuals.widgets.active.bg_fill = Color32::from_rgb(112, 78, 44);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(59, 62, 69);
    visuals.panel_fill = BACKGROUND;
    visuals.window_fill = BACKGROUND;
    visuals.window_stroke = Stroke::new(1_f32, BORDER);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.extreme_bg_color = WELL;
    visuals.text_edit_bg_color = Some(WELL);
    visuals.faint_bg_color = SURFACE;
    visuals.code_bg_color = WELL;
    visuals.weak_text_color = Some(MUTED);
    visuals.warn_fg_color = crate::ACCENT;
    visuals.error_fg_color = ERROR;
    visuals.collapsing_header_frame = true;
    visuals.indent_has_left_vline = true;
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(8., 8.);
    style.spacing.button_padding = egui::vec2(12., 6.);
    style.spacing.interact_size.y = 26.;
    style.spacing.window_margin = Margin::same(14);
    style.spacing.menu_margin = Margin::same(8);
    style
        .text_styles
        .insert(egui::TextStyle::Heading, FontId::proportional(18.));
    style
        .text_styles
        .insert(egui::TextStyle::Body, FontId::proportional(13.));
    style
        .text_styles
        .insert(egui::TextStyle::Button, FontId::proportional(13.));
    style
        .text_styles
        .insert(egui::TextStyle::Small, FontId::proportional(11.));
    ctx.set_style_of(egui::Theme::Dark, style);
}

pub(crate) fn card() -> egui::Frame {
    egui::Frame::NONE
        .fill(SURFACE)
        .stroke(Stroke::new(1_f32, BORDER))
        .corner_radius(8)
        .inner_margin(8)
}

pub(crate) fn bar(vertical_margin: i8) -> egui::Frame {
    egui::Frame::NONE
        .fill(SURFACE)
        .inner_margin(Margin::symmetric(12, vertical_margin))
}

pub(crate) fn section(ui: &mut Ui, title: &str) {
    let label = RichText::new(title).size(10.).strong().color(MUTED);
    if ui.layout().main_dir().is_vertical() {
        ui.horizontal(|ui| {
            ui.label(label);
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.), egui::Sense::hover());
            ui.painter()
                .hline(rect.x_range(), rect.center().y, Stroke::new(1_f32, BORDER));
        });
    } else {
        ui.label(label);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BeaverApp, panel_icons, panel_layout::Panel, ui_test_support::export_meshes};
    use serde_json::json;

    fn draw(app: &mut BeaverApp, ctx: &egui::Context, size: egui::Vec2) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
            |ctx| {
                app.workspace_chrome(ctx);
                app.draw_workspace_viewport(ctx);
            },
        )
    }

    #[test]
    fn workspace_surfaces_preserve_category_colors_scene_and_layout() {
        for size in [egui::vec2(1000., 680.), egui::vec2(1440., 900.)] {
            let mut app = crate::model_editor::tests::app();
            app.status = "Ready".into();
            let ctx = egui::Context::default();
            panel_icons::install(&ctx);
            BeaverApp::apply_style(&ctx);
            let before = json!(app.doc);
            let settings = app.settings.clone();
            let camera = json!(app.camera);
            let mut frames = Vec::new();
            for _ in 0..12 {
                frames.push(draw(&mut app, &ctx, size));
            }
            assert_eq!(json!(app.doc), before);
            assert_eq!(app.settings, settings);
            assert_eq!(json!(app.camera), camera);
            assert!(!app.unsaved);
            for label in [
                "File",
                "Plugins",
                "Render",
                "Scene",
                "Material",
            ] {
                let shape = frames.last().unwrap().shapes.iter().find(|s| matches!(&s.shape,egui::epaint::Shape::Text(t) if t.galley.text().ends_with(label)))
                    .unwrap_or_else(|| panic!("Missing {label}"));
                if let egui::epaint::Shape::Text(t) = &shape.shape {
                    let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                    assert!(
                        shape.clip_rect.contains_rect(rect.shrink(0.5)),
                        "Clipped {label}: {rect:?}"
                    );
                }
            }
            assert_eq!(ctx.style().visuals.panel_fill, BACKGROUND);
            assert_eq!(ctx.style().visuals.faint_bg_color, SURFACE);
            // Preserve visible category color on real controls, including the
            // blue Scene and purple Material panels, rather than gray fills.
            let rectangles: Vec<_> = frames
                .last()
                .unwrap()
                .shapes
                .iter()
                .filter_map(|shape| {
                    if let egui::epaint::Shape::Rect(rect) = &shape.shape {
                        Some(rect)
                    } else {
                        None
                    }
                })
                .collect();
            assert!(
                rectangles.iter().any(|r| r.rect.left() < 250.
                    && r.rect.width() > 100.
                    && i16::from(r.fill.b()) > i16::from(r.fill.r()) + 20),
                "Scene colors missing"
            );
            assert!(
                rectangles.iter().any(|r| r.rect.left() > size.x - 320.
                    && r.rect.width() > 100.
                    && i16::from(r.fill.r()) > i16::from(r.fill.g()) + 8
                    && i16::from(r.fill.b()) > i16::from(r.fill.r()) + 5),
                "Material colors missing"
            );
            if std::env::var_os("BEAVER_UI_QA").is_some() {
                export_meshes(&ctx, &frames, size, &format!("workspace-{}", size.x as u32));
            }
            app.reveal_panel = Some(Panel::Output);
            for _ in 0..3 {
                frames.push(draw(&mut app, &ctx, size));
            }
            if std::env::var_os("BEAVER_UI_QA").is_some() && size.x == 1440. {
                export_meshes(&ctx, &frames, size, "workspace-output");
            }
        }
    }
}
