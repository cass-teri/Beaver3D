//! Turntable authoring, styled to match the animation console.
use super::*;
use crate::panel_icons::Icon;
use eframe::egui::{
    self, Align2, Color32, FontId, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};

use crate::theme::{BACKGROUND as BG, BORDER, MUTED, SURFACE, TEXT, WELL};
const ACCENT: Color32 = Color32::from_rgb(114, 187, 181);

#[derive(Clone, Copy)]
enum Action {
    Apply,
    Remove,
    Close,
}

impl Controls {
    fn from_app(app: &BeaverApp, groups: &[models::Model]) -> Self {
        let track = app.doc.turntable.as_ref();
        let animated = !app.doc.animations.is_empty();
        Self {
            mode: track.map_or(Mode::Model, |t| t.mode),
            model: track
                .map(|t| t.model)
                .or(app.selected_model)
                .or_else(|| groups.first().map(|m| m.id))
                .unwrap_or(0),
            axis: track.map_or(1, |t| t.axis),
            degrees: track.map_or(360., |t| t.degrees),
            start: track.map_or(if animated { app.timeline.start } else { 0 }, |t| t.start),
            end: track.map_or(if animated { app.timeline.end } else { 119 }, |t| t.end),
            fps: track.map_or(
                if app.timeline.fps > 0. {
                    app.timeline.fps
                } else {
                    24.
                },
                |t| t.fps,
            ),
            error: None,
        }
    }

    fn values(&self) -> Value {
        json!({"mode":self.mode,"model":self.model,"axis":(["x","y","z"][self.axis]),
            "degrees":self.degrees,"start":self.start,"end":self.end,"fps":self.fps})
    }

    fn frame_count(&self) -> u64 {
        self.end.saturating_sub(self.start).max(0) as u64 + 1
    }
}

impl BeaverApp {
    pub(crate) fn turntable_window(&mut self, ctx: &egui::Context) {
        if !self.timeline.turntable_open {
            return;
        }
        self.sync_tracks();
        let groups = models::all(&self.doc);
        let mut draft = self
            .timeline
            .turntable_draft
            .take()
            .unwrap_or_else(|| Controls::from_app(self, &groups));
        let active = self.doc.turntable.is_some();
        let enabled = self.output_job.is_none() && !self.import_in_progress();
        let mut action = None;
        let screen = ctx.content_rect();
        let width = 504_f32.min((screen.width() - 32.).max(280.));
        egui::Window::new("Turntable")
            .id(egui::Id::new("turntable-setup"))
            .title_bar(false)
            .resizable(false)
            .collapsible(false)
            .default_size(vec2(width, 656.))
            .default_pos(screen.center() - vec2((width + 2.) * 0.5, 328.))
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(BG)
                    .stroke(Stroke::new(1_f32, BORDER))
                    .corner_radius(12)
                    .inner_margin(0),
            )
            .show(ctx, |ui| {
                ui.set_width(width);
                style(ui);
                header(ui, active, &mut action);
                egui::ScrollArea::vertical()
                    .max_height((screen.height() - 190.).clamp(180., 490.))
                    .show(ui, |ui| {
                        egui::Frame::NONE.inner_margin(20).show(ui, |ui| {
                            ui.set_min_width(width - 40.);
                            ui.add_enabled_ui(enabled, |ui| {
                                mode_cards(ui, &mut draft.mode);
                                ui.add_space(8.);
                                caption(ui, "SUBJECT");
                                let name = groups
                                    .iter()
                                    .find(|m| m.id == draft.model)
                                    .map_or("Choose a model", |m| m.name.as_str());
                                egui::ComboBox::from_id_salt("turntable-subject")
                                    .width(ui.available_width())
                                    .wrap_mode(egui::TextWrapMode::Truncate)
                                    .height(220.)
                                    .selected_text(RichText::new(name).color(TEXT))
                                    .show_ui(ui, |ui| {
                                        ui.set_max_width(width - 60.);
                                        for model in &groups {
                                            ui.add(
                                                egui::Button::selectable(
                                                    draft.model == model.id,
                                                    &model.name,
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(&model.name)
                                            .clicked()
                                            .then(|| draft.model = model.id);
                                        }
                                    })
                                    .response
                                    .on_hover_text(name);
                                if groups.is_empty() {
                                    ui.label(
                                        RichText::new("Import a model to create a turntable.")
                                            .color(MUTED)
                                            .size(12.),
                                    );
                                }
                                section(ui, "ROTATION");
                                rotation_fields(ui, &mut draft);
                                section(ui, "TIMING");
                                timing_fields(ui, &mut draft);
                            });
                            ui.add_space(8.);
                            summary(ui, &draft);
                            if let Some(error) = &draft.error {
                                ui.add_space(8.);
                                ui.label(
                                    RichText::new(error)
                                        .color(crate::controls::CANCEL)
                                        .size(12.),
                                );
                            }
                            if !enabled {
                                ui.label(
                                    RichText::new(
                                        "Controls are available when the current job finishes.",
                                    )
                                    .color(MUTED)
                                    .size(12.),
                                );
                            }
                        });
                    });
                footer(
                    ui,
                    active,
                    enabled && groups.iter().any(|m| m.id == draft.model),
                    &mut action,
                );
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            action = Some(Action::Close);
        }
        match action {
            Some(Action::Close) => self.timeline.turntable_open = false,
            Some(action @ (Action::Apply | Action::Remove)) => {
                let values = if matches!(action, Action::Remove) {
                    json!({"enabled":false})
                } else {
                    draft.values()
                };
                match self.configure_turntable(&values) {
                    Ok(_) => self.timeline.turntable_open = false,
                    Err(error) => {
                        self.status = error.clone();
                        draft.error = Some(error);
                    }
                }
            }
            None => {}
        }
        self.timeline.turntable_draft = self.timeline.turntable_open.then_some(draft);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_test_support::export_meshes;
    use egui::{Event, Pos2, RawInput, Rect};

    fn draw(
        app: &mut BeaverApp,
        ctx: &egui::Context,
        size: egui::Vec2,
        events: Vec<Event>,
    ) -> egui::FullOutput {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ctx| app.turntable_window(ctx),
        )
    }

    fn text_rect(output: &egui::FullOutput, label: &str) -> Rect {
        output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == label => {
                    Some(Rect::from_min_size(t.pos, t.galley.size()))
                }
                _ => None,
            })
            .unwrap_or_else(|| {
                panic!(
                    "Missing {label}; labels: {:?}",
                    output
                        .shapes
                        .iter()
                        .filter_map(|s| if let egui::epaint::Shape::Text(t) = &s.shape {
                            Some(t.galley.text())
                        } else {
                            None
                        })
                        .collect::<Vec<_>>()
                )
            })
    }

    fn click(app: &mut BeaverApp, ctx: &egui::Context, size: egui::Vec2, at: Pos2) {
        for pressed in [true, false] {
            draw(
                app,
                ctx,
                size,
                vec![
                    Event::PointerMoved(at),
                    Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
    }

    #[test]
    fn turntable_dialog_layout_and_actions_fit_the_app_style() {
        for size in [vec2(1440., 900.), vec2(1000., 680.)] {
            let mut app = crate::model_editor::tests::app();
            models::rename(&mut app.doc, 0, &"Long subject name ".repeat(20));
            app.timeline.turntable_open = true;
            let ctx = egui::Context::default();
            BeaverApp::apply_style(&ctx);
            crate::panel_icons::install(&ctx);
            let mut frames = Vec::new();
            for _ in 0..3 {
                frames.push(draw(&mut app, &ctx, size, vec![]));
            }
            let output = frames.last().unwrap();
            if std::env::var_os("BEAVER_TURNTABLE_UI_QA").is_some() {
                export_meshes(&ctx, &frames, size, "layout");
            }
            for label in [
                "Turntable",
                "Rotate model",
                "Orbit camera",
                "Keep the camera fixed",
                "Move around the subject",
                "SUBJECT",
                "ROTATION",
                "TIMING",
                "FIRST FRAME",
                "LAST FRAME",
                "FRAME RATE",
                "120 frames  ·  5.00 seconds",
                "Create turntable",
                "Cancel",
            ] {
                let rect = text_rect(output, label);
                assert!(
                    Rect::from_min_size(Pos2::ZERO, size).contains_rect(rect),
                    "{label} outside screen: {rect:?}"
                );
                let shape = output.shapes.iter().find(|s| matches!(&s.shape,egui::epaint::Shape::Text(t) if t.galley.text()==label)).unwrap();
                assert!(
                    shape.clip_rect.contains_rect(rect.shrink(0.5)),
                    "{label} clipped: {rect:?}, clip {:?}",
                    shape.clip_rect
                );
            }
            assert!(
                text_rect(output, "Cancel").right() < text_rect(output, "Create turntable").left()
            );
            assert!(
                text_rect(output, "FIRST FRAME").right() < text_rect(output, "LAST FRAME").left()
            );
            for shape in &output.shapes {
                if let egui::epaint::Shape::Rect(rect) = &shape.shape
                    && rect.fill == SURFACE
                    && rect.rect.width() > 400.
                    && rect.rect.height() < 100.
                {
                    assert!(
                        shape.clip_rect.contains_rect(rect.rect.shrink(0.5)),
                        "Card clipped: {:?}",
                        rect.rect
                    );
                }
            }
            if std::env::var_os("BEAVER_TURNTABLE_UI_QA").is_some() && size.x == 1440. {
                export_meshes(&ctx, &frames, size, "model");
            }
            click(
                &mut app,
                &ctx,
                size,
                text_rect(output, "Orbit camera").center(),
            );
            assert!(app.timeline.turntable_draft.as_ref().unwrap().mode == Mode::Camera);
            let camera = draw(&mut app, &ctx, size, vec![]);
            text_rect(&camera, "Y · Horizontal orbit");
            if std::env::var_os("BEAVER_TURNTABLE_UI_QA").is_some() && size.x == 1440. {
                frames.push(camera.clone());
                export_meshes(&ctx, &frames, size, "camera");
            }
            click(
                &mut app,
                &ctx,
                size,
                text_rect(&camera, "Create turntable").center(),
            );
            assert!(!app.timeline.turntable_open);
            assert!(app.doc.turntable.as_ref().unwrap().mode == Mode::Camera);
            app.timeline.turntable_open = true;
            draw(&mut app, &ctx, size, vec![]);
            let active = draw(&mut app, &ctx, size, vec![]);
            text_rect(&active, "Apply changes");
            click(&mut app, &ctx, size, text_rect(&active, "Remove").center());
            assert!(app.doc.turntable.is_none());
            assert!(!app.timeline.turntable_open);
            app.timeline.turntable_open = true;
            draw(&mut app, &ctx, size, vec![]);
            let output = draw(&mut app, &ctx, size, vec![]);
            click(&mut app, &ctx, size, text_rect(&output, "Cancel").center());
            assert!(app.doc.turntable.is_none());
            assert!(!app.timeline.turntable_open);
        }
    }
}

fn style(ui: &mut Ui) {
    ui.spacing_mut().item_spacing = vec2(8., 6.);
    ui.spacing_mut().button_padding = vec2(12., 7.);
    ui.spacing_mut().interact_size.y = 32.;
    let visuals = ui.visuals_mut();
    visuals.override_text_color = Some(TEXT);
    visuals.selection.bg_fill = Color32::from_rgb(41, 74, 75);
    visuals.selection.stroke = Stroke::new(1_f32, ACCENT);
    for (state, fill) in [
        (&mut visuals.widgets.inactive, WELL),
        (&mut visuals.widgets.hovered, Color32::from_rgb(43, 48, 55)),
        (&mut visuals.widgets.active, Color32::from_rgb(47, 64, 68)),
        (&mut visuals.widgets.open, SURFACE),
    ] {
        state.weak_bg_fill = fill;
        state.bg_fill = fill;
        state.bg_stroke = Stroke::new(1_f32, BORDER);
        state.corner_radius = egui::CornerRadius::same(6);
    }
}

fn caption(ui: &mut Ui, label: &str) {
    ui.label(RichText::new(label).size(10.).strong().color(MUTED));
}

fn section(ui: &mut Ui, label: &str) {
    ui.add_space(8.);
    ui.horizontal(|ui| {
        caption(ui, label);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.), Sense::hover());
        ui.painter()
            .hline(rect.x_range(), rect.center().y, Stroke::new(1_f32, BORDER));
    });
}

fn header(ui: &mut Ui, active: bool, action: &mut Option<Action>) {
    egui::Frame::NONE
        .fill(SURFACE)
        .corner_radius(egui::CornerRadius {
            nw: 12,
            ne: 12,
            sw: 0,
            se: 0,
        })
        .inner_margin(egui::Margin::symmetric(20, 14))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(38., 38.), Sense::hover());
                ui.painter()
                    .rect_filled(rect, 9, Color32::from_rgb(36, 58, 61));
                Icon::Repeat.paint(ui.painter(), rect.center(), 23., ACCENT);
                ui.add_space(4.);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.;
                    ui.label(RichText::new("Turntable").size(21.).strong());
                    ui.label(
                        RichText::new(if active {
                            "Edit your model turnaround"
                        } else {
                            "Create a model turnaround"
                        })
                        .size(12.)
                        .color(MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_sized(
                            [28., 28.],
                            egui::Button::new(RichText::new("×").size(21.).color(MUTED))
                                .frame(false),
                        )
                        .on_hover_text("Close (Esc)")
                        .clicked()
                    {
                        *action = Some(Action::Close);
                    }
                });
            });
        });
}

fn mode_cards(ui: &mut Ui, mode: &mut Mode) {
    ui.columns(2, |columns| {
        for (ui, (value, icon, title, detail)) in columns.iter_mut().zip([
            (
                Mode::Model,
                Icon::Asset,
                "Rotate model",
                "Keep the camera fixed",
            ),
            (
                Mode::Camera,
                Icon::Camera,
                "Orbit camera",
                "Move around the subject",
            ),
        ]) {
            let (rect, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), 64.), Sense::click());
            if response.clicked() {
                *mode = value;
            }
            let selected = *mode == value;
            let fill = if selected {
                Color32::from_rgb(34, 54, 57)
            } else if response.hovered() {
                SURFACE
            } else {
                BG
            };
            ui.painter().rect(
                rect,
                8,
                fill,
                Stroke::new(1_f32, if selected { ACCENT } else { BORDER }),
                StrokeKind::Inside,
            );
            let p = ui.painter().with_clip_rect(rect.shrink(8.));
            icon.paint(
                &p,
                pos2(rect.left() + 22., rect.top() + 21.),
                19.,
                if selected { ACCENT } else { MUTED },
            );
            p.text(
                pos2(rect.left() + 39., rect.top() + 21.),
                Align2::LEFT_CENTER,
                title,
                FontId::proportional(13.),
                TEXT,
            );
            p.text(
                pos2(rect.left() + 14., rect.top() + 46.),
                Align2::LEFT_CENTER,
                detail,
                FontId::proportional(11.5),
                MUTED,
            );
            if selected {
                p.circle_filled(pos2(rect.right() - 14., rect.top() + 14.), 2.5, ACCENT);
            }
        }
    });
}

fn rotation_fields(ui: &mut Ui, draft: &mut Controls) {
    ui.horizontal(|ui| {
        ui.add_sized([88., 32.], egui::Label::new("Axis"));
        if draft.mode == Mode::Model {
            let width = (ui.available_width() - 16.) / 3.;
            for (axis, label) in ["X", "Y", "Z"].into_iter().enumerate() {
                if ui
                    .add_sized([width, 32.], segmented(draft.axis == axis, label))
                    .clicked()
                {
                    draft.axis = axis;
                }
            }
        } else {
            ui.label(RichText::new("Y · Horizontal orbit").color(MUTED));
        }
    });
    ui.horizontal(|ui| {
        ui.add_sized([88., 32.], egui::Label::new("Sweep"));
        let mut magnitude = draft.degrees.abs();
        let reverse = draft.degrees.is_sign_negative();
        if ui
            .add_sized(
                [104., 32.],
                egui::DragValue::new(&mut magnitude)
                    .range(0. ..=36000.)
                    .speed(1.)
                    .suffix("°"),
            )
            .changed()
        {
            draft.degrees = if reverse { -magnitude } else { magnitude };
        }
        for degrees in [180., 360.] {
            if ui
                .add_sized([60., 32.], egui::Button::new(format!("{degrees:.0}°")))
                .clicked()
            {
                draft.degrees = if reverse { -degrees } else { degrees };
            }
        }
    });
    ui.horizontal(|ui| {
        ui.add_sized([88., 32.], egui::Label::new("Direction"));
        let reverse = draft.degrees.is_sign_negative();
        let width = (ui.available_width() - 8.) / 2.;
        for (is_reverse, label) in [(false, "Forward"), (true, "Reverse")] {
            if ui
                .add_sized([width, 32.], segmented(reverse == is_reverse, label))
                .clicked()
            {
                draft.degrees = if is_reverse {
                    -draft.degrees.abs()
                } else {
                    draft.degrees.abs()
                };
            }
        }
    });
}

fn segmented(selected: bool, label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).color(if selected { TEXT } else { MUTED }))
        .fill(if selected {
            Color32::from_rgb(38, 67, 69)
        } else {
            WELL
        })
        .stroke(Stroke::new(
            1_f32,
            if selected {
                ACCENT.gamma_multiply(0.65)
            } else {
                BORDER
            },
        ))
}

fn timing_fields(ui: &mut Ui, draft: &mut Controls) {
    ui.columns(3, |columns| {
        caption(&mut columns[0], "FIRST FRAME");
        let width = columns[0].available_width();
        columns[0].add_sized(
            [width, 32.],
            egui::DragValue::new(&mut draft.start)
                .range(-1_000_000_000..=draft.end)
                .speed(1.),
        );
        caption(&mut columns[1], "LAST FRAME");
        let width = columns[1].available_width();
        columns[1].add_sized(
            [width, 32.],
            egui::DragValue::new(&mut draft.end)
                .range(draft.start..=draft.start.saturating_add(999_999).min(1_000_000_000))
                .speed(1.),
        );
        caption(&mut columns[2], "FRAME RATE");
        let width = columns[2].available_width();
        columns[2].add_sized(
            [width, 32.],
            egui::DragValue::new(&mut draft.fps)
                .range(0.1..=240.)
                .speed(1.)
                .suffix(" fps"),
        );
    });
}

fn summary(ui: &mut Ui, draft: &Controls) {
    egui::Frame::NONE
        .fill(SURFACE)
        .corner_radius(8)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(42., 42.), Sense::hover());
                let center = rect.center();
                ui.painter()
                    .circle_stroke(center, 18., Stroke::new(2_f32, BORDER));
                let sweep = draft
                    .degrees
                    .to_radians()
                    .clamp(-std::f64::consts::TAU, std::f64::consts::TAU);
                let points: Vec<_> = (0..=48)
                    .map(|i| {
                        let a = sweep * (i as f64 / 48.) - std::f64::consts::FRAC_PI_2;
                        center + vec2(a.cos() as f32, a.sin() as f32) * 18.
                    })
                    .collect();
                ui.painter()
                    .add(egui::Shape::line(points, Stroke::new(2_f32, ACCENT)));
                ui.painter().text(
                    center,
                    Align2::CENTER_CENTER,
                    format!("{:.0}°", draft.degrees.abs()),
                    FontId::proportional(10.),
                    TEXT,
                );
                ui.add_space(4.);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.;
                    ui.label(
                        RichText::new(format!(
                            "{} frames  ·  {:.2} seconds",
                            draft.frame_count(),
                            draft.frame_count() as f64 / draft.fps
                        ))
                        .size(15.)
                        .strong(),
                    );
                    let full_turn =
                        draft.degrees.abs() > 0. && (draft.degrees.abs() % 360.).abs() < 1e-6;
                    ui.label(
                        RichText::new(if full_turn {
                            "Seamless loop · no repeated closing frame"
                        } else {
                            "Closing frame omitted"
                        })
                        .size(11.5)
                        .color(MUTED),
                    );
                });
            });
        });
}

fn footer(ui: &mut Ui, active: bool, enabled: bool, action: &mut Option<Action>) {
    ui.separator();
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(20, 14))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if active
                    && ui
                        .add_enabled(
                            enabled,
                            egui::Button::new(
                                RichText::new("Remove").color(crate::controls::REMOVE),
                            )
                            .frame(false),
                        )
                        .on_hover_text(
                            "Remove the turntable and restore the captured pose or camera",
                        )
                        .clicked()
                {
                    *action = Some(Action::Remove);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            enabled,
                            egui::Button::new(
                                RichText::new(if active {
                                    "Apply changes"
                                } else {
                                    "Create turntable"
                                })
                                .strong()
                                .color(WELL),
                            )
                            .fill(ACCENT)
                            .min_size(vec2(146., 34.)),
                        )
                        .clicked()
                    {
                        *action = Some(Action::Apply);
                    }
                    if ui
                        .add_sized([76., 34.], egui::Button::new("Cancel"))
                        .clicked()
                    {
                        *action = Some(Action::Close);
                    }
                });
            });
        });
}
