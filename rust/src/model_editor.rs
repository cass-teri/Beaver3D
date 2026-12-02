use super::*;
use light_editor::{axis_parameter, handle_end, project, rotate, segment_distance, unrotate};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ModelTool {
    Move,
    Rotate,
    Scale,
}
pub struct ModelDrag {
    id: u64,
    original: models::Model,
    pointer: egui::Pos2,
    axis: Option<usize>,
    tool: ModelTool,
    cancelled: bool,
}
fn screen_ray(
    camera: &Camera,
    pointer: egui::Pos2,
    rect: egui::Rect,
    ortho: bool,
    focal: f32,
) -> (V3, V3) {
    let screen = (pointer - rect.center()) / (rect.height() * (focal / 50.) * 1.5);
    if ortho {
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
    }
}
fn axis_direction(model: &models::Model, tool: ModelTool, axis: usize) -> V3 {
    let mut direction = [0.; 3];
    direction[axis] = 1.;
    if tool == ModelTool::Scale {
        models::rotate_vector(direction, model.rotation)
    } else {
        direction
    }
}
fn ring(model: &models::Model, axis: usize, radius: f32) -> [V3; 65] {
    let normal = models::rotation_axis(model.rotation, axis);
    let reference = if normal[1].abs() > 0.99 {
        [0., 0., 1.]
    } else {
        [0., 1., 0.]
    };
    let right = unit(cross(reference, normal));
    let up = cross(normal, right);
    std::array::from_fn(|i| {
        let angle = i as f32 / 64. * std::f32::consts::TAU;
        add(
            model.position(),
            mul(add(mul(right, angle.cos()), mul(up, angle.sin())), radius),
        )
    })
}
fn ring_radius(
    camera: &Camera,
    position: V3,
    bounds: (V3, f32),
    rect: egui::Rect,
    ortho: bool,
    focal: f32,
) -> f32 {
    let depth = if ortho {
        camera.distance
    } else {
        camera.distance - rotate(camera, mul(sub(position, bounds.0), 2. / bounds.1))[2]
    };
    70. * depth.max(0.05) / (rect.height() * (focal / 50.) * 1.5) * bounds.1 * 0.5
}
fn ring_hit(
    model: &models::Model,
    pointer: egui::Pos2,
    radius: f32,
    projection: impl Fn(V3) -> Option<egui::Pos2>,
) -> Option<usize> {
    let mut nearest = 9.;
    let mut result = None;
    for axis in 0..3 {
        let points = ring(model, axis, radius).map(&projection);
        for edge in points.windows(2) {
            if let (Some(a), Some(b)) = (edge[0], edge[1]) {
                let distance = segment_distance(pointer, a, b);
                if distance < nearest {
                    nearest = distance;
                    result = Some(axis);
                }
            }
        }
    }
    result
}
#[derive(Clone, Copy)]
struct GizmoView<'a> {
    camera: &'a Camera,
    bounds: (V3, f32),
    rect: egui::Rect,
    ortho: bool,
    focal: f32,
}
fn ring_delta(
    model: &models::Model,
    axis: usize,
    from: egui::Pos2,
    to: egui::Pos2,
    view: GizmoView<'_>,
) -> f32 {
    let GizmoView {
        camera,
        bounds,
        rect,
        ortho,
        focal,
    } = view;
    let normal = models::rotation_axis(model.rotation, axis);
    let intersection = |pointer| {
        let (origin, direction) = screen_ray(camera, pointer, rect, ortho, focal);
        let origin = add(bounds.0, mul(origin, bounds.1 * 0.5));
        let denominator = dot(normal, direction);
        if denominator.abs() < 0.08 {
            return None;
        }
        let distance = dot(sub(model.position(), origin), normal) / denominator;
        let offset = sub(add(origin, mul(direction, distance)), model.position());
        (dot(offset, offset) > 1e-12).then(|| unit(offset))
    };
    if let (Some(start), Some(end)) = (intersection(from), intersection(to)) {
        return dot(normal, cross(start, end))
            .atan2(dot(start, end))
            .to_degrees();
    }
    // Near an edge-on ring, use its projected tangent instead of an unstable plane intersection.
    let projection = |p| {
        project(
            camera,
            mul(sub(p, bounds.0), 2. / bounds.1),
            rect,
            ortho,
            focal,
        )
    };
    let points = ring(
        model,
        axis,
        ring_radius(camera, model.position(), bounds, rect, ortho, focal),
    )
    .map(projection);
    let tangent = points
        .windows(2)
        .filter_map(|edge| {
            let (a, b) = (edge[0]?, edge[1]?);
            let direction = b - a;
            (direction.length() > 0.1)
                .then(|| (segment_distance(from, a, b), direction.normalized()))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|v| v.1)
        .unwrap_or(egui::vec2(1., 0.));
    (to - from).dot(tangent) / 70. * 180. / std::f32::consts::PI
}
fn trackball(camera: &Camera, degrees: V3, delta: egui::Vec2) -> V3 {
    let length = delta.length();
    if length < 1e-5 {
        return degrees;
    }
    let axis = unit(unrotate(camera, [delta.y, delta.x, 0.]));
    let (s, c) = (length * 0.01).sin_cos();
    let mut columns = [[0.; 3]; 3];
    for (i, column) in columns.iter_mut().enumerate() {
        let mut basis = [0.; 3];
        basis[i] = 1.;
        let v = models::rotate_vector(basis, degrees);
        *column = add(
            add(mul(v, c), mul(cross(axis, v), s)),
            mul(axis, dot(axis, v) * (1. - c)),
        );
    }
    let y = (-columns[0][2]).clamp(-1., 1.).asin();
    let (x, z) = if y.cos().abs() > 1e-5 {
        (
            columns[1][2].atan2(columns[2][2]),
            columns[0][1].atan2(columns[0][0]),
        )
    } else {
        (0., (-columns[1][0]).atan2(columns[1][1]))
    };
    [x.to_degrees(), y.to_degrees(), z.to_degrees()]
}
impl BeaverApp {
    pub(crate) fn models_panel(&mut self, ui: &mut egui::Ui) {
        if !self.import_in_progress() && models::ensure(&mut self.doc) {
            self.unsaved = true;
        }
        let groups = models::all(&self.doc);
        section(ui, "MODELS");
        if !self.import_in_progress() {
            controls::menu(ui, "Add image layer", |ui| {
                for (label, kind) in [
                    ("Matte painting…", plates::Kind::Matte),
                    ("2D effect…", plates::Kind::Effect),
                ] {
                    if ui.button(label).clicked() {
                        ui.close();
                        self.add_image_layer(kind);
                    }
                }
            });
        }
        ui.add_enabled_ui(!self.import_in_progress(), |ui| {
            egui::ScrollArea::vertical()
                .id_salt("models")
                .max_height(140.)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for model in &groups {
                        if workspace::scene_row(
                            ui,
                            self.selected_model == Some(model.id),
                            &model.name,
                        )
                        .clicked()
                        {
                            self.select_model(model.id);
                        }
                    }
                });
            if let Some(model) = groups.iter().find(|m| Some(m.id) == self.selected_model) {
                ui.separator();
                section(ui, "MODEL TRANSFORM");
                let mut name = model.name.clone();
                if ui
                    .add(egui::TextEdit::singleline(&mut name).desired_width(f32::INFINITY))
                    .on_hover_text("Model name")
                    .changed()
                {
                    models::rename(&mut self.doc, model.id, &name);
                    self.unsaved = true;
                }
                ui.columns(3, |columns| {
                    for (ui, (tool, label, help)) in columns.iter_mut().zip([
                        (
                            ModelTool::Move,
                            "Move",
                            "W · Drag an arrow to move on one axis.",
                        ),
                        (
                            ModelTool::Rotate,
                            "Rotate",
                            "E · Drag a ring to rotate on one axis.",
                        ),
                        (
                            ModelTool::Scale,
                            "Scale",
                            "R · Drag the center handle to scale uniformly.",
                        ),
                    ]) {
                        if ui
                            .add_sized(
                                [ui.available_width(), 26.],
                                egui::Button::new(label)
                                    .selected(self.model_tool == tool)
                                    .truncate(),
                            )
                            .on_hover_text(help)
                            .clicked()
                        {
                            self.model_tool = tool;
                        }
                    }
                });
                if let Some(index) = self.doc.materials.iter().position(|material| {
                    plates::is_plate(material)
                        && models::read(material).is_some_and(|owner| owner.id == model.id)
                }) {
                    let material = &mut self.doc.materials[index];
                    let mut opacity = input(material, "geometry_opacity", [1.; 3])[0];
                    ui.label("Layer opacity");
                    if controls::slider(ui, egui::Slider::new(&mut opacity, 0.0..=1.0)).changed() {
                        set_input(material, "geometry_opacity", [opacity; 3]);
                        self.dirty = true;
                        self.unsaved = true;
                    }
                    if controls::button(ui, "Remove image layer").clicked() {
                        self.doc.remove_material_geometry(index);
                        self.assets.materials.remove(index);
                        self.selected = 0;
                        self.selected_model = None;
                        self.map_previews.clear();
                        self.dirty = true;
                        self.unsaved = true;
                        return;
                    }
                }
                let mut position = model.position();
                let mut rotation = model.rotation;
                let mut scale = model.scale;
                let mut changed = false;
                let (label, values, speed, range) = match self.model_tool {
                    ModelTool::Move => (
                        "POSITION",
                        &mut position,
                        self.doc.bounds().1 as f64 * 0.002,
                        -1e10..=1e10,
                    ),
                    ModelTool::Rotate => {
                        ("ROTATION / DEGREES", &mut rotation, 0.5, -36000.0..=36000.0)
                    }
                    ModelTool::Scale => ("SCALE", &mut scale, 0.01, 0.0001..=10000.0),
                };
                section(ui, label);
                ui.columns(3, |columns| {
                    for (axis, (ui, label)) in columns.iter_mut().zip(["X", "Y", "Z"]).enumerate() {
                        ui.small(label);
                        changed |= ui
                            .add_sized(
                                [ui.available_width(), 24.],
                                egui::DragValue::new(&mut values[axis])
                                    .speed(speed)
                                    .range(range.clone()),
                            )
                            .on_hover_text(format!("{label} · Drag or click to edit"))
                            .changed();
                    }
                });
                if self.model_tool == ModelTool::Rotate {
                    let mut step = self.number("rustRotationStep", 15.).clamp(0.1, 180.);
                    if controls::row(
                        ui,
                        egui::DragValue::new(&mut step)
                            .range(0.1..=180.)
                            .speed(0.5)
                            .prefix("Rotation step ")
                            .suffix("°"),
                    )
                    .changed()
                    {
                        self.settings["rustRotationStep"] = json!(step);
                        self.unsaved = true;
                    }
                    ui.columns(3, |columns| {
                        for (axis, (ui, label)) in
                            columns.iter_mut().zip(["X", "Y", "Z"]).enumerate()
                        {
                            ui.columns(2, |columns| {
                                for column in columns.iter_mut() {
                                    column.spacing_mut().button_padding.x = 2.;
                                }
                                if controls::button(&mut columns[0], format!("{label}−")).clicked()
                                {
                                    rotation[axis] -= step;
                                    changed = true;
                                }
                                if controls::button(&mut columns[1], "+")
                                    .on_hover_text(format!("Rotate +{step}° about {label}"))
                                    .clicked()
                                {
                                    rotation[axis] += step;
                                    changed = true;
                                }
                            });
                        }
                    });
                }
                let reset = match self.model_tool {
                    ModelTool::Move => "Reset position",
                    ModelTool::Rotate => "Reset rotation",
                    ModelTool::Scale => "Reset scale",
                };
                if ui
                    .add_sized([ui.available_width(), 26.], egui::Button::new(reset))
                    .clicked()
                {
                    match self.model_tool {
                        ModelTool::Move => position = model.pivot,
                        ModelTool::Rotate => rotation = [0.; 3],
                        ModelTool::Scale => scale = [1.; 3],
                    };
                    changed = true;
                }
                if changed {
                    self.transform_model(model.id, position, rotation, scale);
                }
            }
        });
    }
    fn add_image_layer(&mut self, kind: plates::Kind) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Image layer", &["png", "jpg", "jpeg", "tif", "tiff"])
            .pick_file()
        else {
            return;
        };
        let options = self.output_options();
        let aspect = self.output_aspect();
        match plates::add_plate(&mut self.doc, &self.camera, &options, aspect, kind, &path) {
            Ok(id) => {
                self.select_model(id);
                self.assets = SceneAssets::new(&self.doc);
                self.dirty = true;
                self.unsaved = true;
                self.status = "Added image layer".into();
            }
            Err(error) => self.status = format!("Could not add image layer: {error}"),
        }
    }

    fn select_model(&mut self, id: u64) {
        self.selected_model = Some(id);
        self.selected_light = None;
        self.light_drag = None;
        if let Some(index) = self
            .doc
            .materials
            .iter()
            .position(|m| models::read(m).is_some_and(|m| m.id == id))
        {
            self.selected = index;
        }
    }
    fn transform_model(&mut self, id: u64, position: V3, rotation: V3, scale: V3) {
        match models::set_transform(&mut self.doc, id, position, rotation, scale) {
            Ok(true) => {
                self.dirty = true;
                self.unsaved = true;
            }
            Ok(false) => {}
            Err(error) => self.status = error,
        }
    }
    pub(crate) fn interact_models(
        &mut self,
        ui: &egui::Ui,
        rect: egui::Rect,
        response: &egui::Response,
    ) -> bool {
        if self.usd_job.is_some() {
            self.model_drag = None;
            return false;
        }
        if self.light_drag.is_some() {
            return false;
        }
        let groups = models::all(&self.doc);
        if groups.is_empty() {
            return false;
        }
        let bounds = self.doc.bounds();
        let (center, extent) = bounds;
        let ortho = self.settings["orthographic"] == true;
        let focal = self.output_options().focal;
        let camera = self.camera.clone();
        let projection = |p| {
            project(
                &camera,
                mul(sub(p, center), 2. / extent),
                rect,
                ortho,
                focal,
            )
        };
        let mut consumed = self.model_drag.is_some();
        if (response.clicked() || response.drag_started_by(egui::PointerButton::Primary))
            && let Some(pointer) =
                ui.input(|i| i.pointer.press_origin().or(i.pointer.interact_pos()))
        {
            let selected = groups.iter().find(|m| Some(m.id) == self.selected_model);
            let mut handle = None;
            if let Some(model) = selected
                && let Some(origin) = projection(model.position())
            {
                if origin.distance(pointer) <= 10. {
                    handle = Some((model.id, None));
                } else if self.model_tool == ModelTool::Rotate {
                    let radius =
                        ring_radius(&self.camera, model.position(), bounds, rect, ortho, focal);
                    handle = ring_hit(model, pointer, radius, projection)
                        .map(|axis| (model.id, Some(axis)));
                } else {
                    for axis in 0..3 {
                        let end = add(
                            model.position(),
                            mul(axis_direction(model, self.model_tool, axis), extent * 0.32),
                        );
                        if let Some(end) = projection(end).and_then(|p| handle_end(origin, p))
                            && segment_distance(pointer, origin + (end - origin) * 0.2, end) < 9.
                        {
                            handle = Some((model.id, Some(axis)));
                            break;
                        }
                    }
                }
            }
            let over_light = editor_lights::all(&self.doc)
                .iter()
                .any(|(_, l)| projection(l.position).is_some_and(|p| p.distance(pointer) < 14.));
            if handle.is_none()
                && !over_light
                && let Some(model) = groups
                    .iter()
                    .find(|m| projection(m.position()).is_some_and(|p| p.distance(pointer) < 10.))
            {
                handle = Some((model.id, None));
            }
            if let Some((id, axis)) = handle {
                self.select_model(id);
                consumed = true;
                if response.drag_started_by(egui::PointerButton::Primary) {
                    self.model_drag = Some(ModelDrag {
                        id,
                        original: groups.iter().find(|m| m.id == id).unwrap().clone(),
                        pointer,
                        axis,
                        tool: self.model_tool,
                        cancelled: false,
                    });
                }
            } else if response.clicked() && !over_light {
                let (origin, direction) = screen_ray(&self.camera, pointer, rect, ortho, focal);
                self.selected_model = models::pick(
                    &self.doc,
                    &self.assets,
                    add(center, mul(origin, extent * 0.5)),
                    direction,
                );
                if let Some(id) = self.selected_model {
                    self.select_model(id);
                    consumed = true;
                }
            }
        }
        if let Some(drag) = &self.model_drag {
            if drag.cancelled {
                if !ui.input(|i| i.pointer.primary_down()) {
                    self.model_drag = None;
                }
                return true;
            }
            let mut position = drag.original.position();
            let mut rotation = drag.original.rotation;
            let mut scale = drag.original.scale;
            let cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
            if !cancel && let Some(pointer) = ui.input(|i| i.pointer.interact_pos()) {
                let delta = pointer - drag.pointer;
                let normalized = mul(sub(position, center), 2. / extent);
                match drag.tool {
                    ModelTool::Move => {
                        if let Some(axis) = drag.axis {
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
                                axis_parameter(
                                    &self.camera,
                                    normalized,
                                    pointer,
                                    rect,
                                    ortho,
                                    focal,
                                    axis,
                                ),
                            ) {
                                position[axis] += (current - start) * extent * 0.5;
                            }
                        } else {
                            let depth = if ortho {
                                self.camera.distance
                            } else {
                                self.camera.distance - rotate(&self.camera, normalized)[2]
                            };
                            let factor = rect.height() * (focal / 50.) * 1.5;
                            position = add(
                                position,
                                mul(
                                    unrotate(
                                        &self.camera,
                                        [delta.x * depth / factor, -delta.y * depth / factor, 0.],
                                    ),
                                    extent * 0.5,
                                ),
                            );
                        }
                    }
                    ModelTool::Rotate => {
                        if let Some(axis) = drag.axis {
                            let angle = ring_delta(
                                &drag.original,
                                axis,
                                drag.pointer,
                                pointer,
                                GizmoView {
                                    camera: &self.camera,
                                    bounds,
                                    rect,
                                    ortho,
                                    focal,
                                },
                            );
                            rotation[axis] += if ui.input(|i| i.modifiers.shift) {
                                (angle / 15.).round() * 15.
                            } else {
                                angle
                            };
                        } else {
                            rotation = trackball(&self.camera, rotation, delta);
                        }
                    }
                    ModelTool::Scale => {
                        let amount = if let Some(axis) = drag.axis {
                            let origin = projection(position);
                            let end = projection(add(
                                position,
                                mul(
                                    axis_direction(&drag.original, ModelTool::Scale, axis),
                                    extent * 0.32,
                                ),
                            ));
                            if let (Some(a), Some(b)) = (origin, end) {
                                delta.dot((b - a).normalized()) / 100.
                            } else {
                                0.
                            }
                        } else {
                            (delta.x - delta.y) / 100.
                        };
                        let factor = amount.exp();
                        for (axis, value) in scale.iter_mut().enumerate() {
                            if drag.axis.is_none() || drag.axis == Some(axis) {
                                *value = (*value * factor).clamp(0.0001, 10000.);
                            }
                        }
                    }
                }
            }
            let id = drag.id;
            self.transform_model(id, position, rotation, scale);
            if cancel {
                self.model_drag.as_mut().unwrap().cancelled = true;
            }
            if response.drag_stopped_by(egui::PointerButton::Primary)
                || !ui.input(|i| i.pointer.primary_down())
            {
                self.model_drag = None;
            }
        }
        consumed
    }
    pub(crate) fn draw_models(&self, ui: &egui::Ui, rect: egui::Rect) {
        let groups = models::all(&self.doc);
        if groups.is_empty() {
            return;
        }
        let bounds = self.doc.bounds();
        let (center, extent) = bounds;
        let o = self.output_options();
        let projection = |p| {
            project(
                &self.camera,
                mul(sub(p, center), 2. / extent),
                rect,
                o.ortho,
                o.focal,
            )
        };
        let painter = ui.painter().with_clip_rect(rect);
        let colors = [
            Color32::from_rgb(245, 85, 85),
            Color32::from_rgb(90, 220, 120),
            Color32::from_rgb(90, 150, 255),
        ];
        for model in groups {
            let Some(origin) = projection(model.position()) else {
                continue;
            };
            let selected = self.selected_model == Some(model.id);
            let color = if selected {
                ACCENT
            } else {
                Color32::from_gray(140)
            };
            painter.rect_stroke(
                egui::Rect::from_center_size(origin, egui::vec2(10., 10.)),
                1.,
                egui::Stroke::new(1_f32, color),
                egui::StrokeKind::Middle,
            );
            if !selected {
                continue;
            }
            painter.text(
                origin + egui::vec2(10., 14.),
                egui::Align2::LEFT_TOP,
                &model.name,
                egui::FontId::proportional(12.),
                ACCENT,
            );
            let corners = model.corners().map(projection);
            for i in 0..8 {
                for axis in 0..3 {
                    let other = i ^ (1 << axis);
                    if other > i
                        && let (Some(a), Some(b)) = (corners[i], corners[other])
                    {
                        painter.line_segment(
                            [a, b],
                            egui::Stroke::new(1_f32, ACCENT.gamma_multiply(0.6)),
                        );
                    }
                }
            }
            for (axis, color) in colors.into_iter().enumerate() {
                if self.model_tool == ModelTool::Rotate {
                    let radius = ring_radius(
                        &self.camera,
                        model.position(),
                        bounds,
                        rect,
                        o.ortho,
                        o.focal,
                    );
                    let points = ring(&model, axis, radius).map(projection);
                    for edge in points.windows(2) {
                        if let (Some(a), Some(b)) = (edge[0], edge[1]) {
                            painter.line_segment([a, b], egui::Stroke::new(2_f32, color));
                        }
                    }
                } else {
                    let end = add(
                        model.position(),
                        mul(axis_direction(&model, self.model_tool, axis), extent * 0.32),
                    );
                    if let Some(end) = projection(end).and_then(|p| handle_end(origin, p)) {
                        if self.model_tool == ModelTool::Move {
                            painter.arrow(origin, end - origin, egui::Stroke::new(3_f32, color));
                        } else {
                            painter.line_segment([origin, end], egui::Stroke::new(3_f32, color));
                            painter.rect_filled(
                                egui::Rect::from_center_size(end, egui::vec2(9., 9.)),
                                1.,
                                color,
                            );
                        }
                        painter.text(
                            end,
                            egui::Align2::LEFT_BOTTOM,
                            ["X", "Y", "Z"][axis],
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
pub(crate) mod tests {
    use super::*;
    pub(crate) fn app() -> BeaverApp {
        let mut doc = Document::sphere();
        models::ensure(&mut doc);
        let assets = SceneAssets::new(&doc);
        BeaverApp {
            timeline: Default::default(),
            preferences: Default::default(),
            lighting_preset_name: String::new(),
            saved_view: None,
            project_path: None,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            spacemouse: None,
            selected_model: Some(0),
            model_drag: None,
            model_tool: ModelTool::Move,
            selected_light: None,
            light_drag: None,
            usd_backup: None,
            usd_job: None,
            local_import: None,
            append_import: false,
            painter_retry: None,
            send: Default::default(),
            usd_request: json!({}),
            render_devices: Vec::new(),
            doc,
            assets,
            settings: settings(),
            camera: Camera::default(),
            selected: 0,
            status: String::new(),
            texture: None,
            file_drop_position: None,
            imager_cache: Default::default(),
            map_previews: Default::default(),
            dirty: false,
            wire: false,
            grid: true,
            show_viewport: true,
            show_render: true,
            viewport_fullscreen: None,
            panel_layout: Default::default(),
            plugins: plugins::Plugins::load(None),
            reveal_panel: None,
            search: String::new(),
            light_angle: 0.8,
            unsaved: false,
            motion_reference: None,
            shutter_geometry: None,
            preview_job: None,
            output_job: None,
            output_completion: None,
            sequence_export: Default::default(),
            output_texture: None,
            output_image: None,
            output_alpha: None,
            output_linear: None,
            output_progress: None,
            plugin_render: None,
            output_cancelling: false,
            path_texture: None,
            raw_texture: None,
            raw_compare: false,
            idle_since: std::time::Instant::now(),
            preview_error_reported: false,
        }
    }
    fn input_frame(app: &mut BeaverApp, ctx: &egui::Context, events: Vec<egui::Event>) -> bool {
        let mut consumed = false;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000., 800.),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let rect =
                        egui::Rect::from_min_size(egui::pos2(100., 100.), egui::vec2(800., 600.));
                    let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
                    consumed = app.interact_models(ui, rect, &response);
                    if !consumed && response.dragged_by(egui::PointerButton::Primary) {
                        app.camera.yaw += ui.input(|i| i.pointer.delta().x) * 0.008;
                    }
                });
            },
        );
        consumed
    }
    #[test]
    fn egui_drag_moves_model_and_escape_restores_it_without_orbiting() {
        let mut app = app();
        let ctx = egui::Context::default();
        let original = models::all(&app.doc)[0].position();
        let yaw = app.camera.yaw;
        let start = egui::pos2(500., 400.);
        let end = start + egui::vec2(40., 30.);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        input_frame(&mut app, &ctx, vec![]);
        input_frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(start), button(start, true)],
        );
        assert!(input_frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(end)]
        ));
        assert_ne!(models::all(&app.doc)[0].position(), original);
        assert_eq!(app.camera.yaw, yaw);
        assert!(input_frame(
            &mut app,
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE
            }]
        ));
        let restored = models::all(&app.doc)[0].position();
        assert!(dot(sub(restored, original), sub(restored, original)) < 1e-10);
        input_frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(end + egui::vec2(20., 0.))],
        );
        input_frame(&mut app, &ctx, vec![button(end, false)]);
        assert_eq!(app.camera.yaw, yaw);
        assert!(app.model_drag.is_none());
    }

    #[test]
    fn egui_axis_drag_changes_only_its_world_axis() {
        let rect = egui::Rect::from_min_size(egui::pos2(100., 100.), egui::vec2(800., 600.));
        for axis in 0..3 {
            let mut app = app();
            let ctx = egui::Context::default();
            let yaw = app.camera.yaw;
            let origin = project(&app.camera, [0.; 3], rect, false, 50.).unwrap();
            let mut step = [0.; 3];
            step[axis] = 0.64;
            let handle = handle_end(
                origin,
                project(&app.camera, step, rect, false, 50.).unwrap(),
            )
            .unwrap();
            let start = origin + (handle - origin) * 0.6;
            let end = start + (handle - origin).normalized() * 25.;
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            input_frame(&mut app, &ctx, vec![]);
            input_frame(
                &mut app,
                &ctx,
                vec![egui::Event::PointerMoved(start), button(start, true)],
            );
            assert!(input_frame(
                &mut app,
                &ctx,
                vec![egui::Event::PointerMoved(end)]
            ));
            input_frame(&mut app, &ctx, vec![button(end, false)]);
            let position = models::all(&app.doc)[0].position();
            assert!(position[axis].abs() > 0.01, "{axis}: {position:?}");
            for (other, value) in position.iter().enumerate() {
                if other != axis {
                    assert!(value.abs() < 1e-5);
                }
            }
            assert_eq!(app.camera.yaw, yaw);
            assert!(app.model_drag.is_none());
        }
    }

    #[test]
    fn egui_scale_supports_uniform_and_axis_scaling_and_cancel() {
        let rect = egui::Rect::from_min_size(egui::pos2(100., 100.), egui::vec2(800., 600.));
        for axis in [None, Some(0)] {
            let mut app = app();
            app.model_tool = ModelTool::Scale;
            let ctx = egui::Context::default();
            let model = models::all(&app.doc)[0].clone();
            let yaw = app.camera.yaw;
            let origin = project(&app.camera, [0.; 3], rect, false, 50.).unwrap();
            let (start, end) = if axis.is_some() {
                let end = handle_end(
                    origin,
                    project(&app.camera, [0.64, 0., 0.], rect, false, 50.).unwrap(),
                )
                .unwrap();
                (
                    origin + (end - origin) * 0.65,
                    origin + (end - origin) * 0.65 + (end - origin).normalized() * 35.,
                )
            } else {
                (origin, origin + egui::vec2(35., -20.))
            };
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            input_frame(&mut app, &ctx, vec![]);
            input_frame(
                &mut app,
                &ctx,
                vec![egui::Event::PointerMoved(start), button(start, true)],
            );
            assert!(input_frame(
                &mut app,
                &ctx,
                vec![egui::Event::PointerMoved(end)]
            ));
            let scaled = models::all(&app.doc)[0].clone();
            assert!(scaled.scale[0] > 1.1);
            if axis.is_some() {
                assert_eq!(&scaled.scale[1..], &[1., 1.]);
            } else {
                assert_eq!(scaled.scale, [scaled.scale[0]; 3]);
            }
            assert_eq!(scaled.position(), model.position());
            assert_eq!(scaled.rotation, model.rotation);
            assert_eq!(app.camera.yaw, yaw);
            input_frame(
                &mut app,
                &ctx,
                vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            input_frame(&mut app, &ctx, vec![button(end, false)]);
            assert_eq!(models::all(&app.doc)[0].scale, [1.; 3]);
            assert_eq!(app.camera.yaw, yaw);
        }
    }
    #[test]
    fn egui_rotation_ring_changes_only_selected_angle() {
        let rect = egui::Rect::from_min_size(egui::pos2(100., 100.), egui::vec2(800., 600.));
        for axis in 0..3 {
            let mut app = app();
            app.model_tool = ModelTool::Rotate;
            let ctx = egui::Context::default();
            let model = models::all(&app.doc)[0].clone();
            let bounds = app.doc.bounds();
            let yaw = app.camera.yaw;
            let projection = |p| {
                project(
                    &app.camera,
                    mul(sub(p, bounds.0), 2. / bounds.1),
                    rect,
                    false,
                    50.,
                )
            };
            let radius = ring_radius(&app.camera, model.position(), bounds, rect, false, 50.);
            let points = ring(&model, axis, radius).map(projection);
            let (start, end) = (1..60)
                .filter_map(|i| {
                    let start = points[i]?;
                    let end = points[(i + 4) % 64]?;
                    (start.distance(end) > 15.
                        && ring_hit(&model, start, radius, projection) == Some(axis))
                    .then_some((start, end))
                })
                .next()
                .expect("A visible isolated ring segment");
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            input_frame(&mut app, &ctx, vec![]);
            input_frame(
                &mut app,
                &ctx,
                vec![egui::Event::PointerMoved(start), button(start, true)],
            );
            assert!(input_frame(
                &mut app,
                &ctx,
                vec![egui::Event::PointerMoved(end)]
            ));
            input_frame(&mut app, &ctx, vec![button(end, false)]);
            let rotated = models::all(&app.doc)[0].clone();
            assert!(
                rotated.rotation[axis].abs() > 1.,
                "{axis}: {:?}",
                rotated.rotation
            );
            for (other, value) in rotated.rotation.iter().enumerate() {
                if other != axis {
                    assert_eq!(*value, 0.);
                }
            }
            assert_eq!(rotated.position(), model.position());
            assert_eq!(rotated.scale, [1.; 3]);
            assert_eq!(app.camera.yaw, yaw);
        }
    }

    #[test]
    fn picking_ray_matches_camera_projection_for_both_projections() {
        let rect = egui::Rect::from_min_size(egui::pos2(100., 60.), egui::vec2(800., 600.));
        let camera = Camera {
            pan: [0.3, -0.2],
            target: [0.4, -0.5, 0.7],
            ..Default::default()
        };
        let position = [0.7, -0.1, 0.4];
        for ortho in [false, true] {
            let screen = project(&camera, position, rect, ortho, 70.).unwrap();
            let (origin, direction) = screen_ray(&camera, screen, rect, ortho, 70.);
            assert!(dot(unit(sub(position, origin)), direction) > 0.99999);
        }
    }
}
