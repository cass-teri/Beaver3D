#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod append;
mod assets;
mod benchmark;
mod denoise;
mod distributed;
mod document;
mod editor_lights;
mod emitters;
mod environment_sampling;
mod fbx;
mod goz;
mod gpu;
mod imager;
#[cfg(target_os = "macos")]
mod legacy_archive;
mod light_editor;
#[cfg(target_os = "macos")]
mod macos_open;
mod mesh_import;
mod model_editor;
mod models;
mod obj;
mod openpbr;
mod panel_icons;
mod panel_layout;
mod panel_widgets;
mod panels;
mod pathtrace;
mod plates;
mod plugins;
mod post_process;
mod preferences;
mod process;
mod rebuilt;
mod render_controls;
mod render_job;
mod send;
mod sequence_export;
mod settings_search;
mod shader_presets;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod spacemouse;
mod studio_presets;
mod style_finish;
mod texture_editor;
mod timeline;
mod upsample;
mod usd;
mod viewport;
mod workspace;
use assets::*;
use document::*;
use eframe::egui::{self, Color32, RichText};
use panel_widgets as controls;
use preferences::RecentKind;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};
use viewport::*;
const ACCENT: Color32 = Color32::from_rgb(223, 155, 87);
struct UsdBackup {
    doc: Document,
    assets: SceneAssets,
    settings: Value,
    camera: Camera,
    selected: usize,
    selected_model: Option<u64>,
    selected_light: Option<usize>,
    unsaved: bool,
}
struct BeaverApp {
    timeline: timeline::Timeline,
    selected_model: Option<u64>,
    model_drag: Option<model_editor::ModelDrag>,
    model_tool: model_editor::ModelTool,
    selected_light: Option<usize>,
    light_drag: Option<light_editor::LightDrag>,
    usd_backup: Option<UsdBackup>,
    usd_job: Option<usd::Job>,
    local_import: Option<append::LocalImport>,
    append_import: bool,
    painter_retry: Option<(PathBuf, bool)>,
    send: send::State,
    usd_request: Value,
    preferences: preferences::Preferences,
    lighting_preset_name: String,
    saved_view: Option<Camera>,
    project_path: Option<PathBuf>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    spacemouse: Option<spacemouse::SpaceMouse>,
    render_devices: Vec<std::sync::Arc<gpu::RenderDevice>>,
    doc: Document,
    assets: SceneAssets,
    settings: Value,
    camera: Camera,
    selected: usize,
    status: String,
    texture: Option<egui::TextureHandle>,
    file_drop_position: Option<egui::Pos2>,
    imager_cache: std::cell::RefCell<imager::Cache>,
    map_previews: std::collections::HashMap<&'static str, texture_editor::MapPreview>,
    dirty: bool,
    wire: bool,
    grid: bool,
    show_viewport: bool,
    show_render: bool,
    panel_layout: panel_layout::PanelLayout,
    plugins: plugins::Plugins,
    reveal_panel: Option<panel_layout::Panel>,
    search: String,
    light_angle: f32,
    unsaved: bool,
    motion_reference: Option<std::sync::Arc<pathtrace::info::MotionReference>>,
    shutter_geometry: Option<std::sync::Arc<pathtrace::motion::Geometry>>,
    preview_job: Option<render_job::RenderJob>,
    output_job: Option<render_job::RenderJob>,
    /// Briefly retain the green completion bar while this status is current.
    output_completion: Option<(String, std::time::Instant)>,
    sequence_export: sequence_export::PanelState,
    output_texture: Option<egui::TextureHandle>,
    output_image: Option<egui::ColorImage>,
    output_alpha: Option<Vec<u8>>,
    output_linear: Option<render_job::LinearImage>,
    /// Latest progressive image of the running final render, for plugins.
    output_progress: Option<egui::ColorImage>,
    /// Outcome of the last render a plugin asked for, by request id.
    plugin_render: Option<(u64, Result<(), String>)>,
    output_cancelling: bool,
    path_texture: Option<egui::TextureHandle>,
    raw_texture: Option<egui::TextureHandle>,
    raw_compare: bool,
    idle_since: std::time::Instant,
    preview_error_reported: bool,
}
impl BeaverApp {
    /// Layout tests apply this too: its spacing changes widget sizes.
    pub(crate) fn apply_style(ctx: &egui::Context) {
        ctx.set_theme(egui::Theme::Dark);
        let mut style = (*ctx.style()).clone();
        style.visuals = egui::Visuals::dark();
        style.visuals.panel_fill = Color32::from_rgb(29, 31, 35);
        style.visuals.window_fill = Color32::from_rgb(34, 36, 40);
        style.visuals.extreme_bg_color = Color32::from_rgb(21, 23, 27);
        style.visuals.selection.bg_fill = Color32::from_rgb(82, 62, 43);
        style.visuals.selection.stroke = egui::Stroke::new(1_f32, ACCENT);
        style.visuals.widgets.active.bg_fill = Color32::from_rgb(112, 78, 44);
        style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(59, 62, 69);
        style.spacing.item_spacing = egui::vec2(8., 8.);
        style.spacing.button_padding = egui::vec2(12., 6.);
        ctx.set_style_of(egui::Theme::Dark, style);
    }

    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        panel_icons::install(&cc.egui_ctx);
        Self::apply_style(&cc.egui_ctx);
        let doc = Document::sphere();
        let assets = SceneAssets::new(&doc);
        let preferences = preferences::Preferences::load();
        let mut settings = settings();
        preferences.apply_output(&mut settings);
        let plugins = plugins::Plugins::load(preferences.value("plugins"));
        let mut panel_layout = panel_layout::PanelLayout::load(&preferences);
        panel_layout.add_plugin_panels(plugins.ids().filter(|&id| plugins.is_enabled(id)));
        let app = Self {
            timeline: Default::default(),
            wire: preferences.flag("wireframe", false),
            grid: preferences.flag("compositionGuides", true),
            show_viewport: true,
            show_render: true,
            raw_compare: preferences.flag("rawPreview", false),
            panel_layout,
            plugins,
            preferences,
            lighting_preset_name: String::new(),
            saved_view: None,
            project_path: None,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            spacemouse: spacemouse::SpaceMouse::open(cc.egui_ctx.clone()),
            selected_model: None,
            model_drag: None,
            model_tool: model_editor::ModelTool::Move,
            selected_light: None,
            light_drag: None,
            usd_backup: None,
            usd_job: None,
            local_import: None,
            append_import: false,
            painter_retry: None,
            send: Default::default(),
            usd_request: json!({}),
            render_devices: cc
                .wgpu_render_state
                .as_ref()
                .map_or_else(Vec::new, |state| {
                    gpu::RenderDevice::available(
                        &state.adapter,
                        &state.device,
                        &state.queue,
                        &state.available_adapters,
                    )
                }),
            doc,
            assets,
            settings,
            camera: Camera::default(),
            selected: 0,
            status: "Ready · Drag to orbit / Middle-drag to pan / Scroll to zoom".into(),
            texture: None,
            file_drop_position: None,
            imager_cache: Default::default(),
            map_previews: Default::default(),
            dirty: true,
            reveal_panel: None,
            search: String::new(),
            light_angle: 0.8,
            unsaved: true,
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
            idle_since: std::time::Instant::now(),
            preview_error_reported: false,
        };
        app.warm_render_pipelines();
        app
    }
    fn remember_preference(&mut self, key: &str, value: Value) {
        if let Err(error) = self.preferences.set(key, value) {
            self.status = format!("Could not save preferences: {error}");
        }
    }

    fn set_output_preference(&mut self, key: &str, value: Value) {
        self.settings[key] = value.clone();
        if let Err(error) = self.preferences.set_output(key, value) {
            self.status = format!("Could not save preferences: {error}");
        }
    }

    fn number(&self, key: &str, default: f32) -> f32 {
        setting_value(&self.settings, key)
            .as_f64()
            .or_else(|| self.settings[key].as_f64())
            .unwrap_or(default as f64) as f32
    }
    fn output_aspect(&self) -> f32 {
        let default = if self.settings["rustTraceProjection"] == "panorama"
            || self.settings["rustTraceProjection"] == "stereo"
        {
            2.
        } else {
            1.
        };
        self.number("outputAspectRatio", default).clamp(1., 4.)
    }
    fn camera_optics(&self) -> viewport::CameraOptics {
        use viewport::{CameraOptics, TraceProjection};
        let projection = match self.settings["rustTraceProjection"].as_str() {
            Some("panorama") => TraceProjection::Panorama,
            Some("stereo") => TraceProjection::Stereo,
            _ => TraceProjection::Standard,
        };
        let bounds = (projection == TraceProjection::Stereo
            || self.settings["rustCameraMotionBlur"] == true && self.shutter_geometry.is_some())
        .then(|| self.doc.bounds());
        let scale = bounds.map_or(1., |(_, extent)| 2. / extent);
        let shutter = (self.settings["rustCameraMotionBlur"] == true)
            .then(|| {
                serde_json::from_value::<Camera>(self.settings["rustShutterStartCamera"].clone())
                    .ok()
            })
            .flatten()
            .map(|start| {
                let open = self.number("rustShutterOpen", 0.).clamp(0., 1.);
                let close = self.number("rustShutterClose", 1.).clamp(open, 1.);
                let start = if let (Some(geometry), Some(bounds)) = (&self.shutter_geometry, bounds)
                {
                    geometry.rebase_camera(start, bounds)
                } else {
                    start
                };
                (start, [open, close])
            });
        let lens = self.settings["depthOfField"] == true && self.settings["orthographic"] != true;
        CameraOptics {
            projection,
            eye_separation: self.number("rustStereoSeparation", 0.065).max(0.) * scale,
            convergence: self
                .number("rustStereoConvergence", self.camera.distance / scale)
                .max(0.001)
                * scale,
            aperture_blades: if lens {
                self.number("rustApertureBlades", 0.).clamp(0., 12.) as u32
            } else {
                0
            },
            aperture_aspect: lens.then(|| self.number("rustApertureAspect", 1.).clamp(0.25, 4.)),
            geometry: shutter.as_ref().and(self.shutter_geometry.clone()),
            shutter,
        }
    }

    fn output_options(&self) -> RenderOptions {
        let mut options = self.options();
        options.focal *= self.output_aspect();
        options
    }
    fn restore_imported_camera(&mut self) {
        self.camera = Camera::default();
        if let Some(authored) = Camera::preferred_usd_metadata(&self.doc).cloned() {
            self.use_scene_camera(&authored);
        }
    }

    fn use_scene_camera(&mut self, authored: &Value) {
        if let Some((camera, focal, scale, ortho)) = Camera::from_usd(&self.doc, authored) {
            self.camera = camera;
            self.settings["focalLength"] = json!(focal);
            self.settings["rustCameraFilmScale"] = json!(scale);
            self.settings["orthographic"] = json!(ortho);
            let units = self
                .doc
                .usd
                .as_ref()
                .and_then(|usd| usd["metersPerUnit"].as_f64())
                .unwrap_or(1.);
            self.settings["cameraApertureScale"] = json!(0.1 * units);
            if let Some(distance) = authored["focusDistance"]
                .as_f64()
                .filter(|distance| *distance > 0.)
            {
                self.settings["focusDistance"] = json!(distance * units);
            }
            let f_stop = authored["fStop"].as_f64().filter(|f_stop| *f_stop > 0.);
            self.settings["depthOfField"] = json!(f_stop.is_some() && !ortho);
            self.settings["fStop"] = json!(f_stop);
            self.dirty = true;
            self.unsaved = true;
        } else {
            self.status = "Camera transform or projection cannot be framed".into();
        }
    }

    fn restore_saved_camera(&mut self) {
        if let Ok(camera) = serde_json::from_value::<Camera>(self.settings["rustCamera"].clone()) {
            self.camera = camera;
        } else if let Some((camera, scale)) = Camera::from_legacy(&self.doc, &self.settings) {
            self.camera = camera;
            if let Some(scale) = scale {
                self.settings["rustCameraFilmScale"] = json!(scale);
            }
        } else {
            self.camera = Camera::default();
        }
    }
    fn environment_axes(&self) -> [V3; 3] {
        let matrix = &self.settings["sceneEnvironmentTransform"];
        let mut axes = IDENTITY_AXES;
        if matrix.as_array().is_some_and(|array| array.len() == 16) {
            let row =
                |r: usize| std::array::from_fn(|c| matrix[c * 4 + r].as_f64().unwrap_or(0.) as f32);
            let x = unit(row(0));
            let raw_y = row(1);
            let y = unit(sub(raw_y, mul(x, dot(x, raw_y))));
            let z = unit(cross(x, y));
            if [x, y, z].iter().all(|axis| dot(*axis, *axis) > 0.9) {
                let sign = if dot(z, row(2)) < 0. { -1. } else { 1. };
                axes = [x, y, mul(z, sign)];
            }
        }
        axes
    }

    fn reset_environment_transform(&mut self) {
        self.settings["sceneEnvironmentTint"] = Value::Null;
        self.settings["sceneEnvironmentTransform"] = Value::Null;
        self.settings["sceneEnvironmentIntensity"] = Value::Null;
    }

    fn default_glass_softness(&self) -> f32 {
        if self.settings["caustics"] == true {
            0.
        } else {
            DEFAULT_GLASS_SOFTNESS
        }
    }
    fn imager_white_point(&self) -> V3 {
        std::array::from_fn(|i| {
            self.settings["rustImagerWhitePoint"][i]
                .as_f64()
                .unwrap_or(1.)
                .clamp(0., 1.) as f32
        })
    }

    fn environment_background(&self) -> bool {
        self.settings["rustEnvironmentCameraVisible"]
            .as_bool()
            .unwrap_or_else(|| {
                self.settings["rustEnvironmentBackground"] == true
                    && self.settings["transparent"] != true
            })
    }
    fn options(&self) -> RenderOptions {
        let (directions, enabled, colors) =
            editor_lights::studio_options(&self.doc, &self.camera, self.light_angle);
        let white_point = self.imager_white_point().map(|channel| channel.max(0.05));
        let white_luminance =
            0.2126 * white_point[0] + 0.7152 * white_point[1] + 0.0722 * white_point[2];
        let mut imager = self.imager_cache.borrow_mut();
        let display_transform = match self.settings["viewTransform"].as_str() {
            Some("aces") => imager.display(&self.settings["rustAcesDisplay"]),
            Some("ocio") => imager.display(&self.settings["rustOcioDisplay"]),
            _ => None,
        };
        RenderOptions {
            display_transform,
            display_lut: imager.lut(&self.settings["rustDisplayLut"]),
            lut_strength: self.number("rustDisplayLutStrength", 1.).clamp(0., 1.),
            painted_cinema: self.painted_cinema_options(),
            shader: shader_presets::ShaderPreset::from_setting(&self.settings["rustShaderPreset"]),
            style_strength: self.number("rustStyleFinishStrength", 1.).clamp(0., 1.),
            atmosphere: self
                .number("rustAtmosphereDensity", DEFAULT_HAZE_DENSITY)
                .clamp(0., 0.2),
            transport: self.transport_options(),
            glass_softness: self
                .number("rustGlassSoftness", self.default_glass_softness())
                .clamp(0., 0.5),
            studio_directions: Some(directions),
            studio_colors: colors,
            lens: (self.settings["depthOfField"] == true && self.settings["orthographic"] != true)
                .then(|| {
                    let f_stop = self.number("fStop", 5.6).clamp(0.7, 32.);
                    let (_, extent) = self.doc.bounds();
                    let focus = self
                        .number("focusDistance", self.camera.distance * extent * 0.5)
                        .max(0.0001);
                    let aperture = self.number("focalLength", 50.)
                        * self.number("cameraApertureScale", 0.001)
                        / (2. * f_stop);
                    [aperture * 2. / extent, focus * 2. / extent]
                }),
            ground: None,
            reinhard: self.settings["viewTransform"].as_str() == Some("reinhard"),
            shadow_softness: self.number("shadowSoftness", 0.).clamp(0., 24.) / 100.,
            rim: self.number("rimIntensity", 900.) / 1300. * if enabled[2] { 1. } else { 0. },
            ortho: self.settings["orthographic"].as_bool().unwrap_or(false),
            wire: self.wire,
            exposure: self.number("exposure", 0.),
            gamma: self.number("rustImagerGamma", 1.).clamp(0.25, 4.),
            saturation: self.number("rustImagerSaturation", 1.).clamp(0., 2.),
            white_balance: white_point.map(|channel| white_luminance / channel),
            highlight_compression: self.number("rustImagerHighlights", 0.).clamp(0., 1.),
            camera_optics: self.camera_optics(),
            render_layer: self.settings["rustRenderLayer"].as_str().map(str::to_owned),
            post_process: post_process::Settings {
                bloom: self.number("rustBloom", 0.).clamp(0., 2.),
                glare: self.number("rustGlare", 0.).clamp(0., 2.),
                chromatic_aberration: self.number("rustChromaticAberration", 0.).clamp(0., 1.),
            },
            camera_response: CameraResponse::from_setting(
                self.settings["rustCameraResponse"].as_str(),
            ),
            vignette: self.number("rustImagerVignette", 0.).clamp(0., 1.),
            dither: self.settings["rustImagerDither"] == true,
            key: self.number("keyIntensity", 1300.) / 1300. * if enabled[0] { 1. } else { 0. },
            fill: self.number("fillIntensity", 450.) / 1300. * if enabled[1] { 1. } else { 0. },
            ambient: self.number("environmentIntensity", 1.)
                * self.number("sceneEnvironmentIntensity", 1.),
            light_angle: self.light_angle,
            background: std::array::from_fn(|i| {
                self.settings["background"][i].as_f64().unwrap_or(0.07) as f32
            }),
            transparent: self.settings["transparent"].as_bool().unwrap_or(false),
            focal: self.number("focalLength", 50.)
                * self.settings["rustCameraFilmScale"].as_f64().unwrap_or(1.) as f32,
            environment_axes: self.environment_axes(),
            environment_rotation: self.number("environmentRotation", 0.).to_radians(),
            environment_background: self.environment_background(),
            environment_reflections: self.settings["rustEnvironmentReflections"] != false,
            environment_tint: std::array::from_fn(|i| {
                self.settings["sceneEnvironmentTint"][i]
                    .as_f64()
                    .unwrap_or(1.) as f32
            }),
        }
    }
    fn restore_usd_backup(&mut self) {
        if let Some(previous) = self.usd_backup.take() {
            self.doc = previous.doc;
            self.assets = previous.assets;
            self.settings = previous.settings;
            self.preferences.apply_idle_refinement(&mut self.settings);
            self.camera = previous.camera;
            self.selected = previous.selected;
            self.selected_model = previous.selected_model;
            self.selected_light = previous.selected_light;
            self.unsaved = previous.unsaved;
            self.dirty = true;
        }
    }
    fn record_recent(&mut self, kind: RecentKind, path: &Path) {
        if let Err(error) = self.preferences.record_recent(kind, path) {
            self.status
                .push_str(&format!(" · Could not save recent history: {error}"));
        }
    }
    fn import(&mut self, path: PathBuf) {
        self.open_scene(path, false);
    }

    fn install_opened_scene(
        &mut self,
        path: PathBuf,
        doc: Document,
        assets: SceneAssets,
        mut settings: Value,
        is_project: bool,
    ) {
        if !is_project {
            self.preferences.apply_output(&mut settings);
        }
        self.assets = assets;
        self.doc = doc;
        self.motion_reference = None;
        self.shutter_geometry = None;
        self.usd_request = json!({"name":self.doc.name});
        self.settings = settings;
        self.preferences.apply_idle_refinement(&mut self.settings);
        self.restore_saved_camera();
        self.light_angle = self.settings["rustLightAngle"].as_f64().unwrap_or(0.8) as f32;
        let rig = self.settings["lighting"].clone();
        if rig.is_object() {
            self.install_studio_rig(&rig, false);
        }
        self.selected = 0;
        self.selected_light = None;
        self.selected_model = None;
        self.model_drag = None;
        self.light_drag = None;
        self.dirty = true;
        self.unsaved = !is_project;
        self.project_path = (is_project
            && path.join("Asset.mesh.json").is_file()
            && !path.join("Asset.scn").is_file())
        .then(|| path.clone());
        self.status = if self.assets.warnings.is_empty() {
            format!("Opened {}", path.display())
        } else {
            format!(
                "Opened with {} asset warnings; see properties.",
                self.assets.warnings.len()
            )
        };
        let kind = if is_project {
            RecentKind::Project
        } else {
            RecentKind::Scene
        };
        self.record_recent(kind, &path);
    }
    fn save(&mut self) {
        if let Some(path) = self.project_path.clone() {
            self.write_project(&path, true);
        } else {
            self.save_as();
        }
    }

    fn save_as(&mut self) {
        if self.import_in_progress() {
            self.status =
                "Wait for model import to finish, or cancel the import before saving.".into();
            return;
        }
        if let Some(mut path) = rfd::FileDialog::new()
            .set_file_name(format!("{}.beaver", self.doc.name))
            .save_file()
        {
            if path.extension().and_then(|ext| ext.to_str()) != Some("beaver") {
                path.set_extension("beaver");
            }
            self.write_project(&path, false);
        }
    }

    fn write_project(&mut self, path: &Path, replace: bool) {
        if self.import_in_progress() {
            self.status =
                "Wait for model import to finish, or cancel the import before saving.".into();
            return;
        }
        let mut settings = self.settings.clone();
        settings["rustCamera"] = json!(self.camera);
        settings["rustLightAngle"] = json!(self.light_angle);
        let result = if replace {
            self.doc.save_over(path, &settings)
        } else {
            self.doc.save(path, &settings)
        };
        match result {
            Ok(()) => {
                self.project_path = Some(path.to_path_buf());
                self.unsaved = false;
                self.status = format!("Saved {}", path.display());
                self.record_recent(RecentKind::Project, path);
            }
            Err(error) => self.status = error,
        }
    }
    fn save_render(&mut self) {
        let Some(image) = &self.output_image else {
            return;
        };
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("PNG image", &["png"])
            .set_file_name("Beaver3D.png")
            .save_file()
        {
            self.status = match render_job::write_png_with_alpha(
                &path,
                image,
                self.output_alpha.as_deref(),
            ) {
                Ok(()) => format!("Saved {}", path.display()),
                Err(error) => format!("Could not save PNG: {error}"),
            };
        }
    }
    fn save_linear_render(&mut self) {
        let Some(image) = &self.output_linear else {
            return;
        };
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("OpenEXR image", &["exr"])
            .set_file_name("Beaver3D.exr")
            .save_file()
        {
            self.status = match image.save(&path) {
                Ok(()) => format!("Saved {}", path.display()),
                Err(error) => format!("Could not save OpenEXR: {error}"),
            };
        }
    }
    fn setting_slider(
        &mut self,
        ui: &mut egui::Ui,
        key: &str,
        label: &str,
        range: std::ops::RangeInclusive<f32>,
        default: f32,
    ) {
        let mut value = self.number(key, default);
        ui.label(RichText::new(label).size(11.).color(Color32::GRAY));
        if controls::slider(ui, egui::Slider::new(&mut value, range)).changed() {
            apply_setting(&mut self.settings, key, json!(value));
            self.dirty = true;
            self.unsaved = true;
        }
    }
    fn material_slider(&mut self, ui: &mut egui::Ui, key: &str, label: &str, default: f32) {
        let mut value = input(&self.doc.materials[self.selected], key, [default; 3])[0];
        ui.label(RichText::new(label).size(11.).color(Color32::GRAY));
        if controls::slider(
            ui,
            egui::Slider::new(&mut value, 0.0..=1.0).clamping(egui::SliderClamping::Edits),
        )
        .changed()
        {
            set_input(&mut self.doc.materials[self.selected], key, [value; 3]);
            self.dirty = true;
            self.unsaved = true;
        }
    }
    fn load_environment(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(
                "Environment image",
                &["hdr", "exr", "png", "jpg", "jpeg", "tif", "tiff"],
            )
            .pick_file()
        {
            let result = fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|data| Environment::decode(&data).map(|map| (data, map)));
            match result {
                Ok((data, map)) => {
                    let ext = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("hdr")
                        .to_ascii_lowercase();
                    self.reset_environment_transform();
                    self.doc.environment = Some(EnvironmentFile {
                        filename: format!("Environment.{ext}"),
                        data,
                    });
                    self.assets.environment = Some(std::sync::Arc::new(map));
                    self.assets
                        .warnings
                        .retain(|w| !w.starts_with("Environment."));
                    self.dirty = true;
                    self.unsaved = true;
                    self.status = "Environment loaded".into();
                }
                Err(e) => self.status = e,
            }
        }
    }
}
impl eframe::App for BeaverApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.poll_local_import(ctx);
        self.poll_send(ctx);
        #[cfg(target_os = "macos")]
        if let Some(path) = macos_open::take_project() {
            self.import(path);
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let navigation_active = self.show_viewport
            && !self.awaiting_import_geometry()
            && self.model_drag.is_none()
            && self.light_drag.is_none()
            && !ctx.wants_keyboard_input()
            && ctx.input(|input| input.focused);
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let Some(device) = &mut self.spacemouse {
            let (fit, axes) = device.poll(navigation_active);
            if fit {
                self.frame_asset();
            }
            let roll_enabled =
                ctx.input(|input| input.pointer.button_down(egui::PointerButton::Middle));
            if spacemouse::navigate(&mut self.camera, axes, roll_enabled) {
                self.dirty = true;
                self.unsaved = true;
            }
        }
        self.poll_render(ctx);
        self.poll_sequence_export(ctx);
        self.poll_timeline(ctx);
        self.update_plugins(ctx);
        if let Some(mut preview) = self.usd_job.as_ref().and_then(|job| job.take_preview()) {
            self.preferences.apply_output(&mut preview.settings);
            self.usd_backup = Some(UsdBackup {
                doc: std::mem::replace(&mut self.doc, preview.doc),
                assets: std::mem::replace(&mut self.assets, preview.assets),
                settings: std::mem::replace(&mut self.settings, preview.settings),
                camera: self.camera.clone(),
                selected: self.selected,
                selected_model: self.selected_model,
                selected_light: self.selected_light,
                unsaved: self.unsaved,
            });
            self.restore_imported_camera();
            self.selected = 0;
            self.selected_light = None;
            self.selected_model = None;
            self.model_drag = None;
            self.light_drag = None;
            self.dirty = true;
        }
        if let Some(job) = &self.usd_job {
            self.status = job.progress.lock().unwrap().clone();
            if let Some(result) = job.take() {
                let source = job.recent_source.clone();
                self.usd_job = None;
                let appending = std::mem::take(&mut self.append_import);
                match result {
                    Ok(imported) if appending => {
                        self.install_append(imported.doc, imported.assets);
                    }
                    Ok(mut imported) => {
                        let reevaluating = source.is_none();
                        if reevaluating {
                            let previous_materials: std::collections::HashMap<_, _> = self
                                .doc
                                .materials
                                .iter()
                                .filter_map(|material| {
                                    Some((material["usdPath"].as_str()?, material))
                                })
                                .collect();
                            for material in &mut imported.doc.materials {
                                if let Some(previous) = material["usdPath"]
                                    .as_str()
                                    .and_then(|path| previous_materials.get(path))
                                {
                                    for key in ["beaverLightGroup", "beaverLightMask"] {
                                        if let Some(value) = previous.get(key) {
                                            material[key] = value.clone();
                                        }
                                    }
                                }
                            }
                            for (previous, light) in editor_lights::all(&self.doc) {
                                let index = imported.doc.materials.len();
                                let name =
                                    light.studio_role.as_deref().map_or("Area light", |role| {
                                        match role {
                                            "key" => "Key light",
                                            "fill" => "Fill light",
                                            _ => "Rim light",
                                        }
                                    });
                                imported.doc.materials.push(material(name, [0.; 3], 0., 1.));
                                if let Some(group) =
                                    self.doc.materials[previous].get("beaverLightGroup")
                                {
                                    imported.doc.materials[index]["beaverLightGroup"] =
                                        group.clone();
                                }
                                light.install(&mut imported.doc, index);
                                imported.assets.materials.push(Default::default());
                            }
                            plates::copy_plates(
                                &self.doc,
                                &self.assets,
                                &mut imported.doc,
                                &mut imported.assets,
                            );
                            imported.doc.environment = self.doc.environment.take();
                            imported.assets.environment = self.assets.environment.clone();
                        }
                        self.usd_request = json!({"time":imported.doc.usd.as_ref().map(|v|v["time"].clone()),"name":imported.doc.name,"variants": imported.doc.usd.as_ref().and_then(|v|v["variants"].as_array()).map(|vs|vs.iter().map(|v|json!({"prim":v["prim"],"set":v["set"],"value":v["selected"]})).collect::<Vec<_>>()).unwrap_or_default()});
                        if imported.materials_only {
                            self.doc.materials = imported.doc.materials;
                            self.doc.environment = imported.doc.environment;
                            self.doc.usd = imported.doc.usd;
                            self.doc.usd_source = imported.doc.usd_source;
                        } else {
                            self.doc = imported.doc;
                            if !reevaluating {
                                self.settings = imported.settings;
                                self.preferences.apply_output(&mut self.settings);
                                self.restore_imported_camera();
                            }
                            self.selected = 0;
                            self.selected_light = None;
                            self.selected_model = None;
                            self.model_drag = None;
                            self.light_drag = None;
                        }
                        self.assets = imported.assets;
                        if !reevaluating {
                            self.motion_reference = None;
                            self.shutter_geometry = None;
                            self.project_path = None;
                        }
                        self.usd_backup = None;
                        self.dirty = true;
                        self.unsaved = true;
                        self.status = format!(
                            "Imported {} · {} triangles",
                            self.doc.name,
                            self.doc.triangles.len()
                        );
                        if let Some(path) = source {
                            self.record_recent(RecentKind::Scene, &path);
                        }
                    }
                    Err(error) => {
                        self.restore_usd_backup();
                        if let Some(path) = source
                            && path
                                .extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("spp"))
                            && error
                                .lines()
                                .next()
                                .is_some_and(|line| line.contains("has unsaved changes in Painter"))
                        {
                            self.painter_retry = Some((path, appending));
                        }
                        self.status = error;
                    }
                }
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }
        }
        if !ctx.wants_keyboard_input() && self.model_drag.is_none() && self.selected_model.is_some()
        {
            for (key, tool) in [
                (egui::Key::W, model_editor::ModelTool::Move),
                (egui::Key::E, model_editor::ModelTool::Rotate),
                (egui::Key::R, model_editor::ModelTool::Scale),
            ] {
                if ctx.input(|i| i.key_pressed(key)) {
                    self.model_tool = tool;
                }
            }
        }
        if !self.awaiting_import_geometry()
            && !ctx.wants_keyboard_input()
            && ctx.input(|i| i.key_pressed(egui::Key::F))
        {
            self.frame_asset();
        }
        if ctx.input_mut(|i| {
            i.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::I,
            )
        }) {
            self.pick_scene(true);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::I)) {
            self.pick_scene(false);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::O)) {
            self.pick_project(false);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) {
            self.save();
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F12))
            && self.output_job.is_none()
            && !self.import_in_progress()
        {
            self.begin_render(ctx);
        }
        self.file_drop_position = texture_editor::file_drop_position(ctx, frame);
        self.workspace_chrome(ctx);
        self.send_dialog(ctx);
        let (dropped, append_drop) =
            ctx.input_mut(|i| (std::mem::take(&mut i.raw.dropped_files), i.modifiers.shift));
        let goz: Vec<_> = dropped
            .iter()
            .filter_map(|file| file.path.as_ref())
            .filter(|path| goz::is_mesh(path))
            .cloned()
            .collect();
        if !goz.is_empty() {
            self.receive_goz(goz, append_drop);
        }
        for file in dropped {
            if let Some(path) = file.path {
                if goz::is_mesh(&path) {
                    continue;
                }
                if path.is_file() && texture_editor::is_image_path(&path) {
                    self.status =
                        "Drop an image onto a texture map in the Material inspector.".into();
                } else {
                    self.open_scene(path, append_drop);
                }
            }
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(21, 23, 27)))
            .show(ctx, |ui| {
                let mut available = ui.max_rect();
                if self.show_render && self.has_render_preview() {
                    let mut preview = available;
                    if self.show_viewport {
                        let split = available.center().x;
                        preview.min.x = split + 1.;
                        available.max.x = split - 1.;
                    }
                    self.draw_render_preview(ui, preview);
                }
                if !self.show_viewport {
                    return;
                }
                if self.awaiting_import_geometry() {
                    ui.scope_builder(egui::UiBuilder::new().max_rect(available), |ui| {
                        ui.centered_and_justified(|ui| {
                            ui.label(RichText::new(&self.status).weak());
                        });
                    });
                    ctx.request_repaint_after(std::time::Duration::from_millis(16));
                    return;
                }
                let width = available
                    .width()
                    .min(available.height() * self.output_aspect());
                let rect = egui::Rect::from_center_size(
                    available.center(),
                    egui::vec2(width, width / self.output_aspect()),
                );
                let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
                let moving_model = self.interact_models(ui, rect, &response);
                let moving_light = if !moving_model {
                    self.interact_lights(ui, rect, &response)
                } else {
                    false
                };
                if !moving_model
                    && !moving_light
                    && response.dragged_by(egui::PointerButton::Primary)
                {
                    let delta = ctx.input(|i| i.pointer.delta());
                    self.camera.yaw += delta.x * 0.008;
                    self.camera.pitch = (self.camera.pitch + delta.y * 0.008).clamp(-1.5, 1.5);
                    self.dirty = true;
                    self.unsaved = true;
                }
                if response.dragged_by(egui::PointerButton::Middle)
                    || response.dragged_by(egui::PointerButton::Secondary)
                {
                    let d = ctx.input(|i| i.pointer.delta());
                    self.camera.pan[0] += d.x * 0.004;
                    self.camera.pan[1] -= d.y * 0.004;
                    self.dirty = true;
                    self.unsaved = true;
                }
                if response.hovered() {
                    let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
                    if scroll != 0. {
                        self.camera.distance =
                            (self.camera.distance * (-scroll * 0.002).exp()).clamp(0.02, 25.);
                        self.dirty = true;
                        self.unsaved = true;
                    }
                }
                // Navigation prioritizes input latency; bound both axes, including portrait views.
                let [w, h] = navigation::size(
                    [rect.width(), rect.height()],
                    if self.usd_backup.is_some() { 256 } else { 400 },
                );
                if self.texture.as_ref().is_some_and(|t| t.size() != [w, h]) {
                    self.dirty = true;
                }
                if self.dirty || self.texture.is_none() {
                    self.reset_refinement();
                    let image = navigation::render(
                        &self.doc,
                        &self.camera,
                        w,
                        h,
                        &self.output_options(),
                        &self.assets,
                    );
                    if let Some(t) = &mut self.texture {
                        t.set(image, egui::TextureOptions::LINEAR);
                    } else {
                        self.texture =
                            Some(ctx.load_texture("viewport", image, egui::TextureOptions::LINEAR));
                    }
                    self.dirty = false;
                }
                let requested = (rect.width() * ctx.pixels_per_point())
                    .min(self.number("rustPreviewWidth", 800.).clamp(256., 1024.));
                let aspect = rect.height() / rect.width().max(1.);
                let height = requested * aspect;
                let factor = (1024. / height.max(1.)).min(1.);
                let size = [
                    (requested * factor).round().max(1.) as usize,
                    (height * factor).round().max(1.) as usize,
                ];
                self.refine_viewport(ctx, size);
                let traced = if self.raw_compare {
                    self.raw_texture.as_ref()
                } else {
                    self.path_texture.as_ref().or(self.raw_texture.as_ref())
                };
                if let Some(t) = traced.or(self.texture.as_ref()) {
                    ui.painter().image(
                        t.id(),
                        rect,
                        egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)),
                        Color32::WHITE,
                    );
                }
                let output_size = self.output_size();
                if let Some(region) = self.output_region(output_size) {
                    let pixel =
                        rect.size() / egui::vec2(output_size[0] as f32, output_size[1] as f32);
                    let min = rect.min + pixel * egui::vec2(region.x as f32, region.y as f32);
                    let size = pixel * egui::vec2(region.width as f32, region.height as f32);
                    ui.painter().rect_stroke(
                        egui::Rect::from_min_size(min, size),
                        0.,
                        egui::Stroke::new(1.5_f32, ACCENT),
                        egui::StrokeKind::Inside,
                    );
                }
                self.draw_models(ui, rect);
                self.draw_lights(ui, rect);
                self.draw_plugin_overlays(ui, rect);
                let painter = ui.painter();
                painter.text(
                    rect.left_top() + egui::vec2(22., 23.),
                    egui::Align2::LEFT_TOP,
                    "3D VIEW  /  STUDIO",
                    egui::FontId::proportional(11.),
                    Color32::GRAY,
                );
                painter.text(
                    rect.right_top() + egui::vec2(-22., 23.),
                    egui::Align2::RIGHT_TOP,
                    if self.settings["orthographic"] == true {
                        "ORTHOGRAPHIC"
                    } else {
                        "PERSPECTIVE"
                    },
                    egui::FontId::proportional(10.),
                    Color32::GRAY,
                );
                if self.grid {
                    let r = rect.shrink2(egui::vec2(rect.width() * 0.13, rect.height() * 0.12));
                    for corner in [
                        r.left_top(),
                        r.right_top(),
                        r.left_bottom(),
                        r.right_bottom(),
                    ] {
                        let dx = if corner.x < r.center().x { 12. } else { -12. };
                        let dy = if corner.y < r.center().y { 12. } else { -12. };
                        let stroke = egui::Stroke::new(1_f32, Color32::from_gray(60));
                        painter.line_segment([corner, corner + egui::vec2(dx, 0.)], stroke);
                        painter.line_segment([corner, corner + egui::vec2(0., dy)], stroke);
                    }
                }
                painter.text(
                    rect.left_bottom() + egui::vec2(22., -20.),
                    egui::Align2::LEFT_BOTTOM,
                    if !self.raw_compare && self.path_texture.is_some() {
                        "PATH TRACED   /   DENOISED"
                    } else if self.raw_texture.is_some() {
                        "PATH TRACED   /   RAW"
                    } else {
                        "RASTER PREVIEW   /   BASE SURFACE"
                    },
                    egui::FontId::proportional(10.),
                    Color32::from_gray(100),
                );
            });
    }
}
/// Read the same effective setting for the panels, renderer and MCP.
/// A saved studio rig takes precedence over flat light/environment values.
pub(crate) fn setting_value<'a>(settings: &'a Value, key: &str) -> &'a Value {
    let rig = &settings["lighting"];
    let value = match key {
        "keyIntensity" => &rig["key"]["intensity"],
        "fillIntensity" => &rig["fill"]["intensity"],
        "rimIntensity" => &rig["rim"]["intensity"],
        "environmentIntensity" | "environmentRotation" | "shadowSoftness" => &rig[key],
        _ => &Value::Null,
    };
    if value.is_null() {
        &settings[key]
    } else {
        value
    }
}

/// Store a setting and keep the saved studio rig in step. Null restores defaults.
pub(crate) fn apply_setting(settings: &mut Value, key: &str, value: Value) {
    if settings["lighting"].is_object() {
        let rig = &mut settings["lighting"];
        match key {
            "keyIntensity" => rig["key"]["intensity"] = value.clone(),
            "fillIntensity" => rig["fill"]["intensity"] = value.clone(),
            "rimIntensity" => rig["rim"]["intensity"] = value.clone(),
            "environmentIntensity" | "environmentRotation" | "shadowSoftness" => {
                rig[key] = value.clone()
            }
            _ => (),
        }
    }
    settings[key] = value;
}
fn section(ui: &mut egui::Ui, title: &str) {
    ui.label(
        RichText::new(title)
            .size(10.)
            .strong()
            .color(Color32::from_gray(150)),
    );
}
fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    if matches!(
        args.get(1).map(String::as_str),
        Some(
            "--render-worker" | "--benchmark-usd" | "--benchmark" | "--benchmark-raster" | "--mcp"
        )
    ) {
        process::attach_parent_console();
    }
    if args.get(1).map(String::as_str) == Some("--mcp") {
        if let Err(error) = plugins::mcp::bridge::run() {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if args.get(1).map(String::as_str) == Some("--render-worker") {
        if let Err(error) = distributed::worker() {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if args.get(1).map(String::as_str) == Some("--benchmark-usd") {
        let result = args
            .get(2)
            .ok_or_else(|| "Usage: beaver3d-rust --benchmark-usd FILE".to_owned())
            .and_then(|path| benchmark::usd(path.into()));
        if let Err(error) = result {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if matches!(
        args.get(1).map(String::as_str),
        Some("--benchmark" | "--benchmark-raster")
    ) {
        let result = args
            .get(2)
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| "Usage: beaver3d-rust --benchmark TRIANGLES".to_owned())
            .and_then(|target| {
                if args[1] == "--benchmark-raster" {
                    benchmark::raster(target)
                } else {
                    benchmark::run(target)
                }
            });
        if let Err(error) = result {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return Ok(());
    }

    let setup = eframe::egui_wgpu::WgpuSetupCreateNew {
        instance_descriptor: gpu::instance_descriptor(),
        device_descriptor: std::sync::Arc::new(|adapter| {
            gpu::device_descriptor(adapter, "Beaver studio GPU")
        }),
        ..Default::default()
    };
    let icon = image::load_from_memory(include_bytes!("../assets/beaver-app-icon-v1.png"))
        .expect("embedded Beaver3D app icon must be a valid PNG")
        .resize_exact(256, 256, image::imageops::FilterType::Lanczos3)
        .into_rgba8();
    let icon = egui::IconData {
        width: icon.width(),
        height: icon.height(),
        rgba: icon.into_raw(),
    };
    let options = eframe::NativeOptions {
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
            wgpu_setup: setup.into(),
            ..Default::default()
        },
        viewport: egui::ViewportBuilder::default()
            .with_icon(icon)
            // Keep the existing eframe storage location across the rename.
            .with_app_id("Beaver3D Rust")
            .with_title(concat!("Beaver3D ", env!("CARGO_PKG_VERSION")))
            .with_inner_size([1440., 900.])
            .with_min_inner_size([1000., 680.]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    #[cfg(target_os = "macos")]
    let _open_documents = macos_open::OpenDocuments::install();
    eframe::run_native(
        "Beaver3D",
        options,
        Box::new(|cc| {
            #[cfg(target_os = "macos")]
            macos_open::attach(&cc.egui_ctx);
            Ok(Box::new(BeaverApp::new(cc)))
        }),
    )
}
