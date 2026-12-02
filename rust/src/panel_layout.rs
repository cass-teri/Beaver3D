use super::*;
use panel_icons::Icon;
use plugins::PluginId;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Panel {
    Asset,
    Scene,
    Project,
    Camera,
    Lighting,
    Material,
    Renderer,
    Output,
    SequenceExport,
    Presets,
    /// Shown only while the plugin is enabled.
    Plugin(PluginId),
}

const PLUGIN_PREFIX: &str = "plugin:";

/// Panels persist as strings: built-ins by snake_case name, plugins as
/// `plugin:<id>`. Layouts saved before plugins existed load unchanged.
impl Panel {
    fn key(self) -> String {
        match self {
            Self::Asset => "asset".into(),
            Self::Scene => "scene".into(),
            Self::Project => "project".into(),
            Self::Camera => "camera".into(),
            Self::Lighting => "lighting".into(),
            Self::Material => "material".into(),
            Self::Renderer => "renderer".into(),
            Self::Output => "output".into(),
            Self::SequenceExport => "sequence_export".into(),
            Self::Presets => "presets".into(),
            Self::Plugin(id) => format!("{PLUGIN_PREFIX}{}", id.as_str()),
        }
    }

    fn parse(key: &str) -> Option<Self> {
        if let Some(id) = key.strip_prefix(PLUGIN_PREFIX) {
            return PluginId::parse(id).map(Self::Plugin);
        }
        Self::ALL.into_iter().find(|panel| panel.key() == key)
    }
}

impl serde::Serialize for Panel {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.key())
    }
}

impl<'de> serde::Deserialize<'de> for Panel {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let key = String::deserialize(deserializer)?;
        Self::parse(&key).ok_or_else(|| serde::de::Error::custom(format!("unknown panel {key}")))
    }
}

/// Drop panels this build does not know, such as removed plugins.
fn known_panels<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<Panel>, D::Error> {
    let keys = <Vec<String> as serde::Deserialize>::deserialize(deserializer)?;
    Ok(keys.iter().filter_map(|key| Panel::parse(key)).collect())
}

impl Panel {
    const ALL: [Self; 10] = [
        Self::Project,
        Self::Asset,
        Self::Scene,
        Self::Camera,
        Self::Lighting,
        Self::Material,
        Self::Renderer,
        Self::Output,
        Self::SequenceExport,
        Self::Presets,
    ];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Plugin(id) => id.manifest().name,
            Self::Asset => "Asset",
            Self::Scene => "Scene",
            Self::Project => "Project",
            Self::Camera => "Camera",
            Self::Lighting => "Lighting",
            Self::Material => "Material",
            Self::Renderer => "Renderer",
            Self::Output => "Output",
            Self::SequenceExport => "Sequence Export",
            Self::Presets => "Presets",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Plugin(id) => id.manifest().icon,
            Self::Asset => Icon::Asset,
            Self::Scene => Icon::Scene,
            Self::Project => Icon::Project,
            Self::Camera => Icon::Camera,
            Self::Lighting => Icon::Lighting,
            Self::Material => Icon::Material,
            Self::Renderer => Icon::Presets,
            Self::Output => Icon::Output,
            Self::SequenceExport => Icon::Animation,
            Self::Presets => Icon::Presets,
        }
    }

    fn default_side(self) -> Side {
        match self {
            Self::Asset | Self::Scene | Self::Project => Side::Left,
            _ => Side::Right,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Side {
    Left,
    Right,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub(crate) struct PanelLayout {
    /// Per-container filters are transient and never stored in a project/layout.
    #[serde(skip)]
    search: [String; 2],
    #[serde(deserialize_with = "known_panels")]
    left: Vec<Panel>,
    #[serde(deserialize_with = "known_panels")]
    right: Vec<Panel>,
    #[serde(skip)]
    floating: Vec<Panel>,
}

impl Default for PanelLayout {
    fn default() -> Self {
        Self {
            search: Default::default(),
            left: Panel::ALL
                .into_iter()
                .filter(|panel| panel.default_side() == Side::Left)
                .collect(),
            right: Panel::ALL
                .into_iter()
                .filter(|panel| panel.default_side() == Side::Right)
                .collect(),
            floating: Vec::new(),
        }
    }
}

impl PanelLayout {
    pub(crate) fn load(preferences: &preferences::Preferences) -> Self {
        preferences
            .value("panelLayout")
            .cloned()
            .and_then(|value| serde_json::from_value::<Self>(value).ok())
            .map(Self::migrate)
            .map(Self::dedupe_plugins)
            .filter(|layout| {
                let panels = layout
                    .left
                    .iter()
                    .chain(&layout.right)
                    .filter(|panel| !matches!(panel, Panel::Plugin(_)));
                panels.clone().count() == Panel::ALL.len()
                    && Panel::ALL
                        .iter()
                        .all(|panel| panels.clone().any(|item| item == panel))
            })
            .unwrap_or_default()
    }

    fn dedupe_plugins(mut self) -> Self {
        let mut seen = Vec::new();
        for panels in [&mut self.left, &mut self.right] {
            panels.retain(|&panel| {
                !matches!(panel, Panel::Plugin(_)) || {
                    let first = !seen.contains(&panel);
                    seen.push(panel);
                    first
                }
            });
        }
        self
    }

    pub(crate) fn contains(&self, panel: Panel) -> bool {
        self.left.contains(&panel) || self.right.contains(&panel) || self.floating.contains(&panel)
    }

    /// Give each enabled plugin a panel, docked at the top of its default side
    /// the first time so it is in view. Disabled plugins keep their place so
    /// it is restored later. Returns true when the layout changed.
    pub(crate) fn add_plugin_panels(&mut self, enabled: impl Iterator<Item = PluginId>) -> bool {
        let mut changed = false;
        for id in enabled {
            let panel = Panel::Plugin(id);
            if !self.contains(panel) {
                let side = panel.default_side();
                let top = match side {
                    Side::Left => self.left.first(),
                    Side::Right => self.right.first(),
                }
                .copied();
                self.dock(panel, side, top);
                changed = true;
            }
        }
        changed
    }

    fn migrate(mut self) -> Self {
        if self.left == [Panel::Asset, Panel::Scene, Panel::Project] {
            self.left.rotate_right(1);
        }
        for (new, after) in [
            (Panel::Renderer, Panel::Material),
            (Panel::SequenceExport, Panel::Output),
        ] {
            if self.left.contains(&new) || self.right.contains(&new) {
                continue;
            }
            for panels in [&mut self.left, &mut self.right] {
                if let Some(index) = panels.iter().position(|&panel| panel == after) {
                    panels.insert(index + 1, new);
                    break;
                }
            }
        }
        self
    }

    fn remove(&mut self, panel: Panel) {
        self.left.retain(|&item| item != panel);
        self.right.retain(|&item| item != panel);
        self.floating.retain(|&item| item != panel);
    }

    fn dock(&mut self, panel: Panel, side: Side, before: Option<Panel>) {
        if before == Some(panel) {
            return;
        }
        self.remove(panel);
        let panels = match side {
            Side::Left => &mut self.left,
            Side::Right => &mut self.right,
        };
        let index = before
            .and_then(|target| panels.iter().position(|&p| p == target))
            .unwrap_or(panels.len());
        panels.insert(index, panel);
    }

    pub(crate) fn saved(&self) -> Value {
        let mut saved = Self {
            search: Default::default(),
            left: self.left.clone(),
            right: self.right.clone(),
            floating: Vec::new(),
        };
        for &panel in &self.floating {
            saved.dock(panel, panel.default_side(), None);
        }
        json!(saved)
    }
}

impl BeaverApp {
    fn dock_panel(&mut self, panel: Panel, side: Side, before: Option<Panel>) {
        self.panel_layout.dock(panel, side, before);
        self.remember_preference("panelLayout", self.panel_layout.saved());
    }

    fn float_panel(&mut self, panel: Panel) {
        self.panel_layout.remove(panel);
        self.panel_layout.floating.push(panel);
        self.remember_preference("panelLayout", self.panel_layout.saved());
    }

    pub(crate) fn panels_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button(panel_icons::Icon::Menu.symbol(), |ui| {
            let plugin_panels: Vec<Panel> = self
                .plugins
                .ids()
                .filter(|&id| self.plugins.is_enabled(id))
                .map(Panel::Plugin)
                .collect();
            for panel in Panel::ALL.into_iter().chain(plugin_panels) {
                ui.menu_button(panel.title(), |ui| self.panel_actions(ui, panel));
            }
            if ui.button("Reset layout").clicked() {
                self.panel_layout = PanelLayout::default();
                self.panel_layout.add_plugin_panels(
                    self.plugins.ids().filter(|&id| self.plugins.is_enabled(id)),
                );
                self.remember_preference("panelLayout", self.panel_layout.saved());
                ui.close();
            }
        })
        .response
        .on_hover_text("Panels");
    }

    fn panel_actions(&mut self, ui: &mut egui::Ui, panel: Panel) {
        for (label, side) in [("Dock left", Side::Left), ("Dock right", Side::Right)] {
            if ui.button(label).clicked() {
                self.dock_panel(panel, side, None);
                ui.close();
            }
        }
        if !self.panel_layout.floating.contains(&panel) && ui.button("Float").clicked() {
            self.float_panel(panel);
            ui.close();
        }
    }

    pub(crate) fn panel_docks(&mut self, ctx: &egui::Context) {
        for (side, mut panels, width) in [
            (Side::Left, self.panel_layout.left.clone(), 242.),
            (Side::Right, self.panel_layout.right.clone(), 300.),
        ] {
            panels.retain(|&panel| self.panel_visible(panel));
            let dragging = egui::DragAndDrop::has_payload_of_type::<Panel>(ctx);
            // A fullscreen viewport hides the docks; floating panels stay open.
            if self.viewport_fullscreen.is_some() || panels.is_empty() && !dragging {
                continue;
            }
            let id = egui::Id::new(match side {
                Side::Left => "studio-left",
                Side::Right => "studio-right",
            });
            let previous_width = egui::containers::panel::PanelState::load(ctx, id)
                .map_or(width, |state| state.rect.width());
            let normal_width_id = id.with("width-before-search");
            let dock = match side {
                Side::Left => egui::SidePanel::left(id),
                Side::Right => egui::SidePanel::right(id),
            };
            let response = dock
                .default_width(width)
                .width_range(200.0..=420.0)
                .resizable(true)
                .show(ctx, |ui| {
                    let query = &mut self.panel_layout.search[side as usize];
                    let changed = crate::settings_search::search_box(ui, side, query);
                    let query = crate::settings_search::Query::new(query);
                    ui.separator();
                    // Non-scrolling axes grow to fit content in egui. Let wide
                    // controls scroll instead of undoing the user's dock resize.
                    // Search results alone may expand to reveal their controls.
                    let mut scroll = egui::ScrollArea::new([query.is_empty(), true])
                        .auto_shrink([false, true])
                        .id_salt(side);
                    if changed {
                        scroll = scroll
                            .vertical_scroll_offset(0.)
                            .horizontal_scroll_offset(0.);
                    }
                    scroll.show(ui, |ui| {
                        let mut found = false;
                        for panel in panels {
                            if query.is_empty() {
                                self.docked_panel(ui, panel, side);
                            } else {
                                found |= self.search_panel(ui, panel, &query);
                            }
                        }
                        if !query.is_empty() && !found {
                            ui.weak("No matching settings in this panel container.");
                        }
                        if dragging {
                            let (_, response) = ui.dnd_drop_zone::<Panel, _>(
                                egui::Frame::group(ui.style()),
                                |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.weak("Drop panel here");
                                },
                            );
                            if let Some(panel) = response {
                                self.dock_panel(*panel, side, None);
                            }
                        }
                    });
                });
            if !crate::settings_search::Query::new(&self.panel_layout.search[side as usize])
                .is_empty()
            {
                ctx.data_mut(|data| {
                    if data.get_temp::<f32>(normal_width_id).is_none() {
                        data.insert_temp(normal_width_id, previous_width);
                    }
                });
            } else if let Some(width) =
                ctx.data_mut(|data| data.remove_temp::<f32>(normal_width_id))
            {
                // Search expansion is temporary. Keep each dock's normal width
                // independent, using the same ID so the search field keeps focus.
                let mut rect = response.response.rect;
                match side {
                    Side::Left => rect.max.x = rect.min.x + width,
                    Side::Right => rect.min.x = rect.max.x - width,
                }
                ctx.data_mut(|data| {
                    data.insert_persisted(id, egui::containers::panel::PanelState { rect })
                });
                ctx.request_repaint();
            }
        }
        for panel in self.panel_layout.floating.clone() {
            if !self.panel_visible(panel) {
                continue;
            }
            let open = ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of(("floating-panel", panel)),
                egui::ViewportBuilder::default()
                    .with_title(panel.title())
                    .with_inner_size([330., 480.])
                    .with_min_inner_size([260., 180.]),
                |ctx, class| {
                    if class == egui::ViewportClass::Embedded {
                        let mut open = true;
                        egui::Window::new(panel.title())
                            .id(egui::Id::new(("floating-panel", panel)))
                            .open(&mut open)
                            .show(ctx, |ui| self.floating_panel_contents(ui, panel));
                        open
                    } else {
                        egui::CentralPanel::default()
                            .show(ctx, |ui| self.floating_panel_contents(ui, panel));
                        !ctx.input(|input| input.viewport().close_requested())
                    }
                },
            );
            if !open && self.panel_layout.floating.contains(&panel) {
                self.dock_panel(panel, panel.default_side(), None);
            }
        }
    }

    pub(crate) fn panel_visible(&self, panel: Panel) -> bool {
        match panel {
            Panel::Plugin(id) => self.plugins.is_enabled(id),
            _ => true,
        }
    }

    fn floating_panel_contents(&mut self, ui: &mut egui::Ui, panel: Panel) {
        theme::card().show(ui, |ui| {
            controls::menu(ui, "Dock", |ui| self.panel_actions(ui, panel));
            egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .show(ui, |ui| self.panel_contents(ui, panel));
        });
    }

    fn docked_panel(&mut self, ui: &mut egui::Ui, panel: Panel, side: Side) {
        let id = ui.make_persistent_id(("studio-panel-open", panel));
        let mut open = ui
            .data_mut(|data| data.get_persisted::<bool>(id))
            .unwrap_or(matches!(panel, Panel::Scene | Panel::Material));
        if self.reveal_panel == Some(panel) {
            open = true;
            self.reveal_panel = None;
        }
        theme::card().show(ui, |ui| {
            let header = ui
                .horizontal(|ui| {
                    controls::tint(ui, panel.tone());
                    let tint = if open {
                        Color32::WHITE
                    } else {
                        ui.visuals().weak_text_color()
                    };
                    let label = panel.icon().label(ui, panel.title(), tint);
                    let menu_width =
                        16. + 2. * ui.spacing().button_padding.x + ui.spacing().item_spacing.x;
                    let response = ui.add(
                        egui::Button::new(label)
                            .selected(open)
                            .sense(egui::Sense::click_and_drag())
                            .min_size(egui::vec2((ui.available_width() - menu_width).max(0.), 24.)),
                    );
                    response.dnd_set_drag_payload(panel);
                    if response.clicked() {
                        open = !open;
                    }
                    ui.menu_button(Icon::Menu.symbol(), |ui| self.panel_actions(ui, panel))
                        .response
                        .on_hover_text("Panel options");
                    response
                })
                .inner;
            if let Some(source) = header.dnd_release_payload::<Panel>() {
                self.dock_panel(*source, side, Some(panel));
            }
            ui.data_mut(|data| data.insert_persisted(id, open));
            if open {
                ui.push_id(panel, |ui| self.panel_contents(ui, panel));
                ui.add_space(8.);
            }
        });
        ui.add_space(4.);
    }

    fn panel_contents(&mut self, ui: &mut egui::Ui, panel: Panel) {
        ui.set_min_width(ui.available_width());
        controls::tint(ui, panel.tone());
        match panel {
            Panel::Asset => self.asset_panel(ui),
            Panel::Scene => self.models_panel(ui),
            Panel::Project => self.project_menu(ui),
            Panel::Camera => self.camera_panel(ui),
            Panel::Lighting => self.lighting_panel(ui),
            Panel::Material => {
                self.material_slots(ui);
                ui.separator();
                ui.add_enabled_ui(!self.import_in_progress(), |ui| self.material_panel(ui));
            }
            Panel::Renderer => self.renderer_panel(ui),
            Panel::Output => self.output_panel(ui),
            Panel::SequenceExport => self.sequence_export_panel(ui),
            Panel::Presets => self.studio_preset_menu(ui),
            Panel::Plugin(id) => self.plugin_panel(ui, id),
        }
    }
}

impl Panel {
    pub(crate) fn tone(self) -> Color32 {
        match self {
            Self::Asset | Self::Scene | Self::Camera => controls::SCENE,
            Self::Project | Self::Presets => controls::BEAVER,
            Self::Lighting => controls::LIGHTING,
            Self::Material => controls::MATERIAL,
            Self::Renderer | Self::Output | Self::SequenceExport => controls::OUTPUT,
            Self::Plugin(_) => controls::PLUGIN,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragged_docks_keep_their_width_in_the_app_style() {
        use egui::containers::panel::PanelState;
        let mut app = crate::model_editor::tests::app();
        let ctx = egui::Context::default();
        crate::panel_icons::install(&ctx);
        BeaverApp::apply_style(&ctx);
        let ids = [egui::Id::new("studio-left"), egui::Id::new("studio-right")];
        let widths = || ids.map(|id| PanelState::load(&ctx, id).unwrap().rect.width());
        let frame = |app: &mut BeaverApp, events: Vec<egui::Event>| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1440., 900.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| app.panel_docks(ctx),
            );
        };
        let pointer = |x: f32| egui::pos2(x, 450.);
        let button = |x: f32, pressed: bool| egui::Event::PointerButton {
            pos: pointer(x),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let drag = |app: &mut BeaverApp, from: f32, to: f32| {
            frame(app, vec![egui::Event::PointerMoved(pointer(from))]);
            frame(app, vec![button(from, true)]);
            for step in 1..=8 {
                let x = from + (to - from) * step as f32 / 8.;
                frame(app, vec![egui::Event::PointerMoved(pointer(x))]);
            }
            frame(app, vec![button(to, false)]);
        };
        // Each frame sizes a dock from what it drew last frame, so a row that
        // overflows by a few points widens the dock again on every repaint.
        for _ in 0..30 {
            frame(&mut app, vec![]);
        }
        assert_eq!(widths(), [242., 300.]);
        drag(&mut app, 242., 210.);
        drag(&mut app, 1140., 1210.);
        for _ in 0..30 {
            frame(&mut app, vec![egui::Event::PointerMoved(pointer(700.))]);
        }
        assert_eq!(widths(), [210., 230.]);
    }

    #[test]
    fn narrow_docks_stay_resized_and_search_expansion_is_temporary() {
        use egui::containers::panel::PanelState;
        let mut app = crate::model_editor::tests::app();
        app.panel_layout.left = vec![Panel::Camera];
        app.panel_layout.right = vec![Panel::Output];
        let ctx = egui::Context::default();
        crate::panel_icons::install(&ctx);
        BeaverApp::apply_style(&ctx);
        let ids = [egui::Id::new("studio-left"), egui::Id::new("studio-right")];
        // A resize stores these widths in egui's panel state. Wide controls must
        // not overwrite them on subsequent redraws or when opening a section.
        let resize = |side: usize, width: f32| {
            let x = if side == 0 { 0. } else { 1400. - width };
            let rect = egui::Rect::from_min_size(egui::pos2(x, 0.), egui::vec2(width, 1000.));
            ctx.data_mut(|data| data.insert_persisted(ids[side], PanelState { rect }));
        };
        let widths = || ids.map(|id| PanelState::load(&ctx, id).unwrap().rect.width());
        let frame = |app: &mut BeaverApp| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 1000.),
                    )),
                    ..Default::default()
                },
                |ctx| app.panel_docks(ctx),
            );
        };
        resize(0, 205.);
        resize(1, 215.);
        for panel in [Panel::Camera, Panel::Output] {
            app.reveal_panel = Some(panel);
            for _ in 0..3 {
                frame(&mut app);
            }
            assert_eq!(widths(), [205., 215.]);
        }
        resize(0, 200.);
        resize(1, 210.);
        for _ in 0..3 {
            frame(&mut app);
        }
        assert_eq!(widths(), [200., 210.]);

        app.panel_layout.search[1] = "width".into();
        frame(&mut app);
        // Search may grow (or be resized) independently of the normal dock.
        resize(1, 380.);
        for _ in 0..3 {
            frame(&mut app);
        }
        assert_eq!(widths(), [200., 380.]);
        app.panel_layout.search[0] = "focal".into();
        frame(&mut app);
        resize(0, 350.);
        frame(&mut app);
        app.panel_layout.search[1].clear();
        for _ in 0..3 {
            frame(&mut app);
        }
        assert_eq!(widths(), [350., 210.]);
        app.panel_layout.search[0].clear();
        for _ in 0..3 {
            frame(&mut app);
        }
        assert_eq!(widths(), [200., 210.]);
        assert!(!app.unsaved);
    }

    #[test]
    fn searches_are_independent_transient_and_follow_docked_panels() {
        let mut app = crate::model_editor::tests::app();
        app.panel_layout.search = ["no left matches".into(), "focal".into()];
        let ctx = egui::Context::default();
        crate::panel_icons::install(&ctx);
        let frame = |app: &mut BeaverApp| {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 1200.),
                    )),
                    ..Default::default()
                },
                |ctx| app.panel_docks(ctx),
            );
            fn texts(shape: &egui::epaint::Shape, result: &mut Vec<String>) {
                match shape {
                    egui::epaint::Shape::Text(text) => result.push(text.galley.text().to_owned()),
                    egui::epaint::Shape::Vec(shapes) => {
                        for shape in shapes {
                            texts(shape, result);
                        }
                    }
                    _ => (),
                }
            }
            let mut result = Vec::new();
            for shape in output.shapes {
                texts(&shape.shape, &mut result);
            }
            result
        };
        frame(&mut app);
        let text = frame(&mut app);
        assert!(text.iter().any(|text| text == "Focal length"), "{text:?}");
        assert!(
            text.iter()
                .any(|text| text.contains("No matching settings"))
        );
        assert!(!text.iter().any(|text| text == "Surface shader"));
        assert!(app.panel_layout.saved().get("search").is_none());
        app.dock_panel(Panel::Camera, Side::Left, None);
        app.panel_layout.search[0] = "focal".into();
        let text = frame(&mut app);
        assert_eq!(
            text.iter().filter(|text| *text == "Focal length").count(),
            1
        );
        let before = app.panel_layout.saved();
        app.panel_layout.search = Default::default();
        frame(&mut app);
        assert_eq!(before, app.panel_layout.saved());
        assert!(!app.unsaved);
    }

    #[test]
    fn inserts_renderer_in_legacy_layout_without_resetting_custom_docks() {
        let mut layout = PanelLayout::default();
        layout.remove(Panel::Renderer);
        layout.remove(Panel::SequenceExport);
        layout.dock(Panel::Lighting, Side::Left, Some(Panel::Scene));
        let left = layout.left.clone();
        let migrated = layout.migrate();
        assert_eq!(migrated.left, left);
        assert_eq!(
            migrated.right,
            [
                Panel::Camera,
                Panel::Material,
                Panel::Renderer,
                Panel::Output,
                Panel::SequenceExport,
                Panel::Presets
            ]
        );
        let migrated_again = migrated.migrate();
        assert_eq!(
            migrated_again
                .right
                .iter()
                .filter(|&&p| p == Panel::Renderer)
                .count(),
            1
        );
    }

    #[test]
    fn adds_sequence_export_beside_output_without_resetting_custom_docks() {
        let mut layout = PanelLayout::default();
        layout.remove(Panel::SequenceExport);
        layout.dock(Panel::Output, Side::Left, Some(Panel::Scene));
        let right = layout.right.clone();
        let migrated = layout.migrate().migrate();
        assert_eq!(migrated.right, right);
        assert_eq!(
            migrated.left,
            [
                Panel::Project,
                Panel::Asset,
                Panel::Output,
                Panel::SequenceExport,
                Panel::Scene
            ]
        );
    }

    #[test]
    fn moves_project_to_top_in_the_previous_default_left_dock() {
        let mut layout = PanelLayout::default();
        assert_eq!(layout.left, [Panel::Project, Panel::Asset, Panel::Scene]);
        layout.left = vec![Panel::Asset, Panel::Scene, Panel::Project];
        let right = layout.right.clone();
        let migrated = layout.migrate();
        assert_eq!(migrated.left, PanelLayout::default().left);
        assert_eq!(migrated.right, right);
    }

    #[test]
    fn plugin_panels_persist_and_unknown_panels_are_ignored() {
        let id = plugins::PluginId::parse(plugins::retopology::MANIFEST.id).unwrap();
        let mut layout = PanelLayout::default();
        assert!(layout.add_plugin_panels([id].into_iter()));
        assert!(!layout.add_plugin_panels([id].into_iter()));
        assert_eq!(layout.right.first(), Some(&Panel::Plugin(id)));
        layout.dock(Panel::Plugin(id), Side::Left, Some(Panel::Scene));
        let saved = layout.saved();
        assert!(
            saved["left"]
                .as_array()
                .unwrap()
                .contains(&json!("plugin:auto_retopology"))
        );
        let mut stored = saved.clone();
        stored["right"].as_array_mut().unwrap().extend([
            json!("plugin:removed_plugin"),
            json!("plugin:auto_retopology"),
        ]);
        let mut preferences = preferences::Preferences::default();
        preferences.set("panelLayout", stored).ok();
        let loaded = PanelLayout::load(&preferences);
        assert_eq!(loaded.left, layout.left);
        assert_eq!(loaded.right, layout.right);
        // Layouts written before plugins existed still load as saved.
        let mut legacy = PanelLayout::default();
        legacy.dock(Panel::Output, Side::Left, None);
        let mut preferences = preferences::Preferences::default();
        preferences.set("panelLayout", legacy.saved()).ok();
        assert_eq!(PanelLayout::load(&preferences).left, legacy.left);
    }

    #[test]
    fn reorders_panels_and_returns_floating_windows_to_default_docks_on_reload() {
        let mut layout = PanelLayout::default();
        layout.dock(Panel::Output, Side::Left, Some(Panel::Scene));
        assert_eq!(
            layout.left,
            [Panel::Project, Panel::Asset, Panel::Output, Panel::Scene]
        );
        layout.remove(Panel::Lighting);
        layout.floating.push(Panel::Lighting);
        let saved: PanelLayout = serde_json::from_value(layout.saved()).unwrap();
        assert_eq!(saved.left, layout.left);
        assert_eq!(saved.right.last(), Some(&Panel::Lighting));
        assert!(saved.floating.is_empty());
    }
}
