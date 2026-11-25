use super::*;
use std::{
    path::Path,
    sync::{Arc, Weak},
};

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "tif", "tiff", "hdr", "exr"];

pub(crate) fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            IMAGE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
        })
}

pub(crate) fn file_drop_position(ctx: &egui::Context, frame: &eframe::Frame) -> Option<egui::Pos2> {
    let (hovering, dropping, pointer) = ctx.input(|input| {
        (
            !input.raw.hovered_files.is_empty(),
            !input.raw.dropped_files.is_empty(),
            input.pointer.hover_pos(),
        )
    });
    if !hovering && !dropping {
        return None;
    }

    #[cfg(target_os = "macos")]
    {
        // AppKit file drags do not send winit cursor-motion events during the drag.
        if hovering && !dropping {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }
        macos_drag_position(ctx, frame).or(pointer)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = frame;
        pointer
    }
}

#[cfg(target_os = "macos")]
fn macos_drag_position(ctx: &egui::Context, frame: &eframe::Frame) -> Option<egui::Pos2> {
    use objc2_app_kit::NSView;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let RawWindowHandle::AppKit(handle) = frame.window_handle().ok()?.as_raw() else {
        return None;
    };
    // eframe updates on the main thread and the window handle keeps the view valid.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let window = view.window()?;
    let point = view.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
    let bounds = view.bounds();
    let x = point.x - bounds.origin.x;
    let y = point.y - bounds.origin.y;
    let y = if view.isFlipped() {
        y
    } else {
        bounds.size.height - y
    };
    let scale = ctx
        .input(|input| input.viewport().native_pixels_per_point)
        .unwrap_or(1.)
        / ctx.pixels_per_point();
    Some(egui::pos2(x as f32 * scale, y as f32 * scale))
}

pub(crate) struct MapPreview {
    source: Weak<ImageMap>,
    texture: egui::TextureHandle,
}

impl BeaverApp {
    pub(crate) fn texture_controls(&mut self, ui: &mut egui::Ui, key: &'static str, title: &str) {
        let texture = &self.doc.materials[self.selected]["inputs"][key]["texture"];
        let has_map = texture.is_object();
        let name = texture["filename"]
            .as_str()
            .unwrap_or(if has_map {
                "Embedded image"
            } else {
                "Drop image"
            })
            .to_owned();
        let srgb = texture["colorSpace"].as_str() == Some("sRGB");
        self.update_map_preview(ui.ctx(), key, srgb);

        let mut choose_file = false;
        let row = ui
            .horizontal(|ui| {
                let preview = self.map_previews.get(key);
                let size = egui::Vec2::splat(44.);
                let response = ui
                    .scope(|ui| {
                        ui.spacing_mut().button_padding = egui::Vec2::splat(1.);
                        if let Some(preview) = preview {
                            ui.add_sized(
                                size,
                                egui::Button::new(
                                    egui::Image::new(&preview.texture)
                                        .max_size(size - egui::Vec2::splat(2.)),
                                ),
                            )
                        } else {
                            ui.add_sized(
                                size,
                                egui::Button::new(
                                    RichText::new(if has_map { "!" } else { "+" }).size(20.),
                                ),
                            )
                        }
                    })
                    .inner;
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Button,
                        ui.is_enabled(),
                        format!("Browse for {title} map"),
                    )
                });
                choose_file = response
                    .on_hover_text(format!(
                        "Drop an image here or click to browse for the {title} map"
                    ))
                    .clicked();
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 2.;
                    ui.add(egui::Label::new(RichText::new(title).strong()).truncate());
                    ui.add(egui::Label::new(RichText::new(&name).small().weak()).truncate())
                        .on_hover_text(&name);
                    if has_map {
                        let settings = controls::button(ui, "Map settings");
                        egui::Popup::menu(&settings)
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                            .show(|ui| {
                                ui.set_width(225.);
                                controls::tint(ui, controls::MATERIAL);
                                self.texture_settings(ui, key);
                                ui.separator();
                                if controls::action(
                                    ui,
                                    true,
                                    controls::REMOVE,
                                    egui::Button::new("Remove map"),
                                )
                                .clicked()
                                {
                                    self.doc.materials[self.selected]["inputs"][key]
                                        .as_object_mut()
                                        .unwrap()
                                        .remove("texture");
                                    if key == "geometry_normal" {
                                        set_input(
                                            &mut self.doc.materials[self.selected],
                                            key,
                                            [0., 0., 1.],
                                        );
                                    }
                                    self.assets = SceneAssets::new(&self.doc);
                                    self.dirty = true;
                                    self.unsaved = true;
                                    ui.close();
                                }
                            });
                    }
                });
            })
            .response;

        if ui.is_enabled()
            && self.file_drop_position.is_some_and(|position| {
                row.rect.intersect(ui.clip_rect()).contains(position)
                    && ui.ctx().layer_id_at(position) == Some(ui.layer_id())
            })
        {
            if ui.input(|input| !input.raw.hovered_files.is_empty()) {
                ui.painter().rect_stroke(
                    row.rect.expand(2.),
                    4.,
                    egui::Stroke::new(1_f32, ACCENT),
                    egui::StrokeKind::Inside,
                );
            }
            let image = ui.input_mut(|input| {
                // Leave scene formats in the queue for the workspace importer.
                let files = &mut input.raw.dropped_files;
                let index = files
                    .iter()
                    .position(|file| file.path.as_deref().is_some_and(is_image_path))?;
                let path = files.remove(index).path;
                files.retain(|file| !file.path.as_deref().is_some_and(is_image_path));
                path
            });
            if let Some(path) = image {
                self.load_map(key, title, &path);
                return;
            }
        }

        if choose_file
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("Texture image", IMAGE_EXTENSIONS)
                .pick_file()
        {
            self.load_map(key, title, &path);
        }
    }

    fn load_map(&mut self, key: &str, title: &str, path: &Path) {
        match attach_texture(&mut self.doc.materials[self.selected], key, path) {
            Ok(()) => {
                self.assets = SceneAssets::new(&self.doc);
                self.dirty = true;
                self.unsaved = true;
                self.status = format!("Loaded {title} map");
            }
            Err(error) => self.status = format!("Could not load {title} map: {error}"),
        }
    }

    fn update_map_preview(&mut self, ctx: &egui::Context, key: &'static str, srgb: bool) {
        let Some(binding) = self
            .assets
            .materials
            .get(self.selected)
            .and_then(|maps| maps.get(key))
        else {
            self.map_previews.remove(key);
            return;
        };
        let (image, _, _) = binding.gpu_binding();
        let source = Arc::downgrade(image);
        if self
            .map_previews
            .get(key)
            .is_some_and(|cached| cached.source.ptr_eq(&source))
        {
            return;
        }
        let scale = 96. / image.width.max(image.height) as f32;
        let width = (image.width as f32 * scale).round().max(1.) as usize;
        let height = (image.height as f32 * scale).round().max(1.) as usize;
        let pixels = (0..height)
            .flat_map(|y| {
                (0..width).map(move |x| {
                    let pixel = image
                        .texel((y * image.height / height) * image.width + x * image.width / width);
                    let rgb = std::array::from_fn::<_, 3, _>(|i| {
                        let value = pixel[i].clamp(0., 1.);
                        if srgb {
                            egui::ecolor::gamma_u8_from_linear_f32(value)
                        } else {
                            (255. * value).round() as u8
                        }
                    });
                    egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2])
                })
            })
            .collect();
        let texture = ctx.load_texture(
            key,
            egui::ColorImage::new([width, height], pixels),
            egui::TextureOptions::LINEAR,
        );
        self.map_previews
            .insert(key, MapPreview { source, texture });
    }

    fn texture_settings(&mut self, ui: &mut egui::Ui, key: &str) {
        if self.doc.materials[self.selected]["inputs"][key]["texture"].is_object() {
            let texture = &mut self.doc.materials[self.selected]["inputs"][key]["texture"];
            let mut changed = false;
            let mut decode_again = false;
            let mut channel = texture["channel"].as_u64().unwrap_or(4);
            egui::ComboBox::from_id_salt((key, "channel"))
                .width(ui.available_width())
                .selected_text(["Red", "Green", "Blue", "Alpha", "RGB"][channel.min(4) as usize])
                .show_ui(ui, |ui| {
                    for (i, name) in ["Red", "Green", "Blue", "Alpha", "RGB"].iter().enumerate() {
                        changed |= ui.selectable_value(&mut channel, i as u64, *name).changed();
                    }
                });
            if changed {
                texture["channel"] = json!(channel);
            }
            let mut srgb = texture["colorSpace"].as_str() == Some("sRGB");
            if controls::row(ui, egui::Checkbox::new(&mut srgb, "sRGB color data")).changed() {
                texture["colorSpace"] = json!(if srgb { "sRGB" } else { "linear" });
                changed = true;
                decode_again = true;
            }
            let mut uv = texture["texcoord"].as_u64().unwrap_or(0);
            ui.label("UV set");
            ui.columns(2, |columns| {
                for (i, ui) in (0..2).zip(columns) {
                    if controls::row(ui, egui::Button::new(format!("UV{i}")).selected(uv == i))
                        .clicked()
                        && uv != i
                    {
                        uv = i;
                        texture["texcoord"] = json!(uv);
                        changed = true;
                    }
                }
            });
            for (property, label, default) in [("scale", "Repeat", 1.), ("offset", "Offset", 0.)] {
                ui.label(label);
                ui.columns(2, |columns| {
                    for (axis, ui) in columns.iter_mut().enumerate() {
                        let mut value = texture[property][axis].as_f64().unwrap_or(default) as f32;
                        if controls::row(
                            ui,
                            egui::DragValue::new(&mut value)
                                .speed(0.01)
                                .range(-100.0..=100.0)
                                .prefix(if axis == 0 { "U " } else { "V " }),
                        )
                        .changed()
                        {
                            if !texture[property].is_array() {
                                texture[property] = json!([default, default]);
                            }
                            texture[property][axis] = json!(value);
                            changed = true;
                        }
                    }
                });
            }
            if changed {
                if decode_again || self.assets.materials[self.selected].get(key).is_none() {
                    self.assets = SceneAssets::new(&self.doc);
                } else {
                    self.assets.materials[self.selected]
                        .update_settings(&self.doc.materials[self.selected], key);
                }
                self.dirty = true;
                self.unsaved = true;
            }
        }
    }
}
