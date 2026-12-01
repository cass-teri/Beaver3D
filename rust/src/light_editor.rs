use super::*;
use editor_lights::AreaLight;

pub struct LightDrag {
    material: usize,
    original: V3,
    pointer: egui::Pos2,
    axis: Option<usize>,
    cancelled: bool,
}
pub(crate) fn rotate(camera: &Camera, v: V3) -> V3 {
    camera.rotate_point(v)
}
pub(crate) fn unrotate(camera: &Camera, v: V3) -> V3 {
    CameraBasis::new(camera).unrotate(v)
}
pub(crate) fn project(
    camera: &Camera,
    p: V3,
    rect: egui::Rect,
    ortho: bool,
    focal: f32,
) -> Option<egui::Pos2> {
    let v = rotate(camera, p);
    let depth = camera.distance - v[2];
    if depth < 0.05 {
        return None;
    }
    let divisor = if ortho { camera.distance } else { depth };
    let scale = rect.height() * (focal / 50.) * 1.5 / divisor;
    Some(
        rect.center()
            + egui::vec2(
                (v[0] + camera.pan[0]) * scale,
                -(v[1] + camera.pan[1]) * scale,
            ),
    )
}
pub(crate) fn axis_parameter(
    camera: &Camera,
    position: V3,
    pointer: egui::Pos2,
    rect: egui::Rect,
    ortho: bool,
    focal: f32,
    axis: usize,
) -> Option<f32> {
    let scale = rect.height() * (focal / 50.) * 1.5;
    let screen = (pointer - rect.center()) / scale;
    let (origin, direction) = if ortho {
        (
            camera.unrotate_point([
                screen.x * camera.distance - camera.pan[0],
                -screen.y * camera.distance - camera.pan[1],
                camera.distance,
            ]),
            unrotate(camera, [0., 0., -1.]),
        )
    } else {
        (
            camera.eye(),
            unit(unrotate(camera, [screen.x, -screen.y, -1.])),
        )
    };
    let cosine = direction[axis];
    let denominator = 1. - cosine * cosine;
    if denominator < 1e-5 {
        return None;
    }
    let offset = sub(origin, position);
    Some((offset[axis] - dot(offset, direction) * cosine) / denominator)
}
pub(crate) fn handle_end(origin: egui::Pos2, projected: egui::Pos2) -> Option<egui::Pos2> {
    let direction = projected - origin;
    (direction.length() > 2.).then(|| origin + direction.normalized() * 70.)
}
pub(crate) fn segment_distance(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let line = b - a;
    let t = ((p - a).dot(line) / line.length_sq().max(1e-6)).clamp(0., 1.);
    p.distance(a + line * t)
}
impl BeaverApp {
    fn light_project(&self, p: V3, rect: egui::Rect, bounds: (V3, f32)) -> Option<egui::Pos2> {
        let (center, extent) = bounds;
        project(
            &self.camera,
            mul(sub(p, center), 2. / extent),
            rect,
            self.settings["orthographic"] == true,
            self.output_options().focal,
        )
    }
    /// Give the scene its key, fill and rim light objects, so the lights list
    /// shows every studio light the renderer uses, whether or not this panel
    /// has been opened.
    pub(crate) fn ensure_studio_lights(&mut self) {
        if self.import_in_progress() {
            return;
        }
        let added = editor_lights::ensure_studio(&mut self.doc, &self.camera, self.light_angle);
        for _ in 0..added {
            self.assets.materials.push(Default::default());
        }
        if added > 0 {
            self.unsaved = true;
            self.dirty = true;
        }
    }
    pub(crate) fn scene_lights_panel(&mut self, ui: &mut egui::Ui) {
        self.ensure_studio_lights();
        section(ui, "SCENE LIGHTS");
        if controls::action(
            ui,
            !self.import_in_progress(),
            controls::LIGHTING,
            egui::Button::new("+ Add area light"),
        )
        .clicked()
        {
            let index = editor_lights::add_light(&mut self.doc);
            self.assets.materials.push(Default::default());
            self.selected_light = Some(index);
            self.selected_model = None;
            self.model_drag = None;
            self.dirty = true;
            self.unsaved = true;
        }
        for (index, light) in editor_lights::all(&self.doc) {
            let name = self.doc.materials[index]["name"]
                .as_str()
                .unwrap_or("Area light");
            let tint = if light.enabled {
                ACCENT
            } else {
                ui.visuals().weak_text_color()
            };
            let label = panel_icons::Icon::Lighting.label(ui, name, tint);
            if controls::row(
                ui,
                egui::Button::new(label)
                    .selected(self.selected_light == Some(index))
                    .truncate(),
            )
            .on_hover_text(if light.enabled {
                "Light enabled"
            } else {
                "Light disabled"
            })
            .clicked()
            {
                self.selected_light = Some(index);
                self.selected_model = None;
                self.model_drag = None;
            }
        }
        if let Some(index) = self.selected_light {
            if let Some(mut light) = AreaLight::read(&self.doc, index) {
                let mut changed = false;
                let mut name = self.doc.materials[index]["name"]
                    .as_str()
                    .unwrap_or("Area light")
                    .to_owned();
                if ui
                    .add(egui::TextEdit::singleline(&mut name).desired_width(f32::INFINITY))
                    .changed()
                {
                    self.doc.materials[index]["name"] = json!(name);
                    self.unsaved = true;
                }
                changed |=
                    controls::row(ui, egui::Checkbox::new(&mut light.enabled, "Enabled")).changed();
                ui.horizontal(|ui| {
                    ui.label("Color");
                    changed |= controls::swatch(ui, &mut light.color).changed();
                });
                if crate::panels::light_group_control(ui, &mut self.doc.materials[index]) {
                    self.dirty = true;
                    self.unsaved = true;
                }
                match light.studio_role.as_deref() {
                    Some("key") => {
                        self.setting_slider(ui, "keyIntensity", "Intensity", 0.0..=3000.0, 1300.)
                    }
                    Some("rim") => {
                        self.setting_slider(ui, "rimIntensity", "Intensity", 0.0..=3000.0, 900.)
                    }
                    Some("fill") => {
                        self.setting_slider(ui, "fillIntensity", "Intensity", 0.0..=3000.0, 450.)
                    }
                    _ => {
                        changed |= controls::row(
                            ui,
                            egui::DragValue::new(&mut light.intensity)
                                .speed(0.25)
                                .range(0.0..=100000.0)
                                .prefix("Intensity "),
                        )
                        .changed();
                    }
                }
                let (_, extent) = self.doc.bounds();
                let speed = extent as f64 * 0.002;
                for (label, vector) in [
                    ("Position", &mut light.position),
                    ("Aim at", &mut light.target),
                ] {
                    ui.label(label);
                    ui.columns(3, |columns| {
                        for ((axis, value), ui) in
                            ["X ", "Y ", "Z "].into_iter().zip(vector).zip(columns)
                        {
                            changed |= controls::row(
                                ui,
                                egui::DragValue::new(value).speed(speed).prefix(axis),
                            )
                            .changed();
                        }
                    });
                }
                if light.studio_role.is_none() {
                    ui.columns(2, |columns| {
                        for ((label, size), ui) in ["Width ", "Height "]
                            .into_iter()
                            .zip(&mut light.size)
                            .zip(columns)
                        {
                            changed |= controls::row(
                                ui,
                                egui::DragValue::new(size)
                                    .speed(speed)
                                    .range(0.0001..=1e8)
                                    .prefix(label),
                            )
                            .changed();
                        }
                    });
                }
                ui.small("Drag X/Y/Z arrows to move on an axis. Drag the center square to move across the view. Escape cancels a move.");
                if changed {
                    light.install(&mut self.doc, index);
                    self.dirty = true;
                    self.unsaved = true;
                }
                if light.studio_role.is_none()
                    && controls::action(
                        ui,
                        true,
                        controls::REMOVE,
                        egui::Button::new("Delete light"),
                    )
                    .clicked()
                {
                    editor_lights::remove_light(&mut self.doc, index);
                    self.assets.materials.remove(index);
                    if self.selected > index {
                        self.selected -= 1;
                    } else if self.selected == index {
                        self.selected = 0;
                    }
                    self.selected_light = None;
                    self.light_drag = None;
                    self.dirty = true;
                    self.unsaved = true;
                }
            } else {
                self.selected_light = None;
            }
        }
        ui.add_space(16.);
    }
    pub(crate) fn interact_lights(
        &mut self,
        ui: &egui::Ui,
        rect: egui::Rect,
        response: &egui::Response,
    ) -> bool {
        let lights = editor_lights::all(&self.doc);
        if lights.is_empty() {
            return false;
        }
        let bounds = self.doc.bounds();
        let pointer = ui.input(|i| i.pointer.press_origin().or(i.pointer.interact_pos()));
        let mut consumed = self.light_drag.is_some();
        if self.import_in_progress() {
            self.light_drag = None;
            return false;
        }
        if (response.clicked() || response.drag_started_by(egui::PointerButton::Primary))
            && let Some(pointer) = pointer
        {
            let nearest = lights
                .into_iter()
                .filter_map(|(index, light)| {
                    let origin = self.light_project(light.position, rect, bounds)?;
                    let distance = origin.distance(pointer);
                    (distance <= 14.).then_some((index, distance))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|v| v.0);
            let mut handle = None;
            if let Some(index) = self.selected_light
                && let Some(light) = AreaLight::read(&self.doc, index)
                && let Some(origin) = self.light_project(light.position, rect, bounds)
            {
                let (_, extent) = bounds;
                if origin.distance(pointer) > 10. {
                    for axis in 0..3 {
                        let mut end = light.position;
                        end[axis] += extent * 0.32;
                        if let Some(end) = self
                            .light_project(end, rect, bounds)
                            .and_then(|end| handle_end(origin, end))
                            && segment_distance(pointer, origin + (end - origin) * 0.2, end) < 9.
                        {
                            handle = Some(axis);
                            break;
                        }
                    }
                }
            }
            if let Some(index) = nearest {
                self.selected_light = Some(index);
                self.selected_model = None;
                self.model_drag = None;
                self.reveal_panel = Some(panel_layout::Panel::Lighting);
                consumed = true;
            }
            if response.drag_started_by(egui::PointerButton::Primary)
                && (nearest.is_some() || handle.is_some())
            {
                let material = if handle.is_some() {
                    self.selected_light.unwrap()
                } else {
                    nearest.unwrap()
                };
                self.light_drag = Some(LightDrag {
                    material,
                    original: AreaLight::read(&self.doc, material).unwrap().position,
                    pointer,
                    axis: handle,
                    cancelled: false,
                });
                consumed = true;
            } else if response.clicked() && nearest.is_none() && handle.is_none() {
                self.selected_light = None;
            }
        }
        if let Some(drag) = &self.light_drag
            && let Some(mut light) = AreaLight::read(&self.doc, drag.material)
        {
            if drag.cancelled {
                if !ui.input(|i| i.pointer.primary_down()) {
                    self.light_drag = None;
                }
                return true;
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                light.position = drag.original;
                light.install(&mut self.doc, drag.material);
                self.light_drag.as_mut().unwrap().cancelled = true;
                self.dirty = true;
                self.unsaved = true;
                return true;
            }
            if let Some(pointer) = ui.input(|i| i.pointer.interact_pos()) {
                let delta = pointer - drag.pointer;
                let (center, extent) = bounds;
                let mut position = drag.original;
                if let Some(axis) = drag.axis {
                    let normalized = mul(sub(drag.original, center), 2. / extent);
                    let ortho = self.settings["orthographic"] == true;
                    let focal = self.output_options().focal;
                    if let (Some(start), Some(current)) = (
                        axis_parameter(
                            &self.camera,
                            normalized,
                            drag.pointer,
                            rect,
                            ortho,
                            focal,
                            axis,
                        ),
                        axis_parameter(&self.camera, normalized, pointer, rect, ortho, focal, axis),
                    ) {
                        position[axis] += (current - start) * extent * 0.5;
                    }
                } else {
                    let normalized = mul(sub(drag.original, center), 2. / extent);
                    let depth = if self.settings["orthographic"] == true {
                        self.camera.distance
                    } else {
                        self.camera.distance - rotate(&self.camera, normalized)[2]
                    };
                    let scale = rect.height() * (self.output_options().focal / 50.) * 1.5;
                    position = add(
                        drag.original,
                        mul(
                            unrotate(
                                &self.camera,
                                [delta.x * depth / scale, -delta.y * depth / scale, 0.],
                            ),
                            extent * 0.5,
                        ),
                    );
                }
                if position.iter().all(|v| v.is_finite()) && position != light.position {
                    light.position = position;
                    light.install(&mut self.doc, drag.material);
                    self.dirty = true;
                    self.unsaved = true;
                }
            }
            if response.drag_stopped_by(egui::PointerButton::Primary)
                || !ui.input(|i| i.pointer.primary_down())
            {
                self.light_drag = None;
            }
        }
        consumed
    }
    pub(crate) fn draw_lights(&self, ui: &egui::Ui, rect: egui::Rect) {
        let lights = editor_lights::all(&self.doc);
        if lights.is_empty() {
            return;
        }
        let bounds = self.doc.bounds();
        let painter = ui.painter().with_clip_rect(rect);
        let (_, extent) = bounds;
        for (index, light) in lights {
            let Some(origin) = self.light_project(light.position, rect, bounds) else {
                continue;
            };
            let selected = self.selected_light == Some(index);
            let color = if !light.enabled {
                Color32::GRAY
            } else if selected {
                ACCENT
            } else {
                Color32::from_rgb(240, 220, 140)
            };
            if light.studio_role.is_some() {
                painter.circle_stroke(origin, 9., egui::Stroke::new(2_f32, color));
                if let Some(target) = self.light_project(light.target, rect, bounds) {
                    let direction = target - origin;
                    if direction.length() > 1. {
                        painter.arrow(
                            origin + direction.normalized() * 15.,
                            direction.normalized() * 28.,
                            egui::Stroke::new(1_f32, color),
                        );
                    }
                }
            } else {
                let corners = light.corners().map(|p| self.light_project(p, rect, bounds));
                for edge in 0..4 {
                    if let (Some(a), Some(b)) = (corners[edge], corners[(edge + 1) % 4]) {
                        painter.line_segment(
                            [a, b],
                            egui::Stroke::new(if selected { 2_f32 } else { 1_f32 }, color),
                        );
                    }
                }
            }
            painter.rect_filled(
                egui::Rect::from_center_size(origin, egui::vec2(10., 10.)),
                1.,
                color,
            );
            if selected {
                for (axis, color, label) in [
                    (0, Color32::from_rgb(245, 85, 85), "X"),
                    (1, Color32::from_rgb(90, 220, 120), "Y"),
                    (2, Color32::from_rgb(90, 150, 255), "Z"),
                ] {
                    let mut end = light.position;
                    end[axis] += extent * 0.32;
                    if let Some(end) = self
                        .light_project(end, rect, bounds)
                        .and_then(|end| handle_end(origin, end))
                    {
                        painter.arrow(origin, end - origin, egui::Stroke::new(3_f32, color));
                        painter.text(
                            end,
                            egui::Align2::LEFT_BOTTOM,
                            label,
                            egui::FontId::proportional(14.),
                            color,
                        );
                    }
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn studio_lights_exist_without_opening_the_lights_panel() {
        let mut app = crate::model_editor::tests::app();
        assert!(editor_lights::all(&app.doc).is_empty());
        let implicit = editor_lights::studio_options(&app.doc, &app.camera, app.light_angle);
        app.ensure_studio_lights();
        let roles: Vec<_> = editor_lights::all(&app.doc)
            .into_iter()
            .filter_map(|(_, light)| light.studio_role)
            .collect();
        assert_eq!(roles, ["key", "fill", "rim"]);
        assert_eq!(app.assets.materials.len(), app.doc.materials.len());
        // The visible rig lights the scene exactly as the implicit one did.
        let visible = editor_lights::studio_options(&app.doc, &app.camera, app.light_angle);
        assert_eq!(visible.1, implicit.1);
        assert_eq!(visible.2, implicit.2);
        for (a, b) in visible.0.iter().zip(implicit.0) {
            assert!((0..3).all(|i| (a[i] - b[i]).abs() < 1e-5), "{a:?} {b:?}");
        }
        app.ensure_studio_lights();
        assert_eq!(editor_lights::all(&app.doc).len(), 3);
    }
    #[test]
    fn axis_drag_tracks_perspective_and_orthographic_projection() {
        let rect = egui::Rect::from_min_size(egui::pos2(110., 70.), egui::vec2(800., 500.));
        for yaw in [0.3, 1.2, -0.8] {
            let camera = Camera {
                yaw,
                pitch: 0.4,
                pan: [0.2, -0.1],
                ..Default::default()
            };
            for ortho in [false, true] {
                for axis in 0..3 {
                    let position = [0.3, 0.1, 0.4];
                    let mut moved = position;
                    moved[axis] += 0.45;
                    let start = project(&camera, position, rect, ortho, 70.).unwrap();
                    let end = project(&camera, moved, rect, ortho, 70.).unwrap();
                    let start_t =
                        axis_parameter(&camera, position, start, rect, ortho, 70., axis).unwrap();
                    let end_t =
                        axis_parameter(&camera, position, end, rect, ortho, 70., axis).unwrap();
                    assert!((end_t - start_t - 0.45).abs() < 0.001);
                    let handle = handle_end(start, end).unwrap();
                    assert!((handle.distance(start) - 70.).abs() < 0.001);
                }
            }
        }
    }

    #[test]
    fn camera_plane_translation_matches_screen_motion() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 600.));
        let camera = Camera::default();
        let position = [0.3, 0.2, 0.1];
        for ortho in [false, true] {
            let depth = if ortho {
                camera.distance
            } else {
                camera.distance - rotate(&camera, position)[2]
            };
            let delta = unrotate(&camera, [40. * depth / 900., -25. * depth / 900., 0.]);
            let start = project(&camera, position, rect, ortho, 50.).unwrap();
            let end = project(&camera, add(position, delta), rect, ortho, 50.).unwrap();
            assert!(((end - start) - egui::vec2(40., 25.)).length() < 0.001);
        }
    }
}
