use eframe::egui::{self, Button, Color32, Response, Ui, Widget};

pub(crate) const GOZ: Color32 = Color32::from_rgb(163, 127, 104);
pub(crate) const BEAVER: Color32 = Color32::from_rgb(118, 151, 127);
pub(crate) const SCENE: Color32 = Color32::from_rgb(112, 143, 175);
pub(crate) const LIGHTING: Color32 = Color32::from_rgb(163, 150, 107);
pub(crate) const MATERIAL: Color32 = Color32::from_rgb(151, 131, 169);
pub(crate) const OUTPUT: Color32 = Color32::from_rgb(108, 153, 153);
pub(crate) const PLUGIN: Color32 = Color32::from_rgb(150, 140, 112);
pub(crate) const REMOVE: Color32 = Color32::from_rgb(167, 120, 129);
pub(crate) const CANCEL: Color32 = Color32::from_rgb(170, 108, 102);

pub(crate) fn menu_style(style: &mut egui::Style) {
    egui::containers::menu::menu_style(style);
    style.spacing.button_padding = egui::vec2(8., 4.);
    style.spacing.interact_size.y = 24.;
    style.spacing.item_spacing.y = 2.;
}

pub(crate) fn tint(ui: &mut Ui, color: Color32) {
    ui.spacing_mut().button_padding = egui::vec2(8., 5.);
    let visuals = &mut ui.visuals_mut();
    let base = visuals.panel_fill;
    for (state, amount) in [
        (&mut visuals.widgets.inactive, 0.44),
        (&mut visuals.widgets.hovered, 0.58),
        (&mut visuals.widgets.active, 0.69),
        (&mut visuals.widgets.open, 0.58),
    ] {
        let fill = base.lerp_to_gamma(color, amount);
        state.weak_bg_fill = fill;
        state.bg_fill = fill;
    }
    visuals.selection.bg_fill = base.lerp_to_gamma(color, 0.72);
    visuals.selection.stroke.color = Color32::WHITE;
    if egui::containers::menu::is_in_menu(ui) {
        // Keep ordinary menu rows flat. Category colors remain available on
        // hover/selection without repainting every command as a panel button.
        menu_style(ui.style_mut());
    }
}

pub(crate) fn row(ui: &mut Ui, widget: impl Widget) -> Response {
    ui.add_sized([ui.available_width(), ui.spacing().interact_size.y], widget)
}

pub(crate) fn button(ui: &mut Ui, label: impl Into<egui::WidgetText>) -> Response {
    let in_menu = egui::containers::menu::is_in_menu(ui);
    row(
        ui,
        Button::new(label.into())
            .truncate()
            .frame_when_inactive(!in_menu),
    )
}

pub(crate) fn action(ui: &mut Ui, enabled: bool, tone: Color32, button: Button<'_>) -> Response {
    ui.scope(|ui| {
        tint(ui, tone);
        let in_menu = egui::containers::menu::is_in_menu(ui);
        ui.add_enabled(
            enabled,
            button
                .frame_when_inactive(!in_menu)
                .min_size(egui::vec2(
                    ui.available_width(),
                    ui.spacing().interact_size.y,
                ))
                .truncate(),
        )
    })
    .inner
}

pub(crate) fn menu<R>(ui: &mut Ui, label: &str, contents: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let in_menu = egui::containers::menu::is_in_menu(ui);
    let button = Button::new(label)
        .frame_when_inactive(!in_menu)
        .min_size(egui::vec2(
            ui.available_width(),
            ui.spacing().interact_size.y,
        ))
        .truncate();
    let (_, popup) = if in_menu {
        egui::containers::menu::SubMenuButton::from_button(
            button.right_text(egui::containers::menu::SubMenuButton::RIGHT_ARROW),
        )
        .ui(ui, contents)
    } else {
        egui::containers::menu::MenuButton::from_button(button.right_text("▾"))
            .config(egui::containers::menu::MenuConfig::new().style(menu_style))
            .ui(ui, contents)
    };
    popup.map(|response| response.inner)
}

pub(crate) fn slider(ui: &mut Ui, slider: egui::Slider<'_>) -> Response {
    ui.scope(|ui| {
        let value_width = 78.;
        let width = ui.available_width() - value_width - ui.spacing().item_spacing.x;
        ui.spacing_mut().slider_width = width.max(24.);
        ui.spacing_mut().interact_size.x = value_width;
        ui.add(slider)
    })
    .inner
}

pub(crate) fn swatch(ui: &mut Ui, color: &mut [f32; 3]) -> Response {
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.x = ui.available_width();
        ui.color_edit_button_rgb(color)
    })
    .inner
}
