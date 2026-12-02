use super::*;
use crate::viewport::{Spectrum, SurfaceOverride, TransportOptions, VolumeOptions};
use base64::{Engine, engine::general_purpose::STANDARD};
use pathtrace::{DirectGi, adaptive, caustics, info};
use render_job::{DirectLightingRequest, MAX_SAMPLES, Outcome, RenderJob, Request, Sampling};
use std::time::{Duration, Instant};

const DEPTH_CONTROLS: [(&str, &str); 3] = [
    ("rustDiffuseDepth", "Diffuse depth"),
    ("rustGlossyDepth", "Glossy depth"),
    ("rustTransmissionDepth", "Transmission depth"),
];
const TRANSPORT_CONTROLS: [(&str, &str, f32, f32, f32); 5] = [
    ("rustTerminationPower", "Path termination power", 1., 0., 4.),
    ("rustGiClamp", "GI clamp (0 disables)", 0., 0., 10000.),
    (
        "rustFireflyClamp",
        "Firefly clamp (0 disables)",
        0.,
        0.,
        10000.,
    ),
    (
        "rustRayEpsilon",
        "Ray epsilon (normalized)",
        0.0001,
        0.000001,
        0.01,
    ),
    ("rustFilterWidth", "Box filter width (px)", 1., 0., 3.),
];

const VOLUME_CONTROLS: [(&str, &str, f32, f32); 2] = [
    (
        "rustVolumeDistance",
        "Haze distance (normalized)",
        0.05,
        16.,
    ),
    ("rustVolumeStep", "Haze step size (normalized)", 0.01, 16.),
];
const VOLUME_LIGHT_SAMPLES: &str = "rustVolumeLightSamples";
const MAX_VOLUME_LIGHT_SAMPLES: u32 = 8;

const ADAPTIVE_ENABLED: &str = "rustAdaptiveSampling";
const ADAPTIVE_THRESHOLD: &str = "rustAdaptiveThreshold";
const ADAPTIVE_MINIMUM: &str = "rustAdaptiveMinimum";
const ADAPTIVE_GROUP: &str = "rustAdaptiveGroup";
const ADAPTIVE_EXPOSURE: &str = "rustAdaptiveExposure";

const COHERENT_RATIO: &str = "rustCoherentRatio";
const STATIC_NOISE: &str = "rustStaticNoise";
const PARALLEL_SAMPLES: &str = "rustParallelSamples";
const ADAPTIVE_LOD_BIAS: &str = "rustAdaptiveLodBias";
const MAX_SUBDIVISION: &str = "rustMaxSubdivisionLevel";
const UDIM_TILE_SIZE: &str = "rustUdimTileSize";
const GPU_BUDGET: &str = "rustGpuBudgetMiB";
const MAX_GPU_BUDGET_MIB: u32 = 65_536;
const WORK_CHUNK: &str = "rustWorkChunk";
const TILE_FLUSH_SAMPLES: &str = "rustTileFlushSamples";
const CHUNK_EDGES: [usize; 8] = [0, 16, 32, 64, 128, 256, 512, 1024];
const MAX_PARALLEL_SAMPLES: u32 = 16;

const KERNELS: [(&str, &str); 5] = [
    ("path", "Path Tracing"),
    ("neural", "Neural Radiance Cache (CPU)"),
    ("direct", "Direct Lighting (CPU)"),
    ("pmc", "PMC (CPU)"),
    ("info", "Info Channel (CPU)"),
];

/// Smallest and largest final-render widths. Plugins may render below the
/// Output panel's 256 px minimum for quick checks.
const MIN_OVERRIDE_WIDTH: usize = 64;
const MAX_OUTPUT_WIDTH: usize = 4096;

/// Replaces the Output width or sample count for one render.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct RenderOverride {
    pub(crate) width: Option<usize>,
    pub(crate) samples: Option<u32>,
}

#[derive(Clone, Copy)]
pub(crate) enum Target {
    Preview,
    Final,
}

impl Target {
    fn keys(self) -> [&'static str; 4] {
        match self {
            Self::Preview => [
                "rustPreviewKernel",
                "rustPreviewBackend",
                "rustPreviewBounces",
                "rustPreviewPresets",
            ],
            Self::Final => [
                "rustFinalKernel",
                "rustFinalBackend",
                "rustFinalBounces",
                "rustFinalPresets",
            ],
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Preview => "Viewport refinement",
            Self::Final => "Final render",
        }
    }

    fn preset_settings(self) -> &'static [&'static str] {
        match self {
            Self::Preview => &["rustPreviewWidth", "rustPreviewSamples"],
            Self::Final => &[
                "rustExportPathTracing",
                "resolution",
                "outputAspectRatio",
                "pathTraceSamples",
            ],
        }
    }
}

fn kernel_id(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|id| KERNELS.iter().any(|(key, _)| key == id))
}

impl BeaverApp {
    pub(crate) fn max_subdivision_level(&self) -> u32 {
        let maximum = usd::MAX_SUBDIVISION_LEVEL as f32;
        self.number(MAX_SUBDIVISION, maximum).clamp(0., maximum) as u32
    }

    pub(crate) fn udim_tile_size(&self) -> u32 {
        let size = self.number(UDIM_TILE_SIZE, usd::DEFAULT_UDIM_TILE_SIZE as f32) as u32;
        if usd::UDIM_TILE_SIZES.contains(&size) {
            size
        } else {
            usd::DEFAULT_UDIM_TILE_SIZE
        }
    }

    pub(crate) fn adaptive_lod_bias(&self) -> Option<f32> {
        self.settings[ADAPTIVE_LOD_BIAS]
            .as_f64()
            .map(|bias| (bias as f32).clamp(-3., 3.))
    }

    fn sampling_settings(&self) -> Sampling {
        let chunk_edge = self.number(WORK_CHUNK, 0.) as usize;
        Sampling {
            coherent_ratio: self.number(COHERENT_RATIO, 0.).clamp(0., 1.),
            static_noise: self.settings[STATIC_NOISE].as_bool().unwrap_or(true),
            parallel_samples: self
                .number(PARALLEL_SAMPLES, 1.)
                .clamp(1., MAX_PARALLEL_SAMPLES as f32) as u32,
            gpu_budget_mib: self
                .number(GPU_BUDGET, 0.)
                .clamp(0., MAX_GPU_BUDGET_MIB as f32) as u32,
            chunk_edge: if CHUNK_EDGES.contains(&chunk_edge) {
                chunk_edge
            } else {
                0
            },
            flush_samples: self
                .number(TILE_FLUSH_SAMPLES, 1.)
                .clamp(1., MAX_SAMPLES as f32) as u32,
        }
    }

    fn sampling_controls(&mut self, ui: &mut egui::Ui) {
        let settings = self.sampling_settings();
        let mut ratio = settings.coherent_ratio;
        ui.label("Coherent ratio")
            .on_hover_text("Shares random paths among neighboring pixels. Higher ratios can leave visible blocks at low sample counts.");
        if controls::slider(ui, egui::Slider::new(&mut ratio, 0. ..=1.)).changed() {
            self.set_output_preference(COHERENT_RATIO, json!(ratio));
            self.unsaved = true;
            self.dirty = true;
        }
        let mut static_noise = settings.static_noise;
        if controls::row(ui, egui::Checkbox::new(&mut static_noise, "Static noise"))
            .on_hover_text("Keeps the random sequence fixed across USD animation frames.")
            .changed()
        {
            self.set_output_preference(STATIC_NOISE, json!(static_noise));
            self.unsaved = true;
            self.dirty = true;
        }
        for (key, label, help, mut value, maximum) in [
            (
                PARALLEL_SAMPLES,
                "Parallel samples (GPU)",
                "Concurrent samples per pixel. Tile size and available GPU storage can limit the batch.",
                settings.parallel_samples,
                MAX_PARALLEL_SAMPLES,
            ),
            (
                TILE_FLUSH_SAMPLES,
                "Samples per tile flush",
                "Samples between viewport image updates. Final-render previews update at most four times a second. At 1, use the renderer’s normal update cadence.",
                settings.flush_samples,
                MAX_SAMPLES,
            ),
        ] {
            ui.label(label).on_hover_text(help);
            if controls::slider(
                ui,
                egui::Slider::new(&mut value, 1..=maximum).logarithmic(true),
            )
            .changed()
            {
                self.set_output_preference(key, json!(value));
                self.unsaved = true;
                self.dirty = true;
            }
        }
        let mut budget = settings.gpu_budget_mib;
        ui.label("GPU buffer budget (MiB)").on_hover_text(
            "Per device for path tracing. Zero fits the video memory Windows lets Beaver3D use (elsewhere, zero sets no limit). Larger scenes page geometry and textures, then fall back to CPU if a tile still exceeds the budget.",
        );
        if controls::row(
            ui,
            egui::DragValue::new(&mut budget).range(0..=MAX_GPU_BUDGET_MIB),
        )
        .changed()
        {
            self.set_output_preference(GPU_BUDGET, json!(budget));
            self.unsaved = true;
            self.dirty = true;
        }
        let label = |edge| {
            if edge == 0 {
                "Auto".to_owned()
            } else {
                format!("{edge} × {edge}")
            }
        };
        let mut edge = settings.chunk_edge;
        ui.label("Work chunk size").on_hover_text(
            "Sets the GPU tile dimensions and the equivalent pixel count per CPU work chunk.",
        );
        egui::ComboBox::from_id_salt(WORK_CHUNK)
            .selected_text(label(edge))
            .show_ui(ui, |ui| {
                for choice in CHUNK_EDGES {
                    ui.selectable_value(&mut edge, choice, label(choice));
                }
            });
        if edge != settings.chunk_edge {
            self.set_output_preference(WORK_CHUNK, json!(edge));
            self.unsaved = true;
            self.dirty = true;
        }
    }

    fn adaptive_settings(&self, target: Target) -> Option<adaptive::Settings> {
        if self.settings[ADAPTIVE_ENABLED] != true
            || matches!(self.kernel_for(target), "pmc" | "info")
        {
            return None;
        }
        let defaults = adaptive::Settings::default();
        Some(adaptive::Settings {
            threshold: self
                .number(ADAPTIVE_THRESHOLD, defaults.threshold)
                .clamp(0.001, 0.25),
            minimum: self
                .number(ADAPTIVE_MINIMUM, defaults.minimum as f32)
                .clamp(2., MAX_SAMPLES as f32) as u32,
            group: match self.number(ADAPTIVE_GROUP, defaults.group as f32) as usize {
                group @ (1 | 2 | 4) => group,
                _ => defaults.group,
            },
            exposure: self
                .number(ADAPTIVE_EXPOSURE, defaults.exposure)
                .clamp(-16., 16.),
        })
    }

    fn adaptive_sampling_controls(&mut self, ui: &mut egui::Ui) {
        let supported = [Target::Preview, Target::Final]
            .into_iter()
            .any(|target| !matches!(self.kernel_for(target), "pmc" | "info"));
        let mut enabled = self.settings[ADAPTIVE_ENABLED] == true;
        let toggle = ui.add_enabled_ui(supported, |ui| {
            controls::row(ui, egui::Checkbox::new(&mut enabled, "Adaptive sampling"))
        });
        if toggle.inner.on_hover_text(
            "Uses CPU tracing for viewport refinement and final renders. PMC and Info Channels use fixed sampling.",
        ).changed() {
            self.set_output_preference(ADAPTIVE_ENABLED, json!(enabled));
            self.unsaved = true;
            self.dirty = true;
        }
        let Some(settings) = self
            .adaptive_settings(Target::Preview)
            .or_else(|| self.adaptive_settings(Target::Final))
        else {
            return;
        };
        for (key, label, mut value, range) in [
            (
                ADAPTIVE_THRESHOLD,
                "Noise threshold",
                settings.threshold,
                0.001..=0.25,
            ),
            (
                ADAPTIVE_EXPOSURE,
                "Expected exposure (EV)",
                settings.exposure,
                -16. ..=16.,
            ),
        ] {
            ui.label(label).on_hover_text(if key == ADAPTIVE_EXPOSURE {
                "Match the display exposure to account for dark pixels. Zero uses neutral exposure."
            } else {
                "Lower values keep sampling until the estimated noise is smaller."
            });
            if controls::slider(ui, egui::Slider::new(&mut value, range)).changed() {
                self.set_output_preference(key, json!(value));
                self.unsaved = true;
                self.dirty = true;
            }
        }
        let mut minimum = settings.minimum;
        ui.label("Minimum samples");
        if controls::slider(
            ui,
            egui::Slider::new(&mut minimum, 2..=MAX_SAMPLES).logarithmic(true),
        )
        .changed()
        {
            self.set_output_preference(ADAPTIVE_MINIMUM, json!(minimum));
            self.unsaved = true;
            self.dirty = true;
        }
        let mut group = settings.group;
        ui.label("Pixel grouping");
        egui::ComboBox::from_id_salt(ADAPTIVE_GROUP)
            .selected_text(format!("{group} × {group}"))
            .show_ui(ui, |ui| {
                for edge in [1, 2, 4] {
                    ui.selectable_value(&mut group, edge, format!("{edge} × {edge}"));
                }
            });
        if group != settings.group {
            self.set_output_preference(ADAPTIVE_GROUP, json!(group));
            self.unsaved = true;
            self.dirty = true;
        }
    }

    fn volume_options(&self) -> VolumeOptions {
        let defaults = VolumeOptions::default();
        let read = |(key, _, min, max), default| self.number(key, default).clamp(min, max);
        VolumeOptions {
            distance: read(VOLUME_CONTROLS[0], defaults.distance),
            step: read(VOLUME_CONTROLS[1], defaults.step),
            light_samples: self
                .number(VOLUME_LIGHT_SAMPLES, defaults.light_samples as f32)
                .clamp(1., MAX_VOLUME_LIGHT_SAMPLES as f32) as u32,
        }
    }

    fn volume_controls(&mut self, ui: &mut egui::Ui) {
        let options = self.volume_options();
        for ((key, label, min, max), mut value) in VOLUME_CONTROLS
            .into_iter()
            .zip([options.distance, options.step])
        {
            ui.label(label)
                .on_hover_text("Haze integrates toward the first surface using at most 64 steps.");
            if controls::slider(
                ui,
                egui::Slider::new(&mut value, min..=max).logarithmic(true),
            )
            .changed()
            {
                self.set_output_preference(key, json!(value));
                self.dirty = true;
                self.unsaved = true;
            }
        }
        let mut samples = options.light_samples;
        ui.label("Haze light samples per step");
        if controls::slider(
            ui,
            egui::Slider::new(&mut samples, 1..=MAX_VOLUME_LIGHT_SAMPLES),
        )
        .changed()
        {
            self.set_output_preference(VOLUME_LIGHT_SAMPLES, json!(samples));
            self.dirty = true;
            self.unsaved = true;
        }
    }

    fn spectrum(&self) -> Spectrum {
        match self.settings["rustWhiteLightSpectrum"].as_str() {
            Some("d65") => Spectrum::D65,
            Some("flat") => Spectrum::Flat,
            _ => Spectrum::Rgb,
        }
    }

    pub(crate) fn transport_options(&self) -> TransportOptions {
        let depth = DEPTH_CONTROLS.map(|(key, _)| self.number(key, 128.).clamp(0., 128.) as u32);
        let [
            termination,
            gi_clamp,
            firefly_clamp,
            ray_epsilon,
            filter_width,
        ] = TRANSPORT_CONTROLS
            .map(|(key, _, default, min, max)| self.number(key, default).clamp(min, max));
        TransportOptions {
            volume: self.volume_options(),
            denoise_volume: self.settings["rustDenoiseVolume"] == true,
            spectrum: self.spectrum(),
            depth,
            termination,
            gi_clamp,
            firefly_clamp,
            ray_epsilon,
            filter_width,
            alpha_shadows: self.settings["rustAlphaShadows"] == true,
            translucent_shadows: self.settings["rustTranslucentShadows"] != false,
            neural_cache: self.settings["rustRenderKernel"] == "neural",
            toon_shadow_ambient: self.number("rustToonShadowAmbient", 1.).clamp(0., 2.),
            surface_override: match self.settings["rustSurfaceOverride"].as_str() {
                Some("clay") => SurfaceOverride::Clay,
                Some("irradiance") => SurfaceOverride::Irradiance,
                _ => SurfaceOverride::Off,
            },
        }
    }

    fn transport_controls(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new("Path transport").show(ui, |ui| {
            let options = self.transport_options();
            let spectra = [
                (Spectrum::Rgb, "rgb", "RGB"),
                (Spectrum::D65, "d65", "Spectral · D65"),
                (Spectrum::Flat, "flat", "Spectral · Flat"),
            ];
            let mut selected = spectra.iter().position(|entry| entry.0 == options.spectrum).unwrap();
            ui.label("White-light spectrum").on_hover_text(
                "Spectral tracing samples visible wavelengths on the CPU. It bypasses the RGB photon map and neural radiance cache.",
            );
            egui::ComboBox::from_id_salt("white_light_spectrum")
                .selected_text(spectra[selected].2)
                .show_ui(ui, |ui| {
                    for (index, (_, _, label)) in spectra.iter().enumerate() {
                        ui.selectable_value(&mut selected, index, *label);
                    }
                });
            let (spectrum, id, _) = spectra[selected];
            if spectrum != options.spectrum {
                self.set_output_preference("rustWhiteLightSpectrum", json!(id));
                self.dirty = true;
                self.unsaved = true;
            }
            for ((key, label), mut depth) in DEPTH_CONTROLS.into_iter().zip(options.depth) {
                ui.label(label)
                    .on_hover_text("Limited by the total surface bounces.");
                if controls::slider(ui, egui::Slider::new(&mut depth, 0..=128)).changed() {
                    self.set_output_preference(key, json!(depth));
                    self.dirty = true;
                    self.unsaved = true;
                }
            }
            let modes = [
                (SurfaceOverride::Off, "off", "Off"),
                (SurfaceOverride::Clay, "clay", "Clay"),
                (SurfaceOverride::Irradiance, "irradiance", "Irradiance"),
            ];
            let mut mode = options.surface_override;
            ui.label("Surface override").on_hover_text(
                "Clay replaces scene shading with matte gray. Irradiance shows incident lighting on camera-visible surfaces with a white diffuse response.",
            );
            egui::ComboBox::from_id_salt("surface_override")
                .selected_text(modes.iter().find(|entry| entry.0 == mode).unwrap().2)
                .show_ui(ui, |ui| {
                    for (value, _, label) in modes {
                        ui.selectable_value(&mut mode, value, label);
                    }
                });
            if mode != options.surface_override {
                let (_, id, _) = modes.iter().find(|entry| entry.0 == mode).unwrap();
                self.set_output_preference("rustSurfaceOverride", json!(id));
                self.dirty = true;
                self.unsaved = true;
            }
            let mut alpha_shadows = options.alpha_shadows;
            if controls::row(ui, egui::Checkbox::new(&mut alpha_shadows, "Alpha shadows"))
                .on_hover_text(
                    "Let partial opacity and transmission pass light along straight shadow rays.",
                )
                .changed()
            {
                self.set_output_preference("rustAlphaShadows", json!(alpha_shadows));
                self.dirty = true;
                self.unsaved = true;
            }
            let mut translucent_shadows = options.translucent_shadows;
            if controls::row(
                ui,
                egui::Checkbox::new(&mut translucent_shadows, "Translucent shadows"),
            )
            .on_hover_text(
                "Light glass and subsurface materials with straight-through shadow rays, as in Adobe's OpenPBR reference. Without glass caustics, diffuse surfaces receive light through glass only this way, with no caustics from glass or mirrors. Turn off to path trace those caustics instead. Glass caustics replace this when enabled.",
            )
            .changed()
            {
                self.set_output_preference("rustTranslucentShadows", json!(translucent_shadows));
                self.dirty = true;
                self.unsaved = true;
            }
            for (key, label, default, min, max) in TRANSPORT_CONTROLS {
                let mut value = self.number(key, default).clamp(min, max);
                ui.label(label);
                let slider =
                    egui::Slider::new(&mut value, min..=max).logarithmic(min > 0. || max >= 10000.);
                if controls::slider(ui, slider).changed() {
                    self.set_output_preference(key, json!(value));
                    self.dirty = true;
                    self.unsaved = true;
                }
            }
        });
    }

    pub(crate) fn kernel_for(&self, target: Target) -> &str {
        kernel_id(&self.settings[target.keys()[0]])
            .or_else(|| kernel_id(&self.settings["rustRenderKernel"]))
            .unwrap_or("path")
    }

    fn render_kernel_controls(&mut self, ui: &mut egui::Ui) {
        let mut kernel = kernel_id(&self.settings["rustRenderKernel"]).unwrap_or("path");
        let previous = kernel;
        ui.label("Shared kernel");
        egui::ComboBox::from_id_salt("render-kernel")
            .width(ui.available_width())
            .selected_text(KERNELS.iter().find(|(id, _)| *id == kernel).unwrap().1)
            .show_ui(ui, |ui| {
                for (id, label) in KERNELS {
                    ui.selectable_value(&mut kernel, id, label);
                }
            });
        if previous != kernel {
            self.set_output_preference("rustRenderKernel", json!(kernel));
            self.dirty = true;
            self.unsaved = true;
        }
        for target in [Target::Preview, Target::Final] {
            ui.collapsing(target.label(), |ui| {
                self.target_renderer_controls(ui, target)
            });
        }
        let kernels =
            [Target::Preview, Target::Final].map(|target| self.kernel_for(target).to_owned());
        for (id, _) in KERNELS {
            if !kernels.iter().any(|kernel| kernel == id) {
                continue;
            }
            match id {
                "neural" => {
                    ui.label("The neural cache trains during each render and needs at least three bounces.");
                }
                "direct" => self.direct_lighting_controls(ui),
                "pmc" => self.pmc_controls(ui),
                "info" => self.info_channel_controls(ui),
                _ => {}
            }
        }
    }

    pub(crate) fn target_renderer_controls(&mut self, ui: &mut egui::Ui, target: Target) {
        let [kernel_key, backend_key, bounce_key, preset_key] = target.keys();
        let previous = kernel_id(&self.settings[kernel_key]);
        let mut kernel = previous;
        ui.label("Kernel override");
        egui::ComboBox::from_id_salt(kernel_key)
            .width(ui.available_width())
            .selected_text(
                KERNELS
                    .iter()
                    .find(|(id, _)| Some(*id) == kernel)
                    .map_or("Use shared kernel", |item| item.1),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut kernel, None, "Use shared kernel");
                for (id, label) in KERNELS {
                    ui.selectable_value(&mut kernel, Some(id), label);
                }
            });
        if kernel != previous {
            self.settings[kernel_key] = json!(kernel);
            self.dirty = true;
            self.unsaved = true;
        }

        let previous = self.settings[backend_key].as_str().map(str::to_owned);
        let mut backend = previous.clone();
        let mut choices = vec![
            ("auto".to_owned(), "Auto / prefer GPU".to_owned()),
            ("cpu".to_owned(), "CPU renderer".to_owned()),
            ("all-gpus".to_owned(), "All GPUs".to_owned()),
        ];
        choices.extend(
            self.render_devices
                .iter()
                .filter(|device| device.id != "auto")
                .map(|device| (device.id.clone(), device.name.clone())),
        );
        let label = backend.as_ref().map_or("Use shared backend", |id| {
            choices
                .iter()
                .find(|(key, _)| key == id)
                .map_or("Saved GPU unavailable / Auto", |(_, label)| label.as_str())
        });
        ui.label("Backend override");
        egui::ComboBox::from_id_salt(backend_key)
            .width(ui.available_width())
            .selected_text(label)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut backend, None, "Use shared backend");
                for (id, label) in choices {
                    ui.selectable_value(&mut backend, Some(id), label);
                }
            });
        if backend != previous {
            self.settings[backend_key] = json!(backend);
            self.dirty = true;
            self.unsaved = true;
        }

        let mut bounces = self.target_bounces(target);
        let mut override_bounces = self.settings[bounce_key].is_number();
        if ui
            .checkbox(&mut override_bounces, "Override surface bounces")
            .changed()
        {
            self.settings[bounce_key] = json!(override_bounces.then_some(bounces));
            self.dirty = true;
            self.unsaved = true;
        }
        if override_bounces
            && ui
                .add(egui::DragValue::new(&mut bounces).range(1..=128))
                .changed()
        {
            self.settings[bounce_key] = json!(bounces);
            self.dirty = true;
            self.unsaved = true;
        }

        self.renderer_presets(ui, target, preset_key);
    }

    fn renderer_presets(&mut self, ui: &mut egui::Ui, target: Target, preset_key: &str) {
        let keys = target.keys();
        let owned = keys[..3]
            .iter()
            .copied()
            .chain(matches!(target, Target::Final).then_some("rustFinalRegion"));
        let global = target.preset_settings();
        let mut presets = self.settings[preset_key]
            .as_object()
            .cloned()
            .unwrap_or_default();
        ui.menu_button("Renderer presets", |ui| {
            let input_id = ui.id().with(preset_key);
            let mut name = ui
                .data_mut(|data| data.get_temp::<String>(input_id))
                .unwrap_or_default();
            ui.add(
                egui::TextEdit::singleline(&mut name)
                    .hint_text("Preset name")
                    .char_limit(64),
            );
            let trimmed = name.trim();
            let exists = presets.contains_key(trimmed);
            if !trimmed.is_empty()
                && ui
                    .button(if exists {
                        "Update preset"
                    } else {
                        "Save preset"
                    })
                    .clicked()
            {
                let values: serde_json::Map<_, _> = owned
                    .clone()
                    .chain(global.iter().copied())
                    .map(|key| (key.to_owned(), self.settings[key].clone()))
                    .collect();
                presets.insert(trimmed.to_owned(), Value::Object(values));
                self.settings[preset_key] = json!(presets);
                self.unsaved = true;
                name.clear();
            }
            ui.data_mut(|data| data.insert_temp(input_id, name));
            let mut remove = None;
            for (name, values) in &presets {
                ui.horizontal(|ui| {
                    if ui.button(name).clicked() {
                        for key in owned.clone() {
                            self.settings[key] = values[key].clone();
                        }
                        let preferences: serde_json::Map<_, _> = global
                            .iter()
                            .map(|&key| (key.to_owned(), values[key].clone()))
                            .collect();
                        for (key, value) in &preferences {
                            self.settings[key] = value.clone();
                        }
                        if let Err(error) = self.preferences.set_output_values(preferences) {
                            self.status = format!("Could not save preferences: {error}");
                        }
                        self.unsaved = true;
                        self.dirty = true;
                        ui.close();
                    }
                    if ui
                        .small_button("Delete")
                        .on_hover_text(format!("Delete {name}"))
                        .clicked()
                    {
                        remove = Some(name.clone());
                    }
                });
            }
            if let Some(name) = remove {
                presets.remove(&name);
                self.settings[preset_key] = json!(presets);
                self.unsaved = true;
            }
        });
    }

    fn info_channel(&self) -> info::Channel {
        info::Channel::CHOICES
            .iter()
            .find(|(_, id, _)| self.settings["rustInfoChannel"] == *id)
            .map_or(info::Channel::Normals, |&(channel, _, _)| channel)
    }

    fn info_channel_controls(&mut self, ui: &mut egui::Ui) {
        let previous = self.info_channel();
        let mut channel = previous;
        let label = info::Channel::CHOICES
            .iter()
            .find_map(|&(value, _, label)| (value == channel).then_some(label))
            .unwrap();
        ui.label("Channel");
        egui::ComboBox::from_id_salt("info-channel")
            .width(ui.available_width())
            .selected_text(label)
            .show_ui(ui, |ui| {
                for (value, _, label) in info::Channel::CHOICES {
                    ui.selectable_value(&mut channel, value, label);
                }
            });
        if channel != previous {
            let id = info::Channel::CHOICES
                .iter()
                .find_map(|&(value, id, _)| (value == channel).then_some(id))
                .unwrap();
            self.set_output_preference("rustInfoChannel", json!(id));
            self.dirty = true;
            self.unsaved = true;
        }
        match channel {
            info::Channel::Depth => {
                let mut range = self.info_depth_range();
                let speed = range * 0.01;
                ui.label("Maximum depth (scene units)");
                if ui
                    .add(
                        egui::DragValue::new(&mut range)
                            .range(0.0001..=1e12)
                            .speed(speed),
                    )
                    .changed()
                {
                    self.set_output_preference("rustInfoDepthRange", json!(range));
                    self.dirty = true;
                    self.unsaved = true;
                }
            }
            info::Channel::Motion => {
                if ui.button("Capture motion reference").on_hover_text(
                    "Capture the current scene, then move the camera or a model, or reevaluate a USD frame. Neutral red and green indicate zero motion.",
                ).clicked() {
                    self.motion_reference = Some(std::sync::Arc::new(info::MotionReference::capture(
                        &self.doc, &self.camera, self.output_options(),
                    )));
                    self.dirty = true;
                }
                if self.motion_reference.is_some() {
                    ui.label("Reference captured");
                }
            }
            info::Channel::Noise => {
                ui.label("Relative luminance error from two or more samples.");
            }
            _ => {}
        }
    }

    fn info_depth_range(&self) -> f32 {
        self.number("rustInfoDepthRange", self.doc.bounds().1 * 4.)
            .clamp(0.0001, 1e12)
    }

    fn pmc_settings(&self) -> pathtrace::pmc::Settings {
        let defaults = pathtrace::pmc::Settings::default();
        pathtrace::pmc::Settings {
            exploration: self
                .number("rustPmcExploration", defaults.exploration as f32)
                .clamp(1., 16.) as u32,
            direct_importance: self
                .number("rustPmcDirectImportance", defaults.direct_importance)
                .clamp(0., 1.),
            max_rejects: self
                .number("rustPmcMaxRejects", defaults.max_rejects as f32)
                .clamp(1., 16.) as u32,
        }
    }

    fn pmc_controls(&mut self, ui: &mut egui::Ui) {
        let settings = self.pmc_settings();
        for (key, label, help, mut value) in [
            (
                "rustPmcExploration",
                "Exploration strength",
                "Local mutation attempts per pixel per pass.",
                settings.exploration,
            ),
            (
                "rustPmcMaxRejects",
                "Max rejects",
                "Consecutive rejected mutations before ending exploration. Lower values can introduce bias.",
                settings.max_rejects,
            ),
        ] {
            ui.label(label).on_hover_text(help);
            if controls::slider(ui, egui::Slider::new(&mut value, 1..=16)).changed() {
                self.set_output_preference(key, json!(value));
                self.dirty = true;
                self.unsaved = true;
            }
        }
        let mut importance = settings.direct_importance;
        ui.label("Direct-light importance")
            .on_hover_text("Reduce this to spend more samples exploring indirect lighting.");
        if controls::slider(ui, egui::Slider::new(&mut importance, 0.0..=1.0)).changed() {
            self.set_output_preference("rustPmcDirectImportance", json!(importance));
            self.dirty = true;
            self.unsaved = true;
        }
    }

    fn direct_lighting_controls(&mut self, ui: &mut egui::Ui) {
        let modes = [
            ("none", "None"),
            ("ao", "Ambient Occlusion"),
            ("diffuse", "Diffuse"),
        ];
        let current = modes
            .iter()
            .position(|(id, _)| self.settings["rustDirectGi"] == *id)
            .unwrap_or(0);
        let mut mode = current;
        ui.label("Global illumination");
        egui::ComboBox::from_id_salt("direct-gi")
            .width(ui.available_width())
            .selected_text(modes[mode].1)
            .show_ui(ui, |ui| {
                for (index, (_, label)) in modes.iter().enumerate() {
                    ui.selectable_value(&mut mode, index, *label);
                }
            });
        if mode != current {
            self.set_output_preference("rustDirectGi", json!(modes[mode].0));
            self.dirty = true;
            self.unsaved = true;
        }
        if modes[mode].0 != "ao" {
            return;
        }
        let mut distance = self.number("rustAoDistance", 1.).clamp(0.0001, 1e6);
        ui.label("AO distance (scene units)");
        if controls::slider(
            ui,
            egui::Slider::new(&mut distance, 0.0001..=1e6).logarithmic(true),
        )
        .changed()
        {
            self.set_output_preference("rustAoDistance", json!(distance));
            self.dirty = true;
            self.unsaved = true;
        }
        ui.label(
            self.settings["rustAoTexture"]["name"]
                .as_str()
                .unwrap_or("AO texture · Scene environment"),
        );
        if ui.button("Choose AO texture…").clicked()
            && let Some(path) = rfd::FileDialog::new().pick_file()
        {
            let result = std::fs::read(&path)
                .map_err(|error| error.to_string())
                .and_then(|bytes| {
                    assets::decode_image(&bytes)?;
                    Ok(json!({
                        "name": path.file_name().unwrap_or_default().to_string_lossy(),
                        "data": STANDARD.encode(bytes),
                    }))
                });
            match result {
                Ok(texture) => {
                    self.settings["rustAoTexture"] = texture;
                    self.dirty = true;
                    self.unsaved = true;
                }
                Err(error) => self.status = format!("Could not load AO texture: {error}"),
            }
        }
        if self.settings["rustAoTexture"].is_object()
            && ui.button("Use scene environment").clicked()
        {
            self.settings
                .as_object_mut()
                .unwrap()
                .remove("rustAoTexture");
            self.dirty = true;
            self.unsaved = true;
        }
    }

    pub(crate) fn trace_request(
        &self,
        size: [usize; 2],
        samples: u32,
        full_render: bool,
    ) -> Request {
        let target = if full_render {
            Target::Final
        } else {
            Target::Preview
        };
        let kernel = self.kernel_for(target);
        let bounces = self.target_bounces(target);
        let backend = self.target_backend(target);
        // Local jobs share decoded images with the UI. SSH workers need
        // the embedded source to reconstruct the same environment.
        let mut document = Document {
            framing_bounds: self.doc.framing_bounds,
            appended_models: self.doc.appended_models.clone(),
            format_version: self.doc.format_version,
            name: self.doc.name.clone(),
            materials: self.doc.materials.clone(),
            triangles: self.doc.triangles.clone(),
            environment: if full_render && crate::distributed::enabled() {
                self.doc.environment.clone()
            } else {
                None
            },
            usd: self.doc.usd.clone(),
            animations: self.doc.animations.clone(),
            turntable: self.doc.turntable.clone(),
            usd_source: None,
            // Sequence renders pose rebuilt animated models frame by frame.
            rebuilt: self
                .doc
                .rebuilt
                .iter()
                .filter(|r| r.is_animated())
                .cloned()
                .collect(),
        };
        let mut options = self.output_options();
        if kernel == "info" {
            options.render_layer = None;
        }
        if options.render_layer.is_some() {
            options.transparent = true;
            options.environment_background = false;
        }
        options.transport.neural_cache = kernel == "neural";
        if full_render && self.settings["groundShadows"] == true {
            let (center, extent) = self.doc.bounds();
            let bottom = self
                .doc
                .triangles
                .iter()
                .filter(|triangle| {
                    self.doc.materials[triangle.material]["beaverAnalyticLight"] != true
                })
                .flat_map(|triangle| triangle.positions.iter().map(|position| position[1]))
                .fold(f32::INFINITY, f32::min);
            options.ground = bottom
                .is_finite()
                .then_some((bottom - center[1]) * 2. / extent - 0.001);
        }
        let mut info = (kernel == "info").then(|| {
            let channel = self.info_channel();
            let motion = self
                .motion_reference
                .as_ref()
                .filter(|_| channel == info::Channel::Motion)
                .cloned();
            info::Settings::new(channel, self.info_depth_range(), motion, &document)
        });
        if self.settings["sceneLightsEnabled"] == false {
            let visible = |triangle: &Triangle| {
                let material = &document.materials[triangle.material];
                material["beaverAnalyticLight"] != true || material["beaverEditorLight"].is_object()
            };
            if let Some(info) = &mut info {
                info.retain_triangles(|index| visible(&document.triangles[index]));
            }
            if let Some(prims) = document
                .usd
                .as_mut()
                .and_then(|usd| usd["prims"].as_array_mut())
            {
                let mut offsets = Vec::with_capacity(document.triangles.len() + 1);
                offsets.push(0_u64);
                for triangle in &document.triangles {
                    offsets.push(offsets.last().unwrap() + u64::from(visible(triangle)));
                }
                for prim in prims {
                    if let (Some(start), Some(count)) = (
                        prim["triangleStart"].as_u64(),
                        prim["triangleCount"].as_u64(),
                    ) && let Some(end) = start.checked_add(count)
                        && end < offsets.len() as u64
                    {
                        prim["triangleStart"] = json!(offsets[start as usize]);
                        prim["triangleCount"] =
                            json!(offsets[end as usize] - offsets[start as usize]);
                    }
                }
            }
            document.triangles.retain(visible);
        }
        let direct_lighting = (kernel == "direct").then(|| {
            let gi = match self.settings["rustDirectGi"].as_str() {
                Some("ao") => DirectGi::AmbientOcclusion,
                Some("diffuse") => DirectGi::Diffuse,
                _ => DirectGi::None,
            };
            DirectLightingRequest {
                gi,
                ao_distance: self.number("rustAoDistance", 1.).clamp(0.0001, 1e6),
                ao_texture: (gi == DirectGi::AmbientOcclusion)
                    .then(|| {
                        self.settings["rustAoTexture"]["data"]
                            .as_str()
                            .map(str::to_owned)
                    })
                    .flatten(),
            }
        });
        let pmc = (kernel == "pmc").then(|| self.pmc_settings());
        let caustics =
            (info.is_none() && direct_lighting.is_none() && self.settings["caustics"] == true)
                .then(|| {
                    let (_, extent) = self.doc.bounds();
                    caustics::Settings {
                        radius: (self.number("causticRadius", extent / 200.) * 2. / extent)
                            .clamp(1e-4, 2.),
                        count: self
                            .number("causticPhotonCount", caustics::DEFAULT_PHOTON_COUNT as f32)
                            .clamp(1024., caustics::MAX_PHOTON_COUNT as f32)
                            as u32,
                        depth: self
                            .number("causticPhotonDepth", bounces as f32)
                            .clamp(1., 128.) as u32,
                        thickness: self.number("causticThickness", 0.1).clamp(0.01, 0.5),
                        guiding: self.number("causticGuiding", 0.5).clamp(0., 0.95),
                        glass_softness: options.glass_softness,
                    }
                });
        let samples = if info
            .as_ref()
            .is_some_and(|settings| settings.channel == info::Channel::Noise)
        {
            samples.max(2)
        } else {
            samples
        };
        Request {
            pause: None,
            sampling: self.sampling_settings(),
            adaptive: self.adaptive_settings(target),
            denoise: denoise::Settings {
                enabled: self.settings["denoise"].as_bool().unwrap_or(true),
                start: self.number("rustDenoiseStart", 0.).clamp(0., 65536.) as u32,
                interval: self.number("rustDenoiseInterval", 0.).clamp(0., 65536.) as u32,
                passes: self.settings["rustDenoisePasses"] == true,
                strength: self
                    .number("rustDenoiseStrength", denoise::Settings::default().strength)
                    .clamp(0., 1.),
            },
            gpu: if info.is_some()
                || options.transport.spectrum != Spectrum::Rgb
                || options.transport.neural_cache
                || pmc.is_some()
                || direct_lighting.is_some()
            {
                None
            } else {
                let devices = self.backend_devices(backend);
                (!devices.is_empty()).then_some(crate::render_job::RenderGpu::Devices(devices))
            },
            document,
            assets: self.assets.clone(),
            camera: self.camera.clone(),
            options,
            size,
            region: full_render.then(|| self.output_region(size)).flatten(),
            samples,
            bounces,
            full_render,
            caustics,
            direct_lighting,
            pmc,
            info,
        }
    }
    fn target_backend(&self, target: Target) -> &str {
        self.settings[target.keys()[1]]
            .as_str()
            .or_else(|| self.settings["rustRenderBackend"].as_str())
            .unwrap_or("auto")
    }

    fn target_bounces(&self, target: Target) -> u32 {
        self.number(target.keys()[2], self.trace_bounces() as f32)
            .clamp(1., 128.) as u32
    }

    fn render_device(&self, backend: &str) -> Option<&std::sync::Arc<crate::gpu::RenderDevice>> {
        match backend {
            "cpu" => None,
            _ => self
                .render_devices
                .iter()
                .find(|device| device.id == backend)
                .or_else(|| self.render_devices.first()),
        }
    }

    fn backend_devices(&self, backend: &str) -> Vec<std::sync::Arc<crate::gpu::RenderDevice>> {
        if backend == "all-gpus" {
            // An ambiguous display adapter is already represented in the enumerated list.
            self.render_devices
                .iter()
                .filter(|device| device.id != "auto")
                .cloned()
                .collect()
        } else {
            self.render_device(backend).cloned().into_iter().collect()
        }
    }

    /// Compile the GPU pipelines for the preview and final-render devices in the
    /// background at launch, instead of inside the first render job.
    pub(crate) fn warm_render_pipelines(&self) {
        let mut devices: Vec<std::sync::Arc<crate::gpu::RenderDevice>> = Vec::new();
        for target in [Target::Preview, Target::Final] {
            for device in self.backend_devices(self.target_backend(target)) {
                if !devices
                    .iter()
                    .any(|warmed| std::sync::Arc::ptr_eq(warmed, &device))
                {
                    devices.push(device);
                }
            }
        }
        crate::gpu::RenderDevice::warm_pipelines(devices, self.settings["caustics"] == true);
    }

    pub(crate) fn trace_bounces(&self) -> u32 {
        self.number("pathTraceBounces", 12.).clamp(1., 128.) as u32
    }
    pub(crate) fn path_preview_enabled(&self) -> bool {
        self.preferences.idle_refinement() && !self.wire
    }

    /// Called only by the checkbox and its settings-search equivalent.
    pub(crate) fn set_idle_refinement(&mut self, enabled: bool) {
        if let Err(error) = self.preferences.set_idle_refinement(enabled) {
            self.status = format!("Could not save preferences: {error}");
        }
        self.preferences.apply_idle_refinement(&mut self.settings);
        self.reset_refinement();
        self.dirty = true;
    }
    fn update_render_preview(&mut self, ctx: &egui::Context, image: egui::ColorImage) {
        if let Some(texture) = &mut self.output_texture {
            texture.set(image, egui::TextureOptions::LINEAR);
        } else {
            self.output_texture =
                Some(ctx.load_texture("render-output", image, egui::TextureOptions::LINEAR));
        }
    }

    pub(crate) fn poll_render(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.output_job else { return };
        if job.finished() {
            let job = self.output_job.take().unwrap();
            self.output_completion = None;
            self.output_cancelling = false;
            self.output_progress = None;
            match (job.outcome(), job.take_final_image()) {
                (Some(Outcome::Complete), Some(image)) => {
                    self.update_render_preview(ctx, render_job::export_preview(&image));
                    self.output_image = Some(image);
                    self.output_alpha = job.take_final_alpha();
                    self.output_linear = job.take_final_linear();
                    if let Some(directory) = &job.sequence_directory {
                        self.load_export_sequence(directory);
                    }
                    self.status = format!(
                        "Render complete ({} samples / {} / {})",
                        job.samples(),
                        job.backend(),
                        crate::workspace::format_duration(job.progress().elapsed)
                    );
                    self.output_completion = Some((self.status.clone(), Instant::now()));
                }
                (outcome, _) => {
                    self.output_texture = None;
                    self.status = match outcome {
                        Some(Outcome::Cancelled) => "Render cancelled.".into(),
                        Some(Outcome::Failed(error)) => format!("Render failed: {error}"),
                        _ => "Render stopped without a result.".into(),
                    };
                    if let Some(directory) = &job.sequence_directory {
                        self.status.push_str(&format!(
                            " Completed frames remain in {}",
                            directory.display()
                        ));
                    }
                }
            }
        } else if let Some(image) = job.take_image() {
            self.output_progress = Some(image.raw.clone());
            self.update_render_preview(ctx, image.raw);
        }
    }

    pub(crate) fn output_size(&self) -> [usize; 2] {
        let width = self
            .number("resolution", 2048.)
            .clamp(256., MAX_OUTPUT_WIDTH as f32) as usize;
        [
            width,
            (width as f32 / self.output_aspect()).round().max(1.) as usize,
        ]
    }

    /// The render region for an image of `size`. Regions are stored in
    /// output-resolution pixels and scaled for renders of another size.
    pub(crate) fn output_region(&self, size: [usize; 2]) -> Option<denoise::Rect> {
        let [x, y, width, height] =
            serde_json::from_value::<[usize; 4]>(self.settings["rustFinalRegion"].clone()).ok()?;
        let full = self.output_size();
        let scale = |value: usize, axis: usize| {
            if size[axis] == full[axis] {
                value
            } else {
                value * size[axis] / full[axis].max(1)
            }
        };
        let (x, y, width, height) = (
            scale(x, 0),
            scale(y, 1),
            scale(width, 0).max(1),
            scale(height, 1).max(1),
        );
        let x = x.min(size[0] - 1);
        let y = y.min(size[1] - 1);
        Some(denoise::Rect {
            x,
            y,
            width: width.clamp(1, size[0] - x),
            height: height.clamp(1, size[1] - y),
        })
    }

    pub(crate) fn render_region_controls(&mut self, ui: &mut egui::Ui) {
        let size = self.output_size();
        let previous = self.output_region(size);
        let mut enabled = previous.is_some();
        ui.checkbox(&mut enabled, "Render region").on_hover_text(
            "Export this part of the frame. Coordinates start at the top-left pixel.",
        );
        let mut region = previous.unwrap_or_else(|| denoise::Rect::full(size));
        if enabled {
            for (label, value, range) in [
                ("X", &mut region.x, 0..=size[0] - 1),
                ("Y", &mut region.y, 0..=size[1] - 1),
            ] {
                ui.label(label);
                controls::row(ui, egui::DragValue::new(value).range(range));
            }
            for (label, value, max) in [
                ("Width", &mut region.width, size[0] - region.x),
                ("Height", &mut region.height, size[1] - region.y),
            ] {
                *value = (*value).clamp(1, max);
                ui.label(label);
                controls::row(ui, egui::DragValue::new(value).range(1..=max));
            }
        }
        let updated = enabled.then_some(region);
        if updated != previous {
            self.settings["rustFinalRegion"] =
                json!(updated.map(|rect| [rect.x, rect.y, rect.width, rect.height]));
            self.unsaved = true;
        }
    }

    fn final_kernel_required(&self) -> bool {
        kernel_id(&self.settings[Target::Final.keys()[0]]).is_some()
            || self.kernel_for(Target::Final) != "path"
            || self.adaptive_settings(Target::Final).is_some()
            || self.spectrum() != Spectrum::Rgb
    }

    pub(crate) fn has_render_preview(&self) -> bool {
        self.output_job.is_some() || self.output_image.is_some()
    }

    pub(crate) fn layered_render_available(&self) -> bool {
        self.settings["rustShaderPreset"] == "painted_cinema"
            && (self.transport_options().surface_override == SurfaceOverride::Off)
            && !matches!(self.kernel_for(Target::Final), "info" | "direct")
            && self.output_job.is_none()
            && !self.import_in_progress()
    }

    pub(crate) fn deep_render_available(&self) -> bool {
        matches!(self.kernel_for(Target::Final), "path" | "neural")
            && self.output_job.is_none()
            && !self.import_in_progress()
    }

    pub(crate) fn begin_deep_render(&mut self, ctx: &egui::Context) {
        if !self.deep_render_available() {
            return;
        }
        let Some((request, path)) = self.exr_export_request("Beaver3D-deep.exr") else {
            return;
        };
        let settings = pathtrace::deep::Settings {
            samples_per_pixel: self.number("rustDeepSamples", 8.).clamp(1., 64.) as usize,
            merge_tolerance: self.number("rustDeepMergeTolerance", 0.001).clamp(0., 1e6),
        };
        self.output_job = Some(RenderJob::start_deep(request, ctx.clone(), path, settings));
    }

    pub(crate) fn begin_layered_render(&mut self, ctx: &egui::Context) {
        if !self.layered_render_available() {
            return;
        }
        if let Some((request, path)) = self.exr_export_request("Beaver3D-layers.exr") {
            self.output_job = Some(RenderJob::start_layered(request, ctx.clone(), path));
        }
    }

    fn exr_export_request(&mut self, filename: &str) -> Option<(Request, std::path::PathBuf)> {
        let path = rfd::FileDialog::new()
            .add_filter("OpenEXR image", &["exr"])
            .set_file_name(filename)
            .save_file()?;
        let samples = self
            .number("pathTraceSamples", 64.)
            .clamp(1., MAX_SAMPLES as f32) as u32;
        let request = self.trace_request(self.output_size(), samples, true);
        self.show_render = true;
        self.output_image = None;
        self.output_alpha = None;
        self.output_linear = None;
        self.output_texture = None;
        Some((request, path))
    }

    pub(crate) fn begin_render(&mut self, ctx: &egui::Context) {
        let _ = self.start_render(ctx, None);
    }

    /// Start a final render. `overrides` (from a plugin) replaces the output
    /// width or sample count for this render only; every other Output setting
    /// applies. Returns why the render did not start. Without overrides, a
    /// render requested while an animation frame loads starts once it is ready.
    pub(crate) fn start_render(
        &mut self,
        ctx: &egui::Context,
        overrides: Option<RenderOverride>,
    ) -> Result<(), String> {
        if self.output_job.is_some() {
            return Err("A render is already running.".into());
        }
        if self.import_in_progress() {
            return Err("Wait for the scene import to finish.".into());
        }
        if overrides.is_some() && self.timeline_busy() {
            return Err("An animation frame is still loading; try again in a moment.".into());
        }
        if !self.prepare_animation_still_render() {
            return Err("The render starts when the animation frame is ready.".into());
        }
        let overrides = overrides.unwrap_or_default();
        self.pause_animation();
        self.show_render = true;
        self.output_image = None;
        self.output_alpha = None;
        self.output_linear = None;
        self.output_texture = None;
        self.output_progress = None;
        let [width, height] = match overrides.width {
            Some(width) => {
                let width = width.clamp(MIN_OVERRIDE_WIDTH, MAX_OUTPUT_WIDTH);
                [
                    width,
                    (width as f32 / self.output_aspect()).round().max(1.) as usize,
                ]
            }
            None => self.output_size(),
        };
        let upsample =
            self.settings["rustAiUpsample"] == true && self.kernel_for(Target::Final) != "info";
        if upsample
            || self.settings["rustExportPathTracing"]
                .as_bool()
                .unwrap_or(true)
            || self
                .output_options()
                .paint_layers()
                .is_some_and(|paint| paint.retain_linear)
            || self.settings["groundShadows"] == true
            || self.settings["caustics"] == true
            || self.final_kernel_required()
            || self
                .options()
                .paint_layers()
                .is_some_and(shader_presets::PaintedCinema::requires_cpu)
            || self.options().lens.is_some()
            || self.settings["rustRenderLayer"].is_string()
            || self.camera_optics().requires_cpu()
            || self.options().post_process.halo([width, height]) > 0
        {
            let samples = overrides.samples.map_or_else(
                || {
                    self.number("pathTraceSamples", 64.)
                        .clamp(1., MAX_SAMPLES as f32) as u32
                },
                |samples| samples.clamp(1, MAX_SAMPLES),
            );
            let request = self.trace_request([width, height], samples, true);
            self.output_job = Some(if upsample {
                RenderJob::start_upscaled(request, ctx.clone())
            } else {
                RenderJob::start(request, Some(ctx.clone()))
            });
        } else {
            let options = self.output_options();
            self.output_alpha = (options.transparent && options.environment_background)
                .then(|| vec![0; width * height]);
            let image = crate::viewport::render_with_alpha(
                &self.doc,
                &self.camera,
                width,
                height,
                &options,
                &self.assets,
                self.output_alpha.as_deref_mut(),
            );
            let image = if let Some(region) = self.output_region([width, height]) {
                self.output_alpha = self
                    .output_alpha
                    .take()
                    .map(|pixels| region.crop([width, height], pixels));
                region.crop_image(image)
            } else {
                image
            };
            self.update_render_preview(ctx, render_job::export_preview(&image));
            let [width, height] = image.size;
            self.output_image = Some(image);
            self.status = format!("Render complete ({width} × {height})");
        }
        Ok(())
    }
    pub(crate) fn draw_render_preview(&self, ui: &egui::Ui, pane: egui::Rect) {
        let painter = ui.painter().with_clip_rect(pane);
        painter.rect_filled(pane, 0., theme::BACKGROUND);
        painter.rect_filled(
            egui::Rect::from_min_size(pane.min, egui::vec2(pane.width(), 28.)),
            0.,
            theme::SURFACE,
        );
        let image_area = pane.shrink2(egui::vec2(8., 24.));
        if let Some(texture) = &self.output_texture {
            let size = texture.size_vec2();
            let scale = (image_area.width() / size.x)
                .min(image_area.height() / size.y)
                .max(0.);
            let rect = egui::Rect::from_center_size(image_area.center(), size * scale);
            painter.image(
                texture.id(),
                rect,
                egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)),
                Color32::WHITE,
            );
        } else {
            painter.text(
                pane.center(),
                egui::Align2::CENTER_CENTER,
                crate::gpu::shader_status().map_or_else(
                    || "Waiting for first render update…".to_owned(),
                    |shaders| {
                        format!(
                            "{}\nThe render starts when they are ready.",
                            shaders.summary
                        )
                    },
                ),
                egui::FontId::proportional(12.),
                theme::MUTED,
            );
        }
        painter.text(
            pane.center_top() + egui::vec2(0., 7.),
            egui::Align2::CENTER_TOP,
            "RENDER",
            egui::FontId::proportional(11.),
            theme::MUTED,
        );
    }
    pub(crate) fn reset_refinement(&mut self) {
        self.preview_job = None;
        self.path_texture = None;
        self.raw_texture = None;
        self.idle_since = Instant::now();
        self.preview_error_reported = false;
    }
    pub(crate) fn refine_viewport(&mut self, ctx: &egui::Context, size: [usize; 2]) {
        if self.timeline.playing {
            return;
        }
        if !self.path_preview_enabled() {
            self.preview_job = None;
            self.path_texture = None;
            self.raw_texture = None;
            return;
        }
        // Prefer the navigation preview while a high-resolution render uses CPU cores.
        if self.output_job.is_some() || self.import_in_progress() {
            self.preview_job = None;
            return;
        }
        if self.preview_job.is_none() {
            if self.idle_since.elapsed() < Duration::from_millis(400) {
                ctx.request_repaint_after(Duration::from_millis(50));
                return;
            }
            let samples = self
                .number("rustPreviewSamples", 64.)
                .clamp(1., MAX_SAMPLES as f32) as u32;
            self.preview_job = Some(RenderJob::start(
                self.trace_request(size, samples, false),
                Some(ctx.clone()),
            ));
        }
        if let Some(job) = &self.preview_job {
            if let Some(images) = job.take_image() {
                if let Some(texture) = &mut self.raw_texture {
                    texture.set(images.raw, egui::TextureOptions::LINEAR);
                } else {
                    self.raw_texture = Some(ctx.load_texture(
                        "path-raw",
                        images.raw,
                        egui::TextureOptions::LINEAR,
                    ));
                }
                if let Some(filtered) = images.filtered {
                    if let Some(texture) = &mut self.path_texture {
                        texture.set(filtered, egui::TextureOptions::LINEAR);
                    } else {
                        self.path_texture = Some(ctx.load_texture(
                            "path-denoised",
                            filtered,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                }
            }
            if job.finished()
                && !self.preview_error_reported
                && let Some(Outcome::Failed(error)) = job.outcome()
            {
                self.status = format!("Path preview failed: {error}");
                self.preview_error_reported = true;
            }
        }
    }
    pub(crate) fn painted_cinema_options(&self) -> shader_presets::PaintedCinema {
        let defaults = shader_presets::PaintedCinema::default();
        let tint = |key: &str, fallback: [f32; 3]| {
            std::array::from_fn(|i| {
                self.settings[key][i]
                    .as_f64()
                    .map_or(fallback[i], |value| value.clamp(0., 1.) as f32)
            })
        };
        shader_presets::PaintedCinema {
            shadows: tint("rustPaintedCinemaShadows", defaults.shadows),
            highlights: tint("rustPaintedCinemaHighlights", defaults.highlights),
            pigment: self
                .number("rustPaintedCinemaPigment", defaults.pigment)
                .clamp(0., 1.),
            layers: std::array::from_fn(|i| {
                self.settings["rustPaintedCinemaLayers"][i]
                    .as_f64()
                    .map_or(1., |value| value.clamp(0., 4.) as f32)
            }),
            pass: self.settings["rustPaintedCinemaPass"]
                .as_u64()
                .filter(|value| *value <= u64::from(shader_presets::PaintedCinema::LAST_PASS))
                .unwrap_or(0) as u32,
            retain_linear: self.settings["rustPaintedCinemaLinearOutput"] == true,
        }
    }

    fn painted_cinema_layers(&mut self, ui: &mut egui::Ui) {
        use shader_presets::PaintedCinema;
        let mut options = self.painted_cinema_options();
        let initial = options.pass;
        ui.label("Render pass");
        egui::ComboBox::from_id_salt("painted_cinema_pass")
            .selected_text(PaintedCinema::pass_label(initial))
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                for pass in 0..=PaintedCinema::LAST_PASS {
                    ui.selectable_value(&mut options.pass, pass, PaintedCinema::pass_label(pass));
                }
            });
        if initial != options.pass {
            self.set_output_preference("rustPaintedCinemaPass", json!(options.pass));
            self.dirty = true;
            self.unsaved = true;
        }
        if ui.checkbox(&mut options.retain_linear, "Enable OpenEXR export")
            .on_hover_text("Keep a linear, full-resolution copy of the selected pass or composite from the path tracer.")
            .changed()
        {
            self.set_output_preference("rustPaintedCinemaLinearOutput", json!(options.retain_linear));
            self.dirty = true;
            self.unsaved = true;
        }
        if options.pass == 0 {
            ui.collapsing("Linear light mix", |ui| {
                let mut changed = false;
                for (label, gain) in PaintedCinema::LAYERS.into_iter().zip(&mut options.layers) {
                    ui.label(label);
                    changed |= controls::slider(ui, egui::Slider::new(gain, 0.0..=4.0)).changed();
                }
                if controls::button(ui, "Reset mix").clicked() {
                    options.layers = [1.; 8];
                    changed = true;
                }
                if changed {
                    self.set_output_preference("rustPaintedCinemaLayers", json!(options.layers));
                    self.dirty = true;
                    self.unsaved = true;
                }
            });
        }
    }

    pub(crate) fn renderer_panel(&mut self, ui: &mut egui::Ui) {
        section(ui, "SURFACE SHADING");
        let original =
            shader_presets::ShaderPreset::from_setting(&self.settings["rustShaderPreset"]);
        let mut shader = original;
        ui.label("Surface shader");
        egui::ComboBox::from_id_salt("Surface shader")
            .width(ui.available_width())
            .selected_text(shader.label())
            .show_ui(ui, |ui| {
                use shader_presets::ShaderPreset;
                ui.selectable_value(&mut shader, ShaderPreset::OpenPbr, "OpenPBR");
                for (name, presets) in [
                    ("Cartoon", ShaderPreset::CARTOON.as_slice()),
                    ("Painterly", ShaderPreset::PAINTERLY.as_slice()),
                ] {
                    ui.separator();
                    ui.label(RichText::new(name).strong());
                    for &preset in presets {
                        ui.selectable_value(&mut shader, preset, preset.label());
                    }
                }
            });
        if shader != original {
            self.set_output_preference("rustShaderPreset", json!(shader.id()));
            self.dirty = true;
            self.unsaved = true;
        }
        if shader == shader_presets::ShaderPreset::PaintedCinema {
            let palette = self.painted_cinema_options();
            for (label, key, mut tint) in [
                ("Shadow tint", "rustPaintedCinemaShadows", palette.shadows),
                (
                    "Highlight tint",
                    "rustPaintedCinemaHighlights",
                    palette.highlights,
                ),
            ] {
                ui.label(label);
                if controls::swatch(ui, &mut tint).changed() {
                    self.set_output_preference(key, json!(tint));
                    self.dirty = true;
                    self.unsaved = true;
                }
            }
            let mut pigment = palette.pigment;
            ui.label("Surface brush strength");
            if controls::slider(ui, egui::Slider::new(&mut pigment, 0.0..=1.0)).changed() {
                self.set_output_preference("rustPaintedCinemaPigment", json!(pigment));
                self.dirty = true;
                self.unsaved = true;
            }
        }
        if shader == shader_presets::ShaderPreset::PaintedCinema {
            self.painted_cinema_layers(ui);
        }
        if shader.ramp()[0] > 0. {
            let mut ambient = self.transport_options().toon_shadow_ambient;
            ui.label("Toon shadow ambient");
            if controls::slider(ui, egui::Slider::new(&mut ambient, 0.0..=2.0)).changed() {
                self.set_output_preference("rustToonShadowAmbient", json!(ambient));
                self.dirty = true;
                self.unsaved = true;
            }
        }
        if shader != shader_presets::ShaderPreset::OpenPbr {
            let mut strength = self.number("rustStyleFinishStrength", 1.).clamp(0., 1.);
            ui.label("Finish strength");
            if controls::slider(ui, egui::Slider::new(&mut strength, 0.0..=1.0)).changed() {
                self.set_output_preference("rustStyleFinishStrength", json!(strength));
                self.dirty = true;
                self.unsaved = true;
            }
        }
        ui.add_space(10.);
        section(ui, "RENDERER");
        self.render_kernel_controls(ui);
        let mut backend = self.settings["rustRenderBackend"]
            .as_str()
            .unwrap_or("auto")
            .to_owned();
        let previous = backend.clone();
        let gpu_count = self
            .render_devices
            .iter()
            .filter(|gpu| gpu.id != "auto")
            .count();
        let label = match backend.as_str() {
            "auto" => "Auto / prefer GPU",
            "cpu" => "CPU renderer",
            "all-gpus" => "All GPUs",
            id => self
                .render_devices
                .iter()
                .find(|device| device.id == id)
                .map_or("Saved GPU unavailable / Auto", |device| {
                    device.name.as_str()
                }),
        };
        egui::ComboBox::from_id_salt("render-backend")
            .width(ui.available_width())
            .selected_text(label)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut backend, "auto".into(), "Auto / prefer GPU");
                ui.selectable_value(&mut backend, "cpu".into(), "CPU renderer");
                if gpu_count > 1 || backend == "all-gpus" {
                    ui.selectable_value(&mut backend, "all-gpus".into(), "All GPUs");
                }
                for device in self
                    .render_devices
                    .iter()
                    .filter(|device| device.id != "auto")
                {
                    ui.selectable_value(&mut backend, device.id.clone(), &device.name);
                }
            });
        if backend != previous {
            self.set_output_preference("rustRenderBackend", json!(backend));
            self.reset_refinement();
            self.dirty = true;
            self.unsaved = true;
        }
        if backend == "all-gpus" {
            ui.label(
                RichText::new(format!("{gpu_count} GPUs available"))
                    .size(10.)
                    .color(theme::MUTED),
            );
        } else if backend != "cpu" {
            ui.label(
                RichText::new(
                    self.render_device(&backend)
                        .map_or("GPU compute unavailable", |gpu| &gpu.name),
                )
                .size(10.)
                .color(theme::MUTED),
            );
        }
        let mut preview = self.preferences.idle_refinement();
        if controls::row(
            ui,
            egui::Checkbox::new(&mut preview, "Refine viewport while idle"),
        )
        .changed()
        {
            self.set_idle_refinement(preview);
        }
        let trace_required = self.final_kernel_required();
        let mut export = trace_required
            || self.settings["rustExportPathTracing"]
                .as_bool()
                .unwrap_or(true);
        if ui
            .add_enabled_ui(!trace_required, |ui| {
                controls::row(
                    ui,
                    egui::Checkbox::new(&mut export, "Use tracing kernel for renders"),
                )
            })
            .inner
            .on_hover_text(
                "Spectral transport, depth of field, glass caustics, and ground shadows use a tracing kernel.",
            )
            .changed()
        {
            self.set_output_preference("rustExportPathTracing", json!(export));
            self.unsaved = true;
        }
        for (key, label, current, range) in [
            (
                "rustPreviewWidth",
                "Preview width (px)",
                self.number("rustPreviewWidth", 800.) as u32,
                256..=1024,
            ),
            (
                "rustPreviewSamples",
                "Preview samples",
                self.number("rustPreviewSamples", 64.) as u32,
                1..=MAX_SAMPLES,
            ),
            (
                "pathTraceSamples",
                "Render samples",
                self.number("pathTraceSamples", 64.) as u32,
                1..=MAX_SAMPLES,
            ),
            (
                "pathTraceBounces",
                "Surface bounces",
                self.trace_bounces(),
                1..=128,
            ),
        ] {
            let mut value = current.clamp(*range.start(), *range.end());
            ui.label(label);
            if controls::slider(ui, egui::Slider::new(&mut value, range).logarithmic(true))
                .changed()
            {
                self.set_output_preference(key, json!(value));
                self.unsaved = true;
                self.dirty |= key != "pathTraceSamples";
            }
        }
        ui.add_space(10.);
        self.sampling_controls(ui);
        self.adaptive_sampling_controls(ui);
        self.transport_controls(ui);
        let mut max_subdivision = self.max_subdivision_level();
        ui.label("Max USD subdivision level").on_hover_text(
            "Caps subdivision when importing, appending or re-evaluating USD. Zero uses the control cage. Apply subdivision in Scene to update an imported stage.",
        );
        if controls::row(
            ui,
            egui::DragValue::new(&mut max_subdivision).range(0..=usd::MAX_SUBDIVISION_LEVEL),
        )
        .changed()
        {
            self.set_output_preference(MAX_SUBDIVISION, json!(max_subdivision));
            self.unsaved = true;
        }
        let lod_bias = self.adaptive_lod_bias();
        let mut adaptive_lod = lod_bias.is_some();
        if ui
            .checkbox(&mut adaptive_lod, "Adaptive USD subdivision")
            .on_hover_text("Choose a subdivision level per mesh from its world-space edge size. Apply subdivision in Scene to rebuild an imported stage.")
            .changed()
        {
            self.set_output_preference(ADAPTIVE_LOD_BIAS, json!(adaptive_lod.then_some(0.)));
            self.unsaved = true;
        }
        if adaptive_lod {
            let mut bias = lod_bias.unwrap_or(0.);
            ui.label("Adaptive LOD bias").on_hover_text(
                "At zero, target 10 cm edges. Each +1 halves the target size for finer subdivision, up to the requested level and renderer cap.",
            );
            if controls::row(
                ui,
                egui::DragValue::new(&mut bias)
                    .range(-3.0..=3.0)
                    .speed(0.05),
            )
            .changed()
            {
                self.set_output_preference(ADAPTIVE_LOD_BIAS, json!(bias));
                self.unsaved = true;
            }
        }
        let mut udim_tile_size = self.udim_tile_size();
        ui.label("UDIM texture resolution").on_hover_text(
            "Pixels per UDIM tile when importing, appending or re-evaluating USD. Each step keeps finer detail, such as fabric weave, at four times the texture memory. Apply subdivision in Scene to rebuild an imported stage.",
        );
        egui::ComboBox::from_id_salt(UDIM_TILE_SIZE)
            .selected_text(format!("{udim_tile_size} px per tile"))
            .show_ui(ui, |ui| {
                for choice in usd::UDIM_TILE_SIZES {
                    ui.selectable_value(
                        &mut udim_tile_size,
                        choice,
                        format!("{choice} px per tile"),
                    );
                }
            });
        if udim_tile_size != self.udim_tile_size() {
            self.set_output_preference(UDIM_TILE_SIZE, json!(udim_tile_size));
            self.unsaved = true;
        }
        section(ui, "ATMOSPHERE AND GLASS");
        for (key, label, default, maximum) in [
            (
                "rustAtmosphereDensity",
                "Haze density",
                DEFAULT_HAZE_DENSITY,
                0.2,
            ),
            (
                "rustGlassSoftness",
                "Glass softening",
                self.default_glass_softness(),
                0.5,
            ),
        ] {
            let mut value = self.number(key, default).clamp(0., maximum);
            ui.label(label);
            if controls::slider(ui, egui::Slider::new(&mut value, 0.0..=maximum)).changed() {
                self.set_output_preference(key, json!(value));
                self.dirty = true;
                self.unsaved = true;
            }
        }
        self.volume_controls(ui);
        ui.add_space(10.);
        section(ui, "DENOISING");
        let mut enabled = self.settings["denoise"].as_bool().unwrap_or(true);
        if controls::row(ui, egui::Checkbox::new(&mut enabled, "Denoise render")).changed() {
            self.set_output_preference("denoise", json!(enabled));
            self.dirty = true;
            self.unsaved = true;
        }
        let mut strength = self
            .number("rustDenoiseStrength", denoise::Settings::default().strength)
            .clamp(0., 1.);
        ui.label("Strength");
        if ui
            .add_enabled_ui(enabled, |ui| {
                controls::slider(ui, egui::Slider::new(&mut strength, 0.0..=1.0))
            })
            .inner
            .changed()
        {
            self.set_output_preference("rustDenoiseStrength", json!(strength));
            self.dirty = true;
            self.unsaved = true;
        }
        ui.add_enabled_ui(enabled, |ui| {
            let mut volume = self.settings["rustDenoiseVolume"] == true;
            if controls::row(
                ui,
                egui::Checkbox::new(&mut volume, "Denoise atmospheric scattering"),
            )
            .changed()
            {
                self.set_output_preference("rustDenoiseVolume", json!(volume));
                self.dirty = true;
                self.unsaved = true;
            }
            let mut passes = self.settings["rustDenoisePasses"] == true;
            if controls::row(
                ui,
                egui::Checkbox::new(&mut passes, "Denoise Painted Cinema passes and EXR"),
            )
            .changed()
            {
                self.set_output_preference("rustDenoisePasses", json!(passes));
                self.dirty = true;
                self.unsaved = true;
            }
            for (label, key, default, minimum) in [
                ("Start sample (0 = automatic)", "rustDenoiseStart", 0., 0),
                ("Interval (0 = automatic)", "rustDenoiseInterval", 0., 0),
            ] {
                let mut value = self.number(key, default).clamp(minimum as f32, 65536.) as u32;
                ui.label(label);
                if controls::slider(
                    ui,
                    egui::Slider::new(&mut value, minimum..=65536).logarithmic(true),
                )
                .changed()
                {
                    self.set_output_preference(key, json!(value));
                    self.dirty = true;
                    self.unsaved = true;
                }
            }
        });
        let mut upsample = self.settings["rustAiUpsample"] == true;
        if controls::row(ui, egui::Checkbox::new(&mut upsample, "2× AI upsampling for final renders"))
            .on_hover_text("Trace at half width and height and reconstruct the requested output with learned filters.")
            .changed()
        {
            self.set_output_preference("rustAiUpsample", json!(upsample));
            self.dirty = true;
            self.unsaved = true;
        }
        if controls::row(
            ui,
            egui::Checkbox::new(&mut self.raw_compare, "Show raw preview"),
        )
        .changed()
        {
            self.remember_preference("rawPreview", json!(self.raw_compare));
        }
        ui.add_space(10.);
        section(ui, "IMAGER");
        self.display_transform_controls(ui);
        let managed = matches!(
            self.settings["viewTransform"].as_str(),
            Some("aces" | "ocio")
        );
        let initial = CameraResponse::from_setting(self.settings["rustCameraResponse"].as_str());
        let mut response = initial;
        ui.label("Camera response");
        ui.add_enabled_ui(!managed, |ui| {
            egui::ComboBox::from_id_salt("Camera response")
                .width(ui.available_width())
                .selected_text(response.choice().1)
                .show_ui(ui, |ui| {
                    for curve in CameraResponse::ALL {
                        ui.selectable_value(&mut response, curve, curve.choice().1);
                    }
                });
        })
        .response
        .on_disabled_hover_text("The selected view defines the display response.");
        if response != initial {
            self.settings["rustCameraResponse"] = json!(response.choice().0);
            self.dirty = true;
            self.unsaved = true;
        }
        self.setting_slider(ui, "exposure", "Exposure (stops)", -4.0..=4.0, 0.);
        self.setting_slider(ui, "rustImagerGamma", "Gamma", 0.25..=4., 1.);
        self.setting_slider(ui, "rustImagerSaturation", "Saturation", 0.0..=2., 1.);
        let mut white_point = self.imager_white_point();
        ui.horizontal(|ui| {
            ui.label("White balance");
            if controls::swatch(ui, &mut white_point)
                .on_hover_text("Choose a reference color to render as neutral")
                .changed()
            {
                self.settings["rustImagerWhitePoint"] = json!(white_point);
                self.dirty = true;
                self.unsaved = true;
            }
        });
        self.setting_slider(
            ui,
            "rustImagerHighlights",
            "Highlight compression",
            0.0..=1.,
            0.,
        );
        self.setting_slider(ui, "rustImagerVignette", "Vignette", 0.0..=1., 0.);
        let mut dither = self.settings["rustImagerDither"] == true;
        if controls::row(ui, egui::Checkbox::new(&mut dither, "Dithering")).changed() {
            self.settings["rustImagerDither"] = json!(dither);
            self.dirty = true;
            self.unsaved = true;
        }
        self.display_lut_controls(ui);
        ui.add_space(10.);
        section(ui, "RENDER LAYER");
        let previous = self.settings["rustRenderLayer"].as_str().map(str::to_owned);
        let mut layer = previous.clone();
        egui::ComboBox::from_id_salt("render-layer")
            .selected_text(layer.as_deref().unwrap_or("All geometry"))
            .show_ui(ui, |ui| {
                let (mut names, objects) = info::object_names(&self.doc);
                let mut used = vec![false; names.len()];
                for index in objects {
                    used[index] = true;
                }
                ui.selectable_value(&mut layer, None, "All geometry");
                for (name, used) in names.drain(..).zip(used) {
                    if used {
                        ui.selectable_value(&mut layer, Some(name.clone()), name);
                    }
                }
            });
        if layer != previous {
            self.settings["rustRenderLayer"] = json!(layer);
            self.dirty = true;
            self.unsaved = true;
        }
        ui.add_space(10.);
        section(ui, "DEEP OPENEXR");
        self.setting_slider(
            ui,
            "rustDeepSamples",
            "Maximum depth samples per pixel",
            1.0..=64.,
            8.,
        );
        self.setting_slider(
            ui,
            "rustDeepMergeTolerance",
            "Depth merge tolerance (scene units)",
            0.0..=1.,
            0.001,
        );
        if ui
            .add_enabled(
                self.deep_render_available(),
                egui::Button::new("Render deep EXR…"),
            )
            .clicked()
        {
            self.begin_deep_render(ui.ctx());
        }
        ui.add_space(10.);
        section(ui, "PATH TRACE POST-PROCESSING");
        self.setting_slider(ui, "rustBloom", "Bloom", 0.0..=2., 0.);
        self.setting_slider(ui, "rustGlare", "Glare", 0.0..=2., 0.);
        self.setting_slider(
            ui,
            "rustChromaticAberration",
            "Chromatic aberration",
            0.0..=1.,
            0.,
        );
        ui.add_space(10.);
        section(ui, "BACKGROUND AND SHADOWS");
        let mut transparent = self.settings["transparent"].as_bool().unwrap_or(false);
        if controls::row(
            ui,
            egui::Checkbox::new(&mut transparent, "Transparent background (PNG alpha)"),
        )
        .on_hover_text("Set background coverage to transparent in PNG exports. Camera environment visibility controls the background color.")
        .changed()
        {
            self.settings["rustEnvironmentCameraVisible"] = json!(self.environment_background());
            self.set_output_preference("transparent", json!(transparent));
            self.dirty = true;
            self.unsaved = true;
        }
        let mut background: V3 =
            std::array::from_fn(|i| self.settings["background"][i].as_f64().unwrap_or(0.07) as f32);
        ui.horizontal(|ui| {
            ui.label("Background");
            if controls::swatch(ui, &mut background).changed() {
                self.settings["background"] = json!(background);
                self.dirty = true;
                self.unsaved = true;
            }
        });
        let mut ground = self.settings["groundShadows"] == true;
        if controls::row(
            ui,
            egui::Checkbox::new(&mut ground, "Ground shadows (export)"),
        )
        .on_hover_text("Uses path tracing for export")
        .changed()
        {
            self.settings["groundShadows"] = json!(ground);
            self.unsaved = true;
        }
        ui.add_space(10.);
        section(ui, "CAUSTICS");
        let mut caustics = self.settings["caustics"] == true;
        if controls::row(ui, egui::Checkbox::new(&mut caustics, "Glass caustics"))
            .on_hover_text("Traces photons from finite emitters through sharp glass on the selected render backend. When off, translucent shadows light diffuse surfaces through glass without caustics.")
            .changed()
        {
            self.settings["caustics"] = json!(caustics);
            self.dirty = true;
            self.unsaved = true;
        }
        if caustics {
            for (key, label, range, default) in [
                (
                    "causticPhotonCount",
                    "Photon count",
                    1024..=caustics::MAX_PHOTON_COUNT,
                    caustics::DEFAULT_PHOTON_COUNT,
                ),
                (
                    "causticPhotonDepth",
                    "Photon depth",
                    1..=128,
                    self.trace_bounces(),
                ),
            ] {
                let mut value = self.number(key, default as f32) as u32;
                ui.label(label);
                if controls::slider(ui, egui::Slider::new(&mut value, range).logarithmic(true))
                    .changed()
                {
                    self.settings[key] = json!(value);
                    self.dirty = true;
                    self.unsaved = true;
                }
            }
            self.setting_slider(
                ui,
                "causticGuiding",
                "Photon guiding strength",
                0.0..=0.95,
                0.5,
            );
            self.setting_slider(
                ui,
                "causticThickness",
                "Gather thickness (fraction of radius)",
                0.01..=0.5,
                0.1,
            );
            let (_, extent) = self.doc.bounds();
            self.setting_slider(
                ui,
                "causticRadius",
                "Caustic radius (scene units)",
                1e-5..=(extent * 0.25).max(1e-4),
                extent / 200.,
            );
        }
    }
}

impl BeaverApp {
    pub(crate) fn display_transform_controls(&mut self, ui: &mut egui::Ui) {
        let choices = [
            ("filmic", "Filmic"),
            ("reinhard", "Reinhard (legacy)"),
            ("aces", "ACES 2.0 (sRGB)"),
            ("ocio", "OpenColorIO"),
        ];
        let initial = choices
            .iter()
            .position(|(key, _)| self.settings["viewTransform"] == *key)
            .unwrap_or_default();
        let mut selected = initial;
        ui.label("View transform");
        egui::ComboBox::from_id_salt("View transform")
            .width(ui.available_width())
            .selected_text(choices[selected].1)
            .show_ui(ui, |ui| {
                for (index, (_, name)) in choices.iter().enumerate() {
                    ui.selectable_value(&mut selected, index, *name);
                }
            });
        if selected != initial {
            let key = choices[selected].0;
            match key {
                "aces" if self.settings["rustAcesDisplay"].is_null() => {
                    match imager::bake_display(None, "", "", "") {
                        Ok(display) => {
                            self.settings["rustAcesDisplay"] = display;
                            self.set_view_transform(key);
                        }
                        Err(error) => self.status = format!("ACES: {error}"),
                    }
                }
                "ocio" if self.settings["rustOcioDisplay"].is_null() => self.open_ocio_config(),
                _ => self.set_view_transform(key),
            }
        }
        if self.settings["viewTransform"] != "ocio" {
            return;
        }
        if controls::button(ui, "Load OCIO config…").clicked() {
            self.open_ocio_config();
        }

        let config = &self.settings["rustOcioDisplay"];
        let path = config["path"].as_str().unwrap_or_default();
        if let Some(name) = Path::new(path).file_name() {
            ui.label(name.to_string_lossy()).on_hover_text(path);
        }
        let old_display = config["display"].as_str().unwrap_or_default();
        let old_view = config["view"].as_str().unwrap_or_default();
        let old_input = config["input"].as_str().unwrap_or_default();
        let display = imager_combo(
            ui,
            "Display",
            old_display,
            config["displays"]
                .as_object()
                .into_iter()
                .flat_map(|displays| displays.keys().map(String::as_str)),
        );
        let view = imager_combo(
            ui,
            "View",
            if display == old_display { old_view } else { "" },
            json_strings(&config["displays"][&display]),
        );
        let input = imager_combo(
            ui,
            "Linear Rec.709 input",
            old_input,
            json_strings(&config["spaces"]),
        );
        if display != old_display || view != old_view || input != old_input {
            let path = PathBuf::from(path);
            self.load_ocio_config(&path, &display, &view, &input);
        }
    }

    fn set_view_transform(&mut self, key: &str) {
        self.settings["viewTransform"] = json!(key);
        self.dirty = true;
        self.unsaved = true;
    }

    fn open_ocio_config(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("OpenColorIO config", &["ocio", "ocioz"])
            .pick_file()
        {
            self.load_ocio_config(&path, "", "", "");
        }
    }

    fn load_ocio_config(&mut self, path: &Path, display: &str, view: &str, input: &str) {
        let Some(path_text) = path.to_str() else {
            self.status = "OpenColorIO config path must be valid UTF-8".into();
            return;
        };
        match imager::bake_display(Some(path), display, view, input) {
            Ok(mut config) => {
                config["path"] = json!(path_text);
                self.settings["rustOcioDisplay"] = config;
                self.set_view_transform("ocio");
                self.status = "Loaded OCIO display transform".into();
            }
            Err(error) => self.status = format!("OpenColorIO: {error}"),
        }
    }

    pub(crate) fn display_lut_controls(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if controls::button(ui, "Load LUT…").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Cube LUT", &["cube"])
                    .pick_file()
            {
                match imager::load_lut(&path) {
                    Ok(lut) => {
                        self.settings["rustDisplayLut"] = lut;
                        self.dirty = true;
                        self.unsaved = true;
                    }
                    Err(error) => self.status = format!("LUT: {error}"),
                }
            }
            if !self.settings["rustDisplayLut"].is_null()
                && controls::button(ui, "Clear LUT").clicked()
            {
                self.settings["rustDisplayLut"] = Value::Null;
                self.dirty = true;
                self.unsaved = true;
            }
        });
        if let Some(name) = self.settings["rustDisplayLut"]["name"].as_str() {
            ui.label(name);
            self.setting_slider(ui, "rustDisplayLutStrength", "LUT strength", 0.0..=1., 1.);
        }
    }
}

fn json_strings(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn imager_combo<'a>(
    ui: &mut egui::Ui,
    label: &str,
    current: &str,
    options: impl IntoIterator<Item = &'a str>,
) -> String {
    let mut choice = current.to_owned();
    ui.label(label);
    egui::ComboBox::from_id_salt(label)
        .width(ui.available_width())
        .selected_text(&choice)
        .show_ui(ui, |ui| {
            for option in options {
                ui.selectable_value(&mut choice, option.to_owned(), option);
            }
        });
    choice
}

#[cfg(test)]
mod idle_refinement_tests {
    use super::*;

    #[test]
    fn idle_refinement_ignores_scene_values_and_preserves_user_choice_on_project_open() {
        let mut app = crate::model_editor::tests::app();
        assert!(!app.path_preview_enabled());
        let dir = tempfile::tempdir().unwrap();
        for enabled in [true, false] {
            app.set_idle_refinement(enabled);
            for stored in [json!(null), json!(true), json!(false)] {
                let doc = Document::sphere();
                let assets = SceneAssets::new(&doc);
                app.install_opened_scene(
                    dir.path().join("Scene.beaver"),
                    doc,
                    assets,
                    json!({"rustPathTracing": stored}),
                    true,
                );
                assert_eq!(app.path_preview_enabled(), enabled);
                assert_eq!(app.settings["rustPathTracing"], enabled);
                app.settings["rustPathTracing"] = json!(!enabled);
                app.reset_refinement();
                assert_eq!(app.path_preview_enabled(), enabled);
            }
        }
    }

    #[test]
    fn idle_refinement_preserves_user_changes_during_failed_import_and_rollback() {
        let mut app = crate::model_editor::tests::app();
        for enabled in [true, false] {
            app.set_idle_refinement(!enabled);
            let (release, blocked) = std::sync::mpsc::channel();
            app.start_local_import(false, move || {
                blocked.recv().unwrap();
                Err("Painter import failed".into())
            });
            app.set_idle_refinement(enabled);
            release.send(()).unwrap();
            app.finish_local_import();
            assert_eq!(app.path_preview_enabled(), enabled);
            assert_eq!(app.settings["rustPathTracing"], enabled);
            assert!(app.status.contains("Painter import failed"));
        }
    }
}
