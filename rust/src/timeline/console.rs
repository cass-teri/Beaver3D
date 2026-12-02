//! The animation console: transport, timecode, a zoomable ruler with In/Out
//! markers, and one lane per FBX source with its take clip and keyframes.
use super::*;
use crate::panel_icons::Icon;
use egui::{
    Align2, CornerRadius, FontId, Id, Key, Modifiers, Painter, PointerButton, Pos2, Rect, Sense,
    Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2,
    text::{LayoutJob, TextFormat, TextWrapping},
    vec2,
};

const HEADER_W: f32 = 236.;
const TRANSPORT_H: f32 = 50.;
const RULER_H: f32 = 30.;
const TRACK_H: f32 = 42.;
const CHANNEL_H: f32 = 20.;
const MAX_CHANNELS: usize = 48;

const CONSOLE: Color32 = crate::theme::BACKGROUND;
const STRIP_TOP: Color32 = crate::theme::SURFACE;
const STRIP_BOTTOM: Color32 = crate::theme::SURFACE;
const RULER_TOP: Color32 = crate::theme::SURFACE;
const RULER_BOTTOM: Color32 = crate::theme::BACKGROUND;
const HEADER: Color32 = crate::theme::SURFACE;
const HEADER_SELECTED: Color32 = crate::theme::SELECTED;
const LANE: [Color32; 2] = [crate::theme::BACKGROUND, crate::theme::SURFACE];
const CHANNEL_HEADER: Color32 = crate::theme::SURFACE;
const CHANNEL_LANE: Color32 = crate::theme::BACKGROUND;
const BEZEL: Color32 = crate::theme::WELL;
const LCD: Color32 = crate::theme::WELL;
const BORDER: Color32 = crate::theme::BORDER;
const TEXT: Color32 = crate::theme::TEXT;
const DIM: Color32 = crate::theme::MUTED;
const FAINT: Color32 = crate::theme::FAINT;
const INK: Color32 = Color32::from_rgb(17, 18, 21);
const RANGE: Color32 = Color32::from_rgb(96, 172, 170);
const MUTE: Color32 = Color32::from_rgb(214, 120, 104);
const SOLO: Color32 = Color32::from_rgb(222, 190, 92);
const LIVE: Color32 = Color32::from_rgb(108, 204, 132);
const TRACK_COLORS: [Color32; 6] = [
    Color32::from_rgb(120, 170, 132),
    Color32::from_rgb(110, 152, 198),
    Color32::from_rgb(164, 136, 194),
    Color32::from_rgb(198, 170, 104),
    Color32::from_rgb(194, 134, 104),
    Color32::from_rgb(98, 170, 170),
];
const SPEEDS: [f64; 5] = [0.25, 0.5, 1., 1.5, 2.];

#[derive(Clone, Copy)]
pub(super) struct View {
    /// Playhead frame at the canvas's left edge.
    start: f64,
    /// Pixels per frame.
    scale: f64,
    /// Keep every track in view as the console resizes.
    pub(super) fit: bool,
}

impl Default for View {
    fn default() -> Self {
        Self {
            start: 0.,
            scale: 4.,
            fit: true,
        }
    }
}

impl View {
    fn x(&self, canvas: Rect, frame: f64) -> f32 {
        canvas.left() + ((frame - self.start) * self.scale) as f32
    }
    fn frame(&self, canvas: Rect, x: f32) -> f64 {
        self.start + f64::from(x - canvas.left()) / self.scale
    }
    fn fit_to(&mut self, canvas: Rect, (lo, hi): (f64, f64)) {
        let span = (hi - lo).max(1.);
        let margin = (span * 0.025).max(1.5);
        self.scale = f64::from(canvas.width().max(40.)) / (span + 2. * margin);
        self.start = lo - margin;
    }
    fn zoom(&mut self, canvas: Rect, anchor: f32, factor: f64) {
        let frame = self.frame(canvas, anchor);
        self.scale = (self.scale * factor).clamp(0.01, 160.);
        self.start = frame - f64::from(anchor - canvas.left()) / self.scale;
        self.fit = false;
    }
    fn pan(&mut self, pixels: f32) {
        self.start -= f64::from(pixels) / self.scale;
        self.fit = false;
    }
}

/// A snapshot of one track, taken before drawing so painting never needs the app.
struct Lane {
    procedural: bool,
    name: String,
    color: Color32,
    take: usize,
    takes: Vec<String>,
    /// Take span in playhead frames.
    span: (f64, f64),
    keys: Option<Arc<KeySummary>>,
    muted: bool,
    solo: bool,
    follows: bool,
    expanded: bool,
    busy: bool,
    selected: bool,
}

impl Lane {
    fn channel_rows(&self) -> usize {
        match &self.keys {
            Some(keys) if keys.channels.len() > MAX_CHANNELS => MAX_CHANNELS + 1,
            Some(keys) => keys.channels.len().max(1),
            None => 1,
        }
    }
    fn height(&self) -> f32 {
        TRACK_H
            + if self.expanded {
                self.channel_rows() as f32 * CHANNEL_H
            } else {
                0.
            }
    }
}

enum Action {
    Select(usize),
    Take(usize, usize),
    Mute(usize),
    Solo(usize),
    Expand(usize),
    Scrub(f64),
    Play { reverse: bool },
    Step(i64),
    GoIn,
    GoOut,
    SetIn(i64),
    SetOut(i64),
    Pan(f32),
    Render,
    Turntable,
}

/// Facts about the app the console shows but does not own.
struct Status {
    enabled: bool,
    busy: bool,
    progress: Option<f64>,
    take_range: (f64, f64),
}

impl BeaverApp {
    fn console_lanes(&mut self) -> Vec<Lane> {
        let mut lanes: Vec<_> = (0..self.timeline.tracks.len())
            .map(|i| {
                let (take, _) = self.track_pose(i);
                let keys = self.track_keys(i, take);
                let follows = self.track_follows_playhead(i);
                let clip = &self.doc.animations[i];
                let track = &self.timeline.tracks[i];
                let scale = if i == self.timeline.selected && self.doc.turntable.is_none() {
                    1.
                } else {
                    self.timeline.fps / clip.fps
                };
                let (start, end) = clip.takes[take].range();
                Lane {
                    procedural: false,
                    name: clip.name.clone(),
                    color: TRACK_COLORS[i % TRACK_COLORS.len()],
                    take,
                    takes: clip.takes.iter().map(|t| t.name.clone()).collect(),
                    span: (start * scale, end * scale),
                    keys,
                    muted: track.muted,
                    solo: track.solo,
                    follows,
                    expanded: track.expanded,
                    busy: track.target.is_some() || track.job.is_some(),
                    selected: i == self.timeline.selected,
                }
            })
            .collect();
        if let Some(t) = &self.doc.turntable {
            lanes.push(Lane {
                procedural: true,
                name: "Turntable".into(),
                color: RANGE,
                take: 0,
                takes: vec![
                    if t.mode == turntable::Mode::Model {
                        "Rotate model"
                    } else {
                        "Orbit camera"
                    }
                    .into(),
                ],
                span: (t.start as f64, t.end as f64),
                keys: None,
                muted: false,
                solo: false,
                follows: true,
                expanded: false,
                busy: false,
                selected: self.doc.animations.is_empty(),
            });
        }
        lanes
    }

    pub(crate) fn timeline_bar(&mut self, ctx: &egui::Context) {
        self.turntable_window(ctx);
        if self.doc.animations.is_empty() && self.doc.turntable.is_none() {
            return;
        }
        self.sync_tracks();
        let lanes = self.console_lanes();
        let take_range = self.doc.turntable.as_ref().map_or_else(
            || {
                self.doc.animations[self.timeline.selected].takes
                    [self.track_pose(self.timeline.selected).0]
                    .range()
            },
            |t| (t.start as f64, t.end as f64),
        );
        let status = Status {
            enabled: self.output_job.is_none() && !self.import_in_progress(),
            busy: self.timeline_busy(),
            progress: self
                .output_job
                .as_ref()
                .filter(|_| self.timeline.rendering.is_some())
                .map(|job| f64::from(job.samples()) / f64::from(job.target.max(1))),
            take_range,
        };
        let rows: f32 = lanes.iter().map(Lane::height).sum();
        let mut actions = Vec::new();
        // A fullscreen viewport hides the console; its shortcuts keep working.
        if self.viewport_fullscreen.is_none() {
            egui::TopBottomPanel::bottom("animation-console")
                .resizable(true)
                .show_separator_line(false)
                .min_height(TRANSPORT_H + RULER_H + TRACK_H)
                .default_height((TRANSPORT_H + RULER_H + rows + 8.).clamp(190., 360.))
                .frame(egui::Frame::NONE.fill(CONSOLE))
                .show(ctx, |ui| {
                    console(ui, &mut self.timeline, &lanes, &status, &mut actions);
                });
        }
        if status.enabled && !ctx.wants_keyboard_input() && ctx.memory(|m| m.focused().is_none()) {
            ctx.input_mut(|i| {
                for (modifiers, key, action) in [
                    (Modifiers::SHIFT, Key::Space, Action::Play { reverse: true }),
                    (Modifiers::NONE, Key::Space, Action::Play { reverse: false }),
                    (Modifiers::SHIFT, Key::ArrowLeft, Action::GoIn),
                    (Modifiers::SHIFT, Key::ArrowRight, Action::GoOut),
                    (Modifiers::NONE, Key::ArrowLeft, Action::Step(-1)),
                    (Modifiers::NONE, Key::ArrowRight, Action::Step(1)),
                    (Modifiers::NONE, Key::Home, Action::GoIn),
                    (Modifiers::NONE, Key::End, Action::GoOut),
                ] {
                    if i.consume_key(modifiers, key) {
                        actions.push(action);
                    }
                }
            });
        }
        for action in actions {
            if !status.enabled {
                break;
            }
            self.console_action(ctx, action, status.take_range);
        }
        let timeline = &mut self.timeline;
        let (lo, hi) = frame_bounds(status.take_range);
        timeline.start = timeline.start.clamp(lo, hi);
        timeline.end = timeline.end.clamp(timeline.start, hi);
        timeline.step = timeline.step.max(1);
        if self.timeline.playing || self.timeline_busy() {
            ctx.request_repaint();
        }
    }

    fn console_action(&mut self, ctx: &egui::Context, action: Action, take_range: (f64, f64)) {
        let (lo, hi) = frame_bounds(take_range);
        match action {
            Action::Select(index) => self.select_track(index),
            Action::Take(index, take) => self.set_track_take(index, take),
            Action::Mute(index) => {
                self.timeline.tracks[index].muted ^= true;
                self.refollow();
            }
            Action::Solo(index) => {
                self.timeline.tracks[index].solo ^= true;
                self.refollow();
            }
            Action::Expand(index) => self.timeline.tracks[index].expanded ^= true,
            Action::Scrub(frame) => self.scrub_animation(frame),
            Action::Play { reverse } => self.toggle_playback(reverse),
            Action::Step(frames) => self.step_animation(frames),
            Action::GoIn => self.scrub_animation(self.timeline.start as f64),
            Action::GoOut => self.scrub_animation(self.timeline.end as f64),
            Action::SetIn(frame) => {
                self.timeline.start = frame.clamp(lo, self.timeline.end.clamp(lo, hi));
            }
            Action::SetOut(frame) => {
                self.timeline.end = frame.clamp(self.timeline.start.clamp(lo, hi), hi);
            }
            Action::Pan(pixels) => self.timeline.view.pan(pixels),
            Action::Render => self.begin_animation_render(ctx),
            Action::Turntable => self.timeline.turntable_open = true,
        }
    }

    /// Bring tracks that newly follow the playhead (after mute/solo) to it.
    fn refollow(&mut self) {
        for index in 0..self.timeline.tracks.len() {
            if self.track_follows_playhead(index) {
                self.follow_playhead(index);
            }
        }
    }
}

fn console(
    ui: &mut Ui,
    t: &mut Timeline,
    lanes: &[Lane],
    status: &Status,
    actions: &mut Vec<Action>,
) {
    let full = ui.max_rect();
    ui.expand_to_include_rect(full);
    let bar = Rect::from_min_size(full.min, vec2(full.width(), TRANSPORT_H));
    let column = Rect::from_x_y_ranges(
        full.left() + HEADER_W..=full.right(),
        bar.bottom()..=full.bottom(),
    );
    let ruler = Rect::from_x_y_ranges(column.x_range(), bar.bottom()..=bar.bottom() + RULER_H);
    let lanes_rect = Rect::from_x_y_ranges(full.x_range(), ruler.bottom()..=full.bottom());

    let mut extent = (t.start as f64, t.end as f64);
    for lane in lanes {
        extent = (extent.0.min(lane.span.0), extent.1.max(lane.span.1));
    }
    if t.view.fit {
        t.view.fit_to(column, extent);
    }

    transport(ui, bar, t, lanes, status, actions);

    // Ruler header: zoom controls.
    let corner = Rect::from_x_y_ranges(full.left()..=column.left(), ruler.y_range());
    let painter = ui.painter_at(corner);
    gradient(&painter, corner, RULER_TOP, RULER_BOTTOM);
    painter.hline(corner.x_range(), corner.bottom() - 0.5, line(1., BORDER));
    painter.vline(corner.right() - 0.5, corner.y_range(), line(1., BORDER));
    caps(
        &painter,
        pos2(corner.left() + 14., corner.center().y),
        Align2::LEFT_CENTER,
        "TRACKS",
        9.5,
        FAINT,
    );
    let mut x = corner.right() - 12.;
    for (icon, tip, zoom) in [
        (Icon::ZoomIn, "Zoom in (Ctrl + wheel)", Some(1.5)),
        (Icon::FitWidth, "Fit all tracks", None),
        (Icon::ZoomOut, "Zoom out (Ctrl + wheel)", Some(1. / 1.5)),
    ] {
        let rect = Rect::from_center_size(pos2(x - 11., corner.center().y), vec2(24., 22.));
        x -= 26.;
        if icon_button(ui, rect, icon, tip, t.view.fit && zoom.is_none()).clicked() {
            match zoom {
                Some(factor) => t.view.zoom(column, column.center().x, factor),
                None => t.view.fit = true,
            }
        }
    }

    let ticks = Ticks::new(t.view.scale);
    paint_ruler(ui, ruler, t, &ticks, status);

    // Lanes.
    let mut viewport = lanes_rect;
    ui.scope_builder(UiBuilder::new().max_rect(lanes_rect), |ui| {
        let output = egui::ScrollArea::vertical()
            .id_salt("animation-lanes")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                for (index, lane) in lanes.iter().enumerate() {
                    track_row(ui, column, index, lane, t, &ticks, status, actions);
                }
                let (rest, _) = ui.allocate_exact_size(
                    vec2(
                        lanes_rect.width(),
                        (lanes_rect.height() - lanes.iter().map(Lane::height).sum::<f32>()).max(0.),
                    ),
                    Sense::hover(),
                );
                let painter = ui.painter_at(rest);
                painter.rect_filled(
                    Rect::from_x_y_ranges(rest.left()..=column.left(), rest.y_range()),
                    0,
                    HEADER,
                );
                painter.vline(column.left() - 0.5, rest.y_range(), line(1., BORDER));
                for x in ticks.majors(&t.view, column) {
                    painter.vline(x, rest.y_range(), line(1., Color32::from_white_alpha(5)));
                }
            });
        viewport = output.inner_rect;
    });

    // Ruler and lane interaction: scrub, In/Out handles, zoom and pan.
    let xi = t.view.x(column, t.start as f64);
    let xo = t.view.x(column, t.end as f64);
    let scrub = ui.interact(ruler, Id::new("animation-ruler"), Sense::click_and_drag());
    let handle = |x: f32| Rect::from_center_size(pos2(x, ruler.bottom() - 9.), vec2(12., 18.));
    let in_handle = ui.interact(handle(xi), Id::new("animation-in"), Sense::drag());
    let out_handle = ui.interact(handle(xo), Id::new("animation-out"), Sense::drag());
    let snap = |x: f32, ui: &Ui| {
        let frame = t.view.frame(column, x);
        if ui.input(|i| i.modifiers.alt) {
            frame
        } else {
            frame.round()
        }
    };
    if status.enabled {
        if scrub.is_pointer_button_down_on()
            && ui.input(|i| i.pointer.primary_down())
            && let Some(p) = scrub.interact_pointer_pos()
        {
            actions.push(Action::Scrub(snap(p.x, ui)));
        }
        for (response, set_in) in [(&in_handle, true), (&out_handle, false)] {
            if response.hovered() || response.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            if response.dragged()
                && let Some(p) = response.interact_pointer_pos()
            {
                let frame = t.view.frame(column, p.x).round() as i64;
                actions.push(if set_in {
                    Action::SetIn(frame)
                } else {
                    Action::SetOut(frame)
                });
            }
        }
    }
    let handle_dragged = in_handle.dragged() || out_handle.dragged();
    if status.enabled {
        in_handle.on_hover_text("In point: playback and render start");
        out_handle.on_hover_text("Out point: playback and render end");
    }
    let over_time = Rect::from_x_y_ranges(column.x_range(), ruler.top()..=viewport.bottom());
    if ui.rect_contains_pointer(over_time) {
        let (zoom, pan, pointer) = ui.input(|i| {
            (
                i.zoom_delta(),
                i.smooth_scroll_delta.x,
                i.pointer.hover_pos(),
            )
        });
        if zoom != 1.
            && let Some(p) = pointer
        {
            t.view.zoom(column, p.x, f64::from(zoom));
        }
        if pan != 0. {
            t.view.pan(pan);
        }
    }
    if scrub.dragged_by(PointerButton::Middle) {
        t.view.pan(scrub.drag_delta().x);
    }

    // Overlays: out-of-range shade, render progress, hover guide and playhead.
    let painter = ui.painter_at(over_time);
    let shade = Color32::from_black_alpha(82);
    let below = viewport.top()..=viewport.bottom();
    painter.rect_filled(
        Rect::from_x_y_ranges(column.left()..=xi, below.clone()),
        0,
        shade,
    );
    painter.rect_filled(Rect::from_x_y_ranges(xo..=column.right(), below), 0, shade);
    let hover = ui
        .input(|i| i.pointer.hover_pos())
        .filter(|p| over_time.contains(*p) && !scrub.dragged() && !handle_dragged);
    if let Some(p) = hover {
        let frame = t.view.frame(column, p.x).round();
        let x = t.view.x(column, frame).round() + 0.5;
        painter.vline(
            x,
            ruler.top() + 18.0..=viewport.bottom(),
            line(1., Color32::from_white_alpha(28)),
        );
        painter.text(
            pos2(x + 4., ruler.bottom() - 9.),
            Align2::LEFT_CENTER,
            format!("{frame:.0}"),
            FontId::monospace(9.5),
            DIM,
        );
    }
    let x = t.view.x(column, t.frame);
    if (column.left() - 8.0..=column.right() + 8.).contains(&x) {
        let lines = ruler.top() + 18.0..=viewport.bottom();
        for (width, alpha) in [(9_f32, 14), (5., 28), (2.5, 70)] {
            painter.vline(
                x,
                lines.clone(),
                line(width, ACCENT.gamma_multiply_u8(alpha)),
            );
        }
        painter.vline(x, lines, line(1.25, ACCENT));
        let text = painter.layout_no_wrap(format_frame(t.frame), FontId::monospace(11.), INK);
        let tag =
            Rect::from_center_size(pos2(x, ruler.top() + 10.), vec2(text.size().x + 14., 17.));
        painter.rect_filled(
            tag.translate(vec2(0., 1.)),
            4,
            Color32::from_black_alpha(90),
        );
        painter.rect_filled(tag, 4, ACCENT);
        painter.add(Shape::convex_polygon(
            vec![
                pos2(x - 5., tag.bottom() - 0.5),
                pos2(x + 5., tag.bottom() - 0.5),
                pos2(x, tag.bottom() + 5.),
            ],
            ACCENT,
            Stroke::NONE,
        ));
        painter.galley(tag.center() - text.size() / 2., text, INK);
    }
}

fn transport(
    ui: &mut Ui,
    bar: Rect,
    t: &mut Timeline,
    lanes: &[Lane],
    status: &Status,
    actions: &mut Vec<Action>,
) {
    let painter = ui.painter_at(bar);
    gradient(&painter, bar, STRIP_TOP, STRIP_BOTTOM);
    painter.hline(
        bar.x_range(),
        bar.top() + 0.5,
        line(1., Color32::from_white_alpha(10)),
    );
    painter.hline(bar.x_range(), bar.bottom() - 0.5, line(1., BORDER));
    let mid = bar.center().y;

    // Title block over the track headers.
    Icon::Animation.paint(&painter, pos2(bar.left() + 24., mid), 19., ACCENT);
    caps(
        &painter,
        pos2(bar.left() + 44., mid - 7.),
        Align2::LEFT_CENTER,
        "ANIMATION",
        12.,
        TEXT,
    );
    let tracks = lanes.len();
    let following = lanes.iter().filter(|l| l.follows).count();
    painter.text(
        pos2(bar.left() + 44., mid + 9.),
        Align2::LEFT_CENTER,
        if following == tracks {
            format!("{tracks} track{}", if tracks == 1 { "" } else { "s" })
        } else {
            format!("{following} of {tracks} tracks live")
        },
        FontId::proportional(10.5),
        DIM,
    );

    ui.scope_builder(UiBuilder::new().max_rect(bar), |ui| {
        if !status.enabled {
            ui.disable();
        }
        let enabled = status.enabled;
        // Transport cluster in a recessed bezel, aligned with the time column.
        let sizes = [30., 30., 30., 44., 30., 30.];
        let width: f32 = sizes.iter().sum::<f32>() + 2. * (sizes.len() - 1) as f32;
        let bezel = Rect::from_min_size(
            pos2(bar.left() + HEADER_W + 10., mid - 18.),
            vec2(width + 8., 36.),
        );
        recess(&painter, bezel, 8);
        let mut x = bezel.left() + 4.;
        let forward = t.playing && !t.reverse;
        let backward = t.playing && t.reverse;
        for (glyph, size) in [
            Glyph::Start,
            Glyph::StepBack,
            if backward {
                Glyph::Pause
            } else {
                Glyph::Reverse
            },
            if forward { Glyph::Pause } else { Glyph::Play },
            Glyph::StepForward,
            Glyph::End,
        ]
        .into_iter()
        .zip(sizes)
        {
            let rect = Rect::from_min_size(pos2(x, bezel.top() + 4.), vec2(size, 28.));
            x += size + 2.;
            let (active, primary, tip, action) = match glyph {
                Glyph::Start => (false, false, "Go to In point (Home)", Action::GoIn),
                Glyph::StepBack => (false, false, "Previous frame (←)", Action::Step(-1)),
                Glyph::Reverse => (
                    false,
                    false,
                    "Play backwards (Shift + Space)",
                    Action::Play { reverse: true },
                ),
                Glyph::Play => (false, true, "Play (Space)", Action::Play { reverse: false }),
                Glyph::Pause if size > 40. => {
                    (true, true, "Pause (Space)", Action::Play { reverse: false })
                }
                Glyph::Pause => (
                    true,
                    false,
                    "Pause (Shift + Space)",
                    Action::Play { reverse: true },
                ),
                Glyph::StepForward => (false, false, "Next frame (→)", Action::Step(1)),
                Glyph::End => (false, false, "Go to Out point (End)", Action::GoOut),
            };
            if transport_button(ui, rect, glyph, active, primary, enabled)
                .on_hover_text(tip)
                .clicked()
            {
                actions.push(action);
            }
        }

        // Repeat mode and speed.
        let repeat = Rect::from_min_size(pos2(bezel.right() + 10., mid - 14.), vec2(32., 28.));
        let (icon, tip, next) = match t.repeat {
            Repeat::Once => (
                Icon::RepeatOnce,
                "Play once, then stop at the Out point",
                Repeat::Loop,
            ),
            Repeat::Loop => (
                Icon::Repeat,
                "Loop between the In and Out points",
                Repeat::PingPong,
            ),
            Repeat::PingPong => (
                Icon::PingPong,
                "Ping-pong between the In and Out points",
                Repeat::Once,
            ),
        };
        if icon_button(ui, repeat, icon, tip, t.repeat != Repeat::Once).clicked() {
            t.repeat = next;
        }
        let speed = Rect::from_min_size(pos2(repeat.right() + 4., mid - 14.), vec2(46., 28.));
        let response = chip(
            ui,
            speed,
            &format!("{}×", trim(t.speed)),
            t.speed != 1.,
            "Playback speed",
        );
        egui::Popup::menu(&response).show(|ui| {
            for s in SPEEDS {
                if ui
                    .selectable_label(t.speed == s, format!("{}×", trim(s)))
                    .clicked()
                {
                    t.speed = s;
                }
            }
        });

        // Timecode display.
        let lcd = Rect::from_min_size(pos2(speed.right() + 12., mid - 19.), vec2(226., 38.));
        recess(&painter, lcd, 7);
        let lcd_painter = painter.with_clip_rect(lcd);
        let digits = format_frame(t.frame);
        let ghost: String = digits
            .chars()
            .map(|c| if c.is_ascii_digit() { '8' } else { c })
            .collect();
        let font = FontId::monospace(25.);
        let at = pos2(lcd.left() + 12., lcd.center().y + 1.);
        lcd_painter.text(
            at,
            Align2::LEFT_CENTER,
            ghost,
            font.clone(),
            ACCENT.gamma_multiply_u8(16),
        );
        let shown = lcd_painter.text(at, Align2::LEFT_CENTER, &digits, font, ACCENT);
        let right = shown.right().max(lcd.left() + 82.) + 12.;
        lcd_painter.vline(
            right - 6.,
            lcd.top() + 7.0..=lcd.bottom() - 7.,
            line(1., Color32::from_white_alpha(12)),
        );
        lcd_painter.text(
            pos2(right, lcd.top() + 13.),
            Align2::LEFT_CENTER,
            timecode(t.frame, t.fps),
            FontId::monospace(12.5),
            TEXT,
        );
        caps(
            &lcd_painter,
            pos2(right, lcd.bottom() - 11.),
            Align2::LEFT_CENTER,
            &format!("{} FPS  ·  {}×", trim(t.fps), trim(t.speed)),
            8.5,
            DIM,
        );
        let (led, led_tip) = if status.progress.is_some() {
            (MUTE, "Rendering the sequence")
        } else if status.busy {
            (SOLO, "Evaluating frames")
        } else if t.playing {
            (ACCENT, "Playing")
        } else {
            (LIVE, "Pose is up to date")
        };
        let led_at = pos2(lcd.right() - 11., lcd.top() + 11.);
        painter.circle_filled(led_at, 6., led.gamma_multiply_u8(40));
        painter.circle_filled(led_at, 3.2, led);
        ui.interact(
            Rect::from_center_size(led_at, vec2(14., 14.)),
            Id::new("animation-led"),
            Sense::hover(),
        )
        .on_hover_text(led_tip);

        // Render range, right-aligned.
        range_controls(ui, bar, lcd.right() + 16., t, status, actions);
    });
}

fn range_controls(
    ui: &mut Ui,
    bar: Rect,
    left: f32,
    t: &mut Timeline,
    status: &Status,
    actions: &mut Vec<Action>,
) {
    let mid = bar.center().y;
    let painter = ui.painter_at(bar);
    let (lo, hi) = frame_bounds(status.take_range);
    let can_render = status.enabled && !t.playing && !status.busy;
    // Fields need ~270 px; drop the long button label before the fields.
    const FIELDS: f32 = 270.;
    let wide = bar.right() - 12. - 172. - 72. - FIELDS >= left;
    let width = if wide { 172. } else { 104. };
    let button = Rect::from_min_size(pos2(bar.right() - 12. - width, mid - 15.), vec2(width, 30.));
    let render = render_button(
        ui,
        &painter,
        button,
        if wide {
            "Render sequence…"
        } else {
            "Render…"
        },
        can_render,
    );
    let render = if can_render {
        render.on_hover_text("Render the In–Out range of every live track to an image sequence")
    } else {
        render.on_hover_text("Pause playback to render")
    };
    if render.clicked() && can_render {
        actions.push(Action::Render);
    }
    let exr = Rect::from_min_size(pos2(button.left() - 58., mid - 14.), vec2(48., 28.));
    if chip(
        ui,
        exr,
        "EXR",
        t.exr,
        "Save linear OpenEXR frames instead of PNG",
    )
    .clicked()
    {
        t.exr ^= true;
    }
    let mut x = exr.left() - 14.;
    if x - FIELDS < left {
        // Narrow window: the ruler handles still set In/Out.
        return;
    }
    let (start_max, end_min) = (t.end.clamp(lo, hi), t.start.clamp(lo, hi));
    ui.scope(|ui| {
        // Console-styled numeric fields: dark wells with monospace digits.
        let style = ui.style_mut();
        style.override_font_id = Some(FontId::monospace(12.5));
        for (state, fill) in [
            (&mut style.visuals.widgets.inactive, LCD),
            (
                &mut style.visuals.widgets.hovered,
                Color32::from_rgb(30, 34, 40),
            ),
            (
                &mut style.visuals.widgets.active,
                Color32::from_rgb(34, 38, 46),
            ),
        ] {
            state.weak_bg_fill = fill;
            state.bg_fill = fill;
            state.corner_radius = CornerRadius::same(5);
        }
        style.visuals.widgets.inactive.bg_stroke = line(1., Color32::from_white_alpha(14));
        style.visuals.widgets.inactive.fg_stroke.color = TEXT;
        for (label, width) in [("STEP", 44.), ("OUT", 58.), ("IN", 58.)] {
            let rect = Rect::from_min_size(pos2(x - width, mid - 12.), vec2(width, 24.));
            let response = match label {
                "IN" => ui.put(
                    rect,
                    egui::DragValue::new(&mut t.start)
                        .range(lo..=start_max)
                        .speed(0.25),
                ),
                "OUT" => ui.put(
                    rect,
                    egui::DragValue::new(&mut t.end)
                        .range(end_min..=hi)
                        .speed(0.25),
                ),
                _ => ui.put(
                    rect,
                    egui::DragValue::new(&mut t.step)
                        .range(1..=10_000)
                        .speed(0.1),
                ),
            };
            response.on_hover_text(match label {
                "IN" => "First frame to play and render (drag the ruler's left bracket)",
                "OUT" => "Last frame to play and render (drag the ruler's right bracket)",
                _ => "Render every Nth frame",
            });
            let color = if label == "STEP" { DIM } else { RANGE };
            let tag = caps(
                &painter,
                pos2(rect.left() - 6., mid),
                Align2::RIGHT_CENTER,
                label,
                9.,
                color,
            );
            x = tag.left() - 12.;
        }
    });
}

fn render_button(
    ui: &mut Ui,
    painter: &Painter,
    rect: Rect,
    text: &str,
    enabled: bool,
) -> egui::Response {
    let response = ui.interact(rect, Id::new("animation-render"), Sense::click());
    let hot = enabled && response.hovered();
    let down = hot && response.is_pointer_button_down_on();
    let amount = if !enabled {
        0.12
    } else if down {
        0.62
    } else if hot {
        0.5
    } else {
        0.38
    };
    let fill = BEZEL.lerp_to_gamma(RANGE, amount);
    painter.rect_filled(
        rect.translate(vec2(0., 1.)),
        7,
        Color32::from_black_alpha(80),
    );
    painter.rect(
        rect,
        7,
        fill,
        line(1., RANGE.gamma_multiply(if enabled { 0.9 } else { 0.3 })),
        StrokeKind::Inside,
    );
    painter.hline(
        rect.x_range().shrink(7.),
        rect.top() + 1.5,
        line(1., Color32::from_white_alpha(if enabled { 34 } else { 10 })),
    );
    let ink = if enabled { Color32::WHITE } else { FAINT };
    let galley = painter.layout_no_wrap(text.to_owned(), FontId::proportional(13.), ink);
    let total = 16. + 8. + galley.size().x;
    let x = rect.center().x - total / 2.;
    Icon::Output.paint(painter, pos2(x + 8., rect.center().y), 15., ink);
    painter.galley(
        pos2(x + 24., rect.center().y - galley.size().y / 2.),
        galley,
        ink,
    );
    response
}

fn paint_ruler(ui: &Ui, ruler: Rect, t: &Timeline, ticks: &Ticks, status: &Status) {
    let painter = ui.painter_at(ruler);
    gradient(&painter, ruler, RULER_TOP, RULER_BOTTOM);
    painter.hline(ruler.x_range(), ruler.bottom() - 0.5, line(1., BORDER));
    let view = &t.view;
    let xi = view.x(ruler, t.start as f64);
    let xo = view.x(ruler, t.end as f64);
    // In/Out band and outside shade.
    painter.rect_filled(
        Rect::from_x_y_ranges(ruler.left()..=xi, ruler.y_range()),
        0,
        Color32::from_black_alpha(60),
    );
    painter.rect_filled(
        Rect::from_x_y_ranges(xo..=ruler.right(), ruler.y_range()),
        0,
        Color32::from_black_alpha(60),
    );
    let band = Rect::from_x_y_ranges(xi..=xo, ruler.bottom() - 6.0..=ruler.bottom() - 1.);
    painter.rect_filled(band, 0, RANGE.gamma_multiply_u8(70));
    if let (Some(progress), Some((start, end, _))) = (status.progress, t.rendering) {
        let (a, b) = (view.x(ruler, start as f64), view.x(ruler, end as f64));
        let done = Rect::from_x_y_ranges(
            a..=a + (b - a) * progress.clamp(0., 1.) as f32,
            band.y_range(),
        );
        painter.rect_filled(done, 0, RANGE);
    }
    // Ticks and frame numbers.
    let label_font = FontId::monospace(9.5);
    for (frame, major) in ticks.iter(view, ruler) {
        let x = view.x(ruler, frame as f64).round() + 0.5;
        if major {
            painter.vline(
                x,
                ruler.bottom() - 12.0..=ruler.bottom(),
                line(1., Color32::from_white_alpha(70)),
            );
            painter.text(
                pos2(x + 3., ruler.bottom() - 13.),
                Align2::LEFT_BOTTOM,
                frame,
                label_font.clone(),
                DIM,
            );
        } else {
            painter.vline(
                x,
                ruler.bottom() - 5.0..=ruler.bottom(),
                line(1., Color32::from_white_alpha(30)),
            );
        }
    }
    // In/Out brackets.
    for (x, open) in [(xi, true), (xo, false)] {
        let side = if open { 1. } else { -1. };
        painter.vline(x, ruler.top() + 4.0..=ruler.bottom(), line(1.5, RANGE));
        painter.add(Shape::convex_polygon(
            vec![
                pos2(x, ruler.bottom() - 16.),
                pos2(x + 7. * side, ruler.bottom() - 12.),
                pos2(x + 7. * side, ruler.bottom() - 4.),
                pos2(x, ruler.bottom() - 4.),
            ],
            RANGE,
            Stroke::NONE,
        ));
    }
}

#[allow(clippy::too_many_arguments)]
fn track_row(
    ui: &mut Ui,
    column: Rect,
    index: usize,
    lane: &Lane,
    t: &Timeline,
    ticks: &Ticks,
    status: &Status,
    actions: &mut Vec<Action>,
) {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), TRACK_H), Sense::hover());
    let header = Rect::from_x_y_ranges(row.left()..=column.left(), row.y_range());
    let canvas = Rect::from_x_y_ranges(column.left()..=row.right(), row.y_range());
    let painter = ui.painter_at(row);
    let id = Id::new(("animation-track", index));
    let enabled = status.enabled;

    // Header.
    painter.rect_filled(
        header,
        0,
        if lane.selected {
            HEADER_SELECTED
        } else {
            HEADER
        },
    );
    painter.rect_filled(canvas, 0, LANE[index % 2]);
    for x in ticks.majors(&t.view, column) {
        painter.vline(x, row.y_range(), line(1., Color32::from_white_alpha(5)));
    }
    painter.hline(
        row.x_range(),
        row.top() + 0.5,
        line(1., Color32::from_white_alpha(6)),
    );
    painter.hline(row.x_range(), row.bottom() - 0.5, line(1., BORDER));
    painter.vline(header.right() - 0.5, row.y_range(), line(1., BORDER));
    if lane.procedural {
        painter.text(
            pos2(header.left() + 16., row.center().y - 8.),
            Align2::LEFT_CENTER,
            "Turntable",
            FontId::proportional(13.),
            RANGE,
        );
        painter.text(
            pos2(header.left() + 16., row.center().y + 9.),
            Align2::LEFT_CENTER,
            &lane.takes[0],
            FontId::proportional(11.),
            DIM,
        );
        if ui
            .interact(header, id.with("setup"), Sense::click())
            .on_hover_text("Edit turntable")
            .clicked()
        {
            actions.push(Action::Turntable);
        }
        let clip = clip_rect(
            &t.view,
            column,
            lane.span,
            row.top() + 6. ..=row.bottom() - 6.,
        );
        paint_clip(&painter.with_clip_rect(canvas), clip, lane, None, t, column);
        let response = ui.interact(canvas, id.with("scrub"), Sense::click_and_drag());
        if enabled
            && response.is_pointer_button_down_on()
            && let Some(p) = response.interact_pointer_pos()
        {
            actions.push(Action::Scrub(t.view.frame(column, p.x).round()));
        }
        return;
    }
    if lane.selected {
        painter.rect_filled(
            Rect::from_min_size(header.min, vec2(3., TRACK_H)),
            0,
            ACCENT,
        );
    }
    let select = ui.interact(header, id.with("select"), Sense::click());
    if enabled && select.clicked() && !lane.selected {
        actions.push(Action::Select(index));
    }
    if !lane.selected {
        select
            .on_hover_text("Make this the primary track: it sets the frame rate and render range");
    }
    let mid = row.center().y;
    let chevron = Rect::from_center_size(pos2(header.left() + 16., mid), vec2(18., 18.));
    let toggle = ui.interact(chevron, id.with("expand"), Sense::click());
    let tone = if toggle.hovered() { TEXT } else { DIM };
    let c = chevron.center();
    painter.add(Shape::convex_polygon(
        if lane.expanded {
            vec![
                pos2(c.x - 4., c.y - 2.),
                pos2(c.x + 4., c.y - 2.),
                pos2(c.x, c.y + 3.),
            ]
        } else {
            vec![
                pos2(c.x - 2., c.y - 4.),
                pos2(c.x + 3., c.y),
                pos2(c.x - 2., c.y + 4.),
            ]
        },
        tone,
        Stroke::NONE,
    ));
    if toggle.on_hover_text("Show keyframes per channel").clicked() {
        actions.push(Action::Expand(index));
    }
    let swatch = Rect::from_min_size(
        pos2(header.left() + 28., row.top() + 9.),
        vec2(4., TRACK_H - 18.),
    );
    painter.rect_filled(
        swatch,
        2,
        if lane.follows {
            lane.color
        } else {
            lane.color.gamma_multiply(0.35)
        },
    );
    let text_left = header.left() + 40.;
    let buttons_left = header.right() - 54.;
    fit_text(
        &painter,
        pos2(text_left, row.top() + 13.),
        Align2::LEFT_CENTER,
        &lane.name,
        FontId::proportional(13.),
        if lane.follows { TEXT } else { DIM },
        buttons_left - text_left - 6.,
    );
    let take_text = lane.takes.get(lane.take).cloned().unwrap_or_default();
    let take_rect = Rect::from_min_size(
        pos2(text_left - 2., row.top() + 22.),
        vec2(buttons_left - text_left - 4., 16.),
    );
    let take = ui.interact(take_rect, id.with("take"), Sense::click());
    if take.hovered() {
        painter.rect_filled(take_rect, 3, Color32::from_white_alpha(8));
    }
    let tone = if take.hovered() { TEXT } else { DIM };
    let shown = fit_text(
        &painter,
        pos2(text_left, take_rect.center().y),
        Align2::LEFT_CENTER,
        &take_text,
        FontId::proportional(11.),
        tone,
        take_rect.width() - 16.,
    );
    let c = pos2(shown.right() + 7., take_rect.center().y + 0.5);
    painter.add(Shape::convex_polygon(
        vec![
            pos2(c.x - 3., c.y - 1.5),
            pos2(c.x + 3., c.y - 1.5),
            pos2(c.x, c.y + 2.),
        ],
        tone,
        Stroke::NONE,
    ));
    let take = take.on_hover_text("Choose this track's take");
    if enabled {
        take_menu(egui::Popup::menu(&take), index, lane, actions);
    }
    for (letter, on, color, offset, tip, action) in [
        (
            "M",
            lane.muted,
            MUTE,
            50.,
            "Mute: hold this track's pose",
            Action::Mute(index),
        ),
        (
            "S",
            lane.solo,
            SOLO,
            26.,
            "Solo: only soloed tracks follow the playhead",
            Action::Solo(index),
        ),
    ] {
        let rect = Rect::from_min_size(pos2(header.right() - offset, mid - 10.), vec2(21., 20.));
        let response = ui.interact(rect, id.with(letter), Sense::click());
        let fill = if on {
            color
        } else if response.hovered() {
            Color32::from_rgb(44, 48, 56)
        } else {
            Color32::from_rgb(31, 34, 40)
        };
        painter.rect(
            rect,
            4,
            fill,
            line(
                1.,
                if on {
                    color
                } else {
                    Color32::from_white_alpha(16)
                },
            ),
            StrokeKind::Inside,
        );
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            letter,
            FontId::monospace(11.),
            if on { INK } else { DIM },
        );
        if response.on_hover_text(tip).clicked() && enabled {
            actions.push(action);
        }
    }

    // Lane: clip, keys, scrub.
    let lane_response = ui.interact(canvas, id.with("lane"), Sense::click_and_drag());
    let lane_painter = painter.with_clip_rect(canvas.intersect(painter.clip_rect()));
    let clip = clip_rect(
        &t.view,
        column,
        lane.span,
        row.top() + 6.0..=row.bottom() - 6.,
    );
    paint_clip(
        &lane_painter,
        clip,
        lane,
        lane.keys.as_ref().map(|k| k.keys.as_slice()),
        t,
        column,
    );
    if enabled {
        if lane_response.is_pointer_button_down_on()
            && ui.input(|i| i.pointer.primary_down())
            && let Some(p) = lane_response.interact_pointer_pos()
        {
            let frame = t.view.frame(column, p.x);
            actions.push(Action::Scrub(if ui.input(|i| i.modifiers.alt) {
                frame
            } else {
                frame.round()
            }));
        }
        take_menu(
            egui::Popup::context_menu(&lane_response),
            index,
            lane,
            actions,
        );
    }
    if lane_response.dragged_by(PointerButton::Middle) {
        actions.push(Action::Pan(lane_response.drag_delta().x));
    }
    if lane_response.hovered()
        && let Some(p) = lane_response.hover_pos()
        && clip.contains(p)
    {
        let keys = lane.keys.as_ref().map_or("reading keys…".to_owned(), |k| {
            format!("{} keys", k.keys.len())
        });
        lane_response.on_hover_text_at_pointer(format!(
            "{}\n{}  ·  frames {}–{}  ·  {keys}\nRight-click for takes, mute and solo",
            lane.name,
            lane.takes[lane.take],
            trim(lane.span.0),
            trim(lane.span.1),
        ));
    }

    if lane.expanded {
        channel_rows(ui, column, lane, t, ticks);
    }
}

fn take_menu(popup: egui::Popup<'_>, index: usize, lane: &Lane, actions: &mut Vec<Action>) {
    popup.show(|ui| {
        ui.set_min_width(180.);
        ui.label(egui::RichText::new("TAKE").small().weak());
        for (take, name) in lane.takes.iter().enumerate() {
            if ui.selectable_label(take == lane.take, name).clicked() {
                actions.push(Action::Take(index, take));
            }
        }
        ui.separator();
        if ui.selectable_label(lane.muted, "Mute").clicked() {
            actions.push(Action::Mute(index));
        }
        if ui.selectable_label(lane.solo, "Solo").clicked() {
            actions.push(Action::Solo(index));
        }
        if !lane.selected && ui.button("Make primary track").clicked() {
            actions.push(Action::Select(index));
        }
    });
}

fn channel_rows(ui: &mut Ui, column: Rect, lane: &Lane, t: &Timeline, ticks: &Ticks) {
    let rows: Vec<(String, Option<&[f64]>)> = match &lane.keys {
        None => vec![("Reading keys…".into(), None)],
        Some(keys) if keys.channels.is_empty() => vec![("No keyframes in this take".into(), None)],
        Some(keys) => {
            let mut rows: Vec<_> = keys
                .channels
                .iter()
                .take(MAX_CHANNELS)
                .map(|c| (c.name.clone(), Some(c.keys.as_slice())))
                .collect();
            if keys.channels.len() > MAX_CHANNELS {
                rows.push((
                    format!("+ {} more channels", keys.channels.len() - MAX_CHANNELS),
                    None,
                ));
            }
            rows
        }
    };
    for (name, keys) in rows {
        let (row, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), CHANNEL_H), Sense::hover());
        let header = Rect::from_x_y_ranges(row.left()..=column.left(), row.y_range());
        let canvas = Rect::from_x_y_ranges(column.left()..=row.right(), row.y_range());
        let painter = ui.painter_at(row);
        painter.rect_filled(header, 0, CHANNEL_HEADER);
        painter.rect_filled(canvas, 0, CHANNEL_LANE);
        for x in ticks.majors(&t.view, column) {
            painter.vline(x, row.y_range(), line(1., Color32::from_white_alpha(4)));
        }
        painter.hline(
            row.x_range(),
            row.bottom() - 0.5,
            line(1., Color32::from_black_alpha(70)),
        );
        painter.vline(header.right() - 0.5, row.y_range(), line(1., BORDER));
        painter.vline(
            header.left() + 30.,
            row.y_range(),
            line(1., lane.color.gamma_multiply(0.35)),
        );
        let y = row.center().y;
        if keys.is_some() {
            diamond(
                &painter,
                pos2(header.left() + 44., y),
                3.,
                lane.color,
                Stroke::NONE,
            );
        }
        fit_text(
            &painter,
            pos2(header.left() + 54., y),
            Align2::LEFT_CENTER,
            &name,
            FontId::proportional(11.),
            if keys.is_some() { DIM } else { FAINT },
            header.width() - 62.,
        );
        if let Some(keys) = keys {
            let painter = painter.with_clip_rect(canvas.intersect(painter.clip_rect()));
            let xs = key_xs(keys, t, column);
            if let (Some(first), Some(last)) = (xs.first(), xs.last()) {
                painter.hline(*first..=*last, y, line(2., lane.color.gamma_multiply(0.18)));
            }
            let fill = lane.color.lerp_to_gamma(Color32::WHITE, 0.25);
            for x in xs {
                diamond(
                    &painter,
                    pos2(x, y),
                    3.4,
                    fill,
                    line(1., Color32::from_black_alpha(140)),
                );
            }
        }
    }
}

fn clip_rect(
    view: &View,
    column: Rect,
    (start, end): (f64, f64),
    y: std::ops::RangeInclusive<f32>,
) -> Rect {
    let x0 = view.x(column, start);
    let x1 = view.x(column, end).max(x0 + 4.);
    Rect::from_x_y_ranges(x0..=x1, y)
}

fn paint_clip(
    painter: &Painter,
    clip: Rect,
    lane: &Lane,
    keys: Option<&[f64]>,
    t: &Timeline,
    column: Rect,
) {
    let base = if lane.follows {
        lane.color
    } else {
        lane.color.lerp_to_gamma(Color32::from_gray(96), 0.65)
    };
    let body = CONSOLE.lerp_to_gamma(base, 0.3);
    painter.rect_filled(
        clip.translate(vec2(0., 2.)),
        6,
        Color32::from_black_alpha(70),
    );
    painter.rect_filled(clip, 6, body);
    let strip = Rect::from_min_max(clip.min, pos2(clip.right(), clip.top() + 14.));
    painter.rect_filled(
        strip,
        CornerRadius {
            nw: 6,
            ne: 6,
            sw: 0,
            se: 0,
        },
        base,
    );
    painter.hline(
        strip.x_range().shrink(3.),
        strip.top() + 1.,
        line(1., Color32::from_white_alpha(40)),
    );
    let edge = if lane.selected {
        line(1.25, base.lerp_to_gamma(Color32::WHITE, 0.55))
    } else {
        line(1., base.gamma_multiply(0.75))
    };
    painter.rect_stroke(clip, 6, edge, StrokeKind::Inside);
    let strip_painter =
        painter.with_clip_rect(strip.shrink2(vec2(5., 0.)).intersect(painter.clip_rect()));
    let title = format!(
        "{}  ·  {}–{}",
        lane.takes[lane.take],
        trim(lane.span.0),
        trim(lane.span.1)
    );
    strip_painter.text(
        pos2(strip.left() + 7., strip.center().y + 0.5),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(10.),
        INK,
    );

    // Keys on a baseline through the body.
    let y = (strip.bottom() + clip.bottom()) / 2.;
    painter.hline(
        clip.x_range().shrink(4.),
        y,
        line(1., base.gamma_multiply(0.3)),
    );
    if let Some(keys) = keys {
        let xs = key_xs(keys, t, column);
        let dense = xs.windows(2).any(|w| w[1] - w[0] < 5.);
        let fill = base.lerp_to_gamma(Color32::WHITE, 0.45);
        for x in xs {
            if dense {
                painter.vline(x, y - 4.0..=y + 4., line(1., fill));
            } else {
                diamond(
                    painter,
                    pos2(x, y),
                    4.,
                    fill,
                    line(1., body.gamma_multiply(0.6)),
                );
            }
        }
    }
    if lane.muted || !lane.follows {
        let hatch = painter.with_clip_rect(clip.shrink(1.).intersect(painter.clip_rect()));
        let mut x = clip.left() - clip.height();
        while x < clip.right() {
            hatch.line_segment(
                [pos2(x, clip.bottom()), pos2(x + clip.height(), clip.top())],
                line(1., Color32::from_white_alpha(12)),
            );
            x += 7.;
        }
    }
    if lane.busy {
        painter.circle_filled(
            pos2(clip.right() - 8., strip.center().y),
            2.5,
            INK.gamma_multiply(0.7),
        );
    }
}

/// Key positions in screen space, at most one per pixel column.
fn key_xs(keys: &[f64], t: &Timeline, column: Rect) -> Vec<f32> {
    let mut xs: Vec<f32> = Vec::new();
    for seconds in keys {
        let x = t.view.x(column, seconds * t.fps).round() + 0.5;
        if x < column.left() - 6. || x > column.right() + 6. {
            continue;
        }
        if xs.last() != Some(&x) {
            xs.push(x);
        }
    }
    xs
}

fn line(width: f32, color: Color32) -> Stroke {
    Stroke::new(width, color)
}

fn diamond(painter: &Painter, at: Pos2, r: f32, fill: Color32, stroke: Stroke) {
    painter.add(Shape::convex_polygon(
        vec![
            pos2(at.x, at.y - r),
            pos2(at.x + r, at.y),
            pos2(at.x, at.y + r),
            pos2(at.x - r, at.y),
        ],
        fill,
        stroke,
    ));
}

/// Ruler spacing: labelled majors at least ~64 px apart, minors between.
struct Ticks {
    major: i64,
    minor: i64,
}

impl Ticks {
    fn new(scale: f64) -> Self {
        let mut major = 1_i64;
        'search: for decade in [1_i64, 10, 100, 1_000, 10_000, 100_000, 1_000_000] {
            for m in [1, 2, 5] {
                major = m * decade;
                if major as f64 * scale >= 64. {
                    break 'search;
                }
            }
        }
        let minor = [major / 10, major / 5, major / 2]
            .into_iter()
            .find(|&m| m > 0 && major % m == 0 && m as f64 * scale >= 7.)
            .unwrap_or(major);
        Self { major, minor }
    }
    fn iter(&self, view: &View, rect: Rect) -> impl Iterator<Item = (i64, bool)> + use<> {
        let first = (view.frame(rect, rect.left()) / self.minor as f64).floor() as i64;
        let last = (view.frame(rect, rect.right()) / self.minor as f64).ceil() as i64;
        let (minor, major) = (self.minor, self.major);
        (first..=last.min(first + 4000)).map(move |k| (k * minor, (k * minor) % major == 0))
    }
    fn majors(&self, view: &View, rect: Rect) -> Vec<f32> {
        self.iter(view, rect)
            .filter(|(_, major)| *major)
            .map(|(frame, _)| view.x(rect, frame as f64).round() + 0.5)
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Glyph {
    Start,
    StepBack,
    Reverse,
    Play,
    Pause,
    StepForward,
    End,
}

fn transport_button(
    ui: &mut Ui,
    rect: Rect,
    glyph: Glyph,
    active: bool,
    primary: bool,
    enabled: bool,
) -> egui::Response {
    let response = ui.interact(
        rect,
        ui.id().with(("transport", rect.left() as i32)),
        Sense::click(),
    );
    let painter = ui.painter();
    let hot = enabled && response.hovered();
    let down = hot && response.is_pointer_button_down_on();
    let (fill, ink) = if active {
        (
            if hot {
                ACCENT.lerp_to_gamma(Color32::WHITE, 0.12)
            } else {
                ACCENT
            },
            INK,
        )
    } else if primary {
        let amount = if down {
            0.5
        } else if hot {
            0.38
        } else {
            0.26
        };
        (
            BEZEL.lerp_to_gamma(ACCENT, amount),
            if enabled {
                ACCENT.lerp_to_gamma(Color32::WHITE, 0.35)
            } else {
                FAINT
            },
        )
    } else {
        let alpha = if down {
            26
        } else if hot {
            15
        } else {
            0
        };
        (
            Color32::from_white_alpha(alpha),
            if !enabled {
                FAINT
            } else if hot {
                Color32::WHITE
            } else {
                TEXT
            },
        )
    };
    painter.rect_filled(rect, 5, fill);
    if active {
        painter.rect_filled(
            rect.translate(vec2(0., -0.5))
                .shrink2(vec2(3., 0.))
                .with_max_y(rect.top() + 1.5),
            1,
            Color32::from_white_alpha(60),
        );
    }
    paint_glyph(painter, rect.center(), glyph, ink);
    response
}

fn paint_glyph(painter: &Painter, c: Pos2, glyph: Glyph, color: Color32) {
    let tri = |tip: f32, base: f32, h: f32| {
        Shape::convex_polygon(
            vec![pos2(base, c.y - h), pos2(tip, c.y), pos2(base, c.y + h)],
            color,
            Stroke::NONE,
        )
    };
    let bar = |x: f32, h: f32, w: f32| Rect::from_center_size(pos2(x, c.y), vec2(w, 2. * h));
    match glyph {
        Glyph::Play => {
            painter.add(tri(c.x + 6.5, c.x - 4.5, 7.));
        }
        Glyph::Reverse => {
            painter.add(tri(c.x - 5.5, c.x + 4.5, 6.));
        }
        Glyph::Pause => {
            painter.rect_filled(bar(c.x - 3.5, 6.5, 3.5), 1, color);
            painter.rect_filled(bar(c.x + 3.5, 6.5, 3.5), 1, color);
        }
        Glyph::StepForward => {
            painter.rect_filled(bar(c.x - 4., 5.5, 2.), 0.5, color);
            painter.add(tri(c.x + 5., c.x - 1.5, 5.5));
        }
        Glyph::StepBack => {
            painter.rect_filled(bar(c.x + 4., 5.5, 2.), 0.5, color);
            painter.add(tri(c.x - 5., c.x + 1.5, 5.5));
        }
        Glyph::Start => {
            painter.rect_filled(bar(c.x - 6., 5.5, 2.), 0.5, color);
            painter.add(tri(c.x - 4.5, c.x + 1., 5.));
            painter.add(tri(c.x + 0.5, c.x + 6., 5.));
        }
        Glyph::End => {
            painter.rect_filled(bar(c.x + 6., 5.5, 2.), 0.5, color);
            painter.add(tri(c.x + 4.5, c.x - 1., 5.));
            painter.add(tri(c.x - 0.5, c.x - 6., 5.));
        }
    }
}

fn icon_button(ui: &mut Ui, rect: Rect, icon: Icon, tip: &str, on: bool) -> egui::Response {
    let response = ui.interact(
        rect,
        ui.id()
            .with(("console-icon", rect.left() as i32, rect.top() as i32)),
        Sense::click(),
    );
    let painter = ui.painter();
    let hot = ui.is_enabled() && response.hovered();
    if hot {
        painter.rect_filled(rect, 5, Color32::from_white_alpha(14));
    }
    let tint = if !ui.is_enabled() {
        FAINT
    } else if on {
        ACCENT
    } else if hot {
        Color32::WHITE
    } else {
        DIM
    };
    icon.paint(painter, rect.center(), 16., tint);
    response.on_hover_text(tip)
}

fn chip(ui: &mut Ui, rect: Rect, text: &str, on: bool, tip: &str) -> egui::Response {
    let response = ui.interact(
        rect,
        ui.id()
            .with(("console-chip", text.len(), rect.left() as i32)),
        Sense::click(),
    );
    let painter = ui.painter();
    let hot = ui.is_enabled() && response.hovered();
    let fill = if on {
        BEZEL.lerp_to_gamma(RANGE, if hot { 0.42 } else { 0.3 })
    } else if hot {
        Color32::from_rgb(44, 48, 56)
    } else {
        Color32::from_rgb(31, 34, 40)
    };
    painter.rect(
        rect,
        6,
        fill,
        line(
            1.,
            if on {
                RANGE
            } else {
                Color32::from_white_alpha(16)
            },
        ),
        StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::monospace(11.5),
        if !ui.is_enabled() {
            FAINT
        } else if on {
            TEXT
        } else {
            DIM
        },
    );
    response.on_hover_text(tip)
}

/// A recessed panel: dark well with an inner shadow and a lit lower edge.
fn recess(painter: &Painter, rect: Rect, radius: u8) {
    painter.rect_filled(rect, radius, if radius > 7 { BEZEL } else { LCD });
    painter.rect_stroke(
        rect,
        radius,
        line(1., Color32::from_black_alpha(160)),
        StrokeKind::Inside,
    );
    painter.hline(
        rect.x_range().shrink(f32::from(radius)),
        rect.bottom() + 0.5,
        line(1., Color32::from_white_alpha(14)),
    );
    painter.hline(
        rect.x_range().shrink(f32::from(radius)),
        rect.top() + 1.5,
        line(1., Color32::from_black_alpha(90)),
    );
}

fn gradient(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

fn caps(
    painter: &Painter,
    pos: Pos2,
    anchor: Align2,
    text: &str,
    size: f32,
    color: Color32,
) -> Rect {
    let mut job = LayoutJob::default();
    job.append(
        text,
        0.,
        TextFormat {
            font_id: FontId::proportional(size),
            color,
            extra_letter_spacing: size * 0.14,
            ..Default::default()
        },
    );
    let galley = painter.layout_job(job);
    let rect = anchor.anchor_size(pos, galley.size());
    painter.galley(rect.min, galley, color);
    rect
}

fn fit_text(
    painter: &Painter,
    pos: Pos2,
    anchor: Align2,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
) -> Rect {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(width.max(8.));
    let galley = painter.layout_job(job);
    let rect = anchor.anchor_size(pos, galley.size());
    painter.galley(rect.min, galley, color);
    rect
}

/// Whole-frame In/Out limits inside a take's span.
fn frame_bounds((start, end): (f64, f64)) -> (i64, i64) {
    let lo = start.ceil() as i64;
    (lo, (end.floor() as i64).max(lo))
}

/// Whole frames show without decimals; fractional rates keep two.
fn trim(value: f64) -> String {
    if (value - value.round()).abs() < 1e-6 {
        format!("{value:.0}")
    } else {
        format!("{value:.2}").trim_end_matches('0').to_owned()
    }
}

fn format_frame(frame: f64) -> String {
    let frame = (frame + 1e-6).floor() as i64;
    if frame < 0 {
        format!("-{:03}", -frame)
    } else {
        format!("{frame:04}")
    }
}

/// SMPTE-style non-drop timecode at the nearest whole frame rate.
fn timecode(frame: f64, fps: f64) -> String {
    let rate = fps.round().max(1.) as i64;
    let frame = (frame + 1e-6).floor() as i64;
    let sign = if frame < 0 { "-" } else { "" };
    let (seconds, frames) = (frame.abs() / rate, frame.abs() % rate);
    format!(
        "{sign}{:02}:{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        frames
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readouts_and_ruler_spacing() {
        assert_eq!(format_frame(24.), "0024");
        assert_eq!(format_frame(11.9999999), "0012");
        assert_eq!(format_frame(-3.), "-003");
        assert_eq!(timecode(24. * 61. + 5., 24.), "00:01:01:05");
        assert_eq!(timecode(-1., 30.), "-00:00:00:01");
        assert_eq!(trim(23.976), "23.98");
        assert_eq!(trim(24.), "24");
        let ticks = Ticks::new(4.);
        assert_eq!((ticks.major, ticks.minor), (20, 2));
        let ticks = Ticks::new(0.05);
        assert_eq!((ticks.major, ticks.minor), (2000, 200));
        let view = View {
            start: -0.5,
            scale: 4.,
            fit: false,
        };
        let rect = Rect::from_min_size(pos2(100., 0.), vec2(400., 30.));
        assert_eq!(view.x(rect, view.frame(rect, 260.)), 260.);
        let mut view = view;
        view.zoom(rect, 300., 2.);
        assert!(
            (view.frame(rect, 300.)
                - View {
                    start: -0.5,
                    scale: 4.,
                    fit: false
                }
                .frame(rect, 300.))
            .abs()
                < 1e-9
        );
    }
}
