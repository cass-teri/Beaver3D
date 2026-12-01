//! Cancellable background rendering. Each job owns an immutable scene snapshot;
//! dropping a preview can never publish an old image into a later preview.
use crate::{
    assets::SceneAssets,
    denoise::{self, RenderImages},
    document::Document,
    pathtrace::{DirectGi, DirectLighting, Film, TraceScene, adaptive, info},
    viewport::{Camera, RenderOptions, Spectrum, SurfaceOverride},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use eframe::egui::{ColorImage, Context};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Complete,
    Cancelled,
    Failed(String),
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct DirectLightingRequest {
    pub gi: DirectGi,
    pub ao_distance: f32,
    pub ao_texture: Option<String>,
}

pub(crate) const MAX_SAMPLES: u32 = 65_536;

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(crate) struct Sampling {
    pub coherent_ratio: f32,
    pub static_noise: bool,
    pub parallel_samples: u32,
    pub gpu_budget_mib: u32,
    // Zero lets each backend pick its existing default.
    pub chunk_edge: usize,
    pub flush_samples: u32,
}

impl Default for Sampling {
    fn default() -> Self {
        Self {
            coherent_ratio: 0.,
            static_noise: true,
            parallel_samples: 1,
            gpu_budget_mib: 0,
            chunk_edge: 0,
            flush_samples: 1,
        }
    }
}

impl Sampling {
    pub(crate) fn frame_seed(self, document: &Document) -> u32 {
        if self.static_noise {
            return 0;
        }
        let time = document.usd.as_ref().and_then(|usd| usd["time"].as_f64());
        let bits = time.filter(|time| *time != 0.).unwrap_or(0.).to_bits();
        let seed = (bits as u32) ^ ((bits >> 32) as u32).wrapping_mul(0x9e3779b9);
        let seed = document.turntable.as_ref().map_or(seed, |track| {
            let bits = (track.frame / track.fps).to_bits();
            seed ^ (bits as u32) ^ ((bits >> 32) as u32).wrapping_mul(0x9e3779b9)
        });
        document.animations.iter().fold(seed, |seed, clip| {
            let bits = (clip.frame / clip.fps).to_bits();
            seed.rotate_left(7)
                ^ (bits as u32)
                ^ ((bits >> 32) as u32).wrapping_mul(0x9e3779b9)
                ^ (clip.take as u32).wrapping_mul(0x85ebca6b)
        })
    }
}

#[derive(Clone)]
pub(crate) enum RenderGpu {
    Devices(Vec<Arc<crate::gpu::RenderDevice>>),
    #[cfg(test)]
    Context(Arc<crate::gpu::GpuContext>),
}

impl RenderGpu {
    fn contexts(&self) -> Result<Vec<Arc<crate::gpu::GpuContext>>, String> {
        match self {
            Self::Devices(devices) => devices.iter().map(|device| device.context()).collect(),
            #[cfg(test)]
            Self::Context(context) => Ok(vec![context.clone()]),
        }
    }
}

/// Cooperative pause gate shared by the job and all local render workers.
/// In-flight work finishes before the next checkpoint; accumulation stays alive.
#[derive(Default)]
pub(crate) struct RenderPause {
    paused: Mutex<bool>,
    wake: Condvar,
    #[cfg(test)]
    waiting: AtomicU32,
}
impl RenderPause {
    pub(crate) fn is_paused(&self) -> bool {
        *self.paused.lock().unwrap()
    }

    pub(crate) fn checkpoint(&self, cancel: &AtomicBool) -> bool {
        let mut paused = self.paused.lock().unwrap();
        while *paused && !cancel.load(Ordering::Relaxed) {
            #[cfg(test)]
            self.waiting.fetch_add(1, Ordering::Relaxed);
            paused = self.wake.wait(paused).unwrap();
            #[cfg(test)]
            self.waiting.fetch_sub(1, Ordering::Relaxed);
        }
        !cancel.load(Ordering::Relaxed)
    }
}

#[derive(Clone)]
pub struct Request {
    pub(crate) pause: Option<Arc<RenderPause>>,
    pub sampling: Sampling,
    pub adaptive: Option<adaptive::Settings>,
    pub info: Option<info::Settings>,
    pub direct_lighting: Option<DirectLightingRequest>,
    pub pmc: Option<crate::pathtrace::pmc::Settings>,
    pub(crate) gpu: Option<RenderGpu>,
    pub denoise: denoise::Settings,
    pub document: Document,
    pub assets: SceneAssets,
    pub camera: Camera,
    pub options: RenderOptions,
    pub size: [usize; 2],
    pub region: Option<denoise::Rect>,
    pub samples: u32,
    pub bounces: u32,
    pub full_render: bool,
    pub caustics: Option<crate::pathtrace::caustics::Settings>,
}
impl Request {
    pub(crate) fn checkpoint(&self, cancel: &AtomicBool) -> bool {
        self.pause.as_ref().map_or_else(
            || !cancel.load(Ordering::Relaxed),
            |pause| pause.checkpoint(cancel),
        )
    }

    pub(crate) fn output_rect(&self) -> denoise::Rect {
        self.region
            .unwrap_or_else(|| denoise::Rect::full(self.size))
    }

    pub(crate) fn trace_rect(&self) -> denoise::Rect {
        let halo = if self.info.is_some() {
            0
        } else {
            self.options.style_finish().halo(self.size)
                + self.options.post_process.halo(self.size)
                + if self.denoise.active() {
                    denoise::HALO
                } else {
                    0
                }
        };
        self.output_rect().expanded(self.size, halo)
    }
}

struct State {
    started: Instant,
    elapsed: Mutex<Option<Duration>>,
    pause: Arc<RenderPause>,
    backend: Mutex<String>,
    cancel: AtomicBool,
    finished: AtomicBool,
    samples: AtomicU32,
    completed_samples: AtomicU32,
    image: Mutex<Option<RenderImages>>,
    final_image: Mutex<Option<ColorImage>>,
    final_alpha: Mutex<Option<Vec<u8>>>,
    final_linear: Mutex<Option<LinearImage>>,
    outcome: Mutex<Option<Outcome>>,
}
enum Export {
    Upscale,
    Multilayer(PathBuf),
    Deep(PathBuf, crate::pathtrace::deep::Settings),
    Sequence(Sequence),
}

pub(crate) struct Sequence {
    pub animation: Option<usize>,
    pub take: usize,
    /// Other unmuted timeline tracks `(animation, take)`, evaluated at the same
    /// moment as each primary frame and held at their take's ends.
    pub others: Vec<(usize, usize)>,
    pub start: i64,
    pub end: i64,
    pub step: u32,
    pub exr: bool,
    pub directory: PathBuf,
}

impl Sequence {
    fn frame_count(&self) -> Result<u32, String> {
        let span = self
            .end
            .checked_sub(self.start)
            .filter(|span| *span >= 0)
            .ok_or("Use an ascending animation frame range")?;
        if self.step == 0 {
            return Err("Animation frame step must be positive".into());
        }
        let count = (span as u64) / u64::from(self.step) + 1;
        u32::try_from(count)
            .ok()
            .filter(|count| *count <= 1_000_000)
            .ok_or("An animation sequence can contain at most 1,000,000 frames".into())
    }
    fn path(&self, frame: i64) -> PathBuf {
        self.directory.join(format!(
            "frame_{frame:06}.{}",
            if self.exr { "exr" } else { "png" }
        ))
    }
}

pub struct RenderJob {
    state: Arc<State>,
    pub target: u32,
    pub(crate) sequence_directory: Option<PathBuf>,
}

/// Sample-based wall-clock estimate, including preparation. Finishing work such
/// as denoising and file encoding has no sample count and cannot be estimated.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RenderProgress {
    pub samples: u32,
    pub target: u32,
    pub elapsed: Duration,
    pub estimated_total: Option<Duration>,
    pub remaining: Option<Duration>,
}

impl RenderProgress {
    fn new(samples: u32, target: u32, elapsed: Duration) -> Self {
        let samples = samples.min(target);
        let estimated_total = (samples > 0 && samples < target)
            .then(|| elapsed.mul_f64(f64::from(target) / f64::from(samples)));
        Self {
            samples,
            target,
            elapsed,
            estimated_total,
            remaining: estimated_total.map(|total| total.saturating_sub(elapsed)),
        }
    }

    pub(crate) fn fraction(self) -> f32 {
        self.samples as f32 / self.target.max(1) as f32
    }
}

impl RenderJob {
    pub(crate) fn start_sequence(
        mut request: Request,
        context: Context,
        sequence: Sequence,
    ) -> Result<Self, String> {
        let count = sequence.frame_count()?;
        let target = request
            .samples
            .checked_mul(count)
            .ok_or("Animation sample count is too large")?;
        if let Some(animation) = sequence.animation {
            let clip = request
                .document
                .animations
                .get(animation)
                .ok_or("Missing FBX animation")?;
            let (start, end) = clip.range(sequence.take)?;
            if (sequence.start as f64) < start || (sequence.end as f64) > end {
                return Err("Animation range is outside the selected take".into());
            }
        } else {
            let track = request
                .document
                .turntable
                .as_ref()
                .ok_or("Missing turntable track")?;
            track.validate(&request.document)?;
            if sequence.start < track.start || sequence.end > track.end {
                return Err("Sequence range is outside the turntable track".into());
            }
        }
        for &(animation, take) in &sequence.others {
            if Some(animation) == sequence.animation {
                return Err("An animation track is listed twice".into());
            }
            request
                .document
                .animations
                .get(animation)
                .ok_or("Missing FBX animation")?
                .range(take)?;
        }
        if sequence.exr && request.info.is_some() {
            return Err("Info sequences use PNG output".into());
        }
        if !sequence.directory.is_dir() {
            return Err("Choose an existing animation output folder".into());
        }
        if sequence.directory.join("sequence.json").exists() {
            return Err("This folder already contains an animation sequence".into());
        }
        // Check every destination before rendering anything. Never overwrite a
        // previous sequence, including partial output from a cancelled render.
        for index in 0..count {
            let frame = sequence.start + i64::from(index) * i64::from(sequence.step);
            if sequence.path(frame).exists() {
                return Err("Animation output already exists; choose a new folder".into());
            }
        }
        request.full_render = true;
        request.document.framing_bounds = Some(request.document.bounds());
        request.options.painted_cinema.retain_linear |= sequence.exr;
        // Captured shutter geometry belongs to the old still frame.
        request.options.camera_optics.geometry = None;
        request.options.camera_optics.shutter = None;
        let directory = sequence.directory.clone();
        let mut job = Self::start_worker(request, Some(context), Some(Export::Sequence(sequence)));
        job.target = target;
        job.sequence_directory = Some(directory);
        Ok(job)
    }

    pub fn start(request: Request, context: Option<Context>) -> Self {
        Self::start_worker(request, context, None)
    }

    pub(crate) fn start_upscaled(request: Request, context: Context) -> Self {
        Self::start_worker(request, Some(context), Some(Export::Upscale))
    }

    pub(crate) fn start_layered(request: Request, context: Context, path: PathBuf) -> Self {
        Self::start_worker(request, Some(context), Some(Export::Multilayer(path)))
    }

    pub(crate) fn start_deep(
        request: Request,
        context: Context,
        path: PathBuf,
        settings: crate::pathtrace::deep::Settings,
    ) -> Self {
        Self::start_worker(request, Some(context), Some(Export::Deep(path, settings)))
    }

    fn start_worker(
        mut request: Request,
        context: Option<Context>,
        export: Option<Export>,
    ) -> Self {
        let pause = request.pause.get_or_insert_with(Default::default).clone();
        let state = Arc::new(State {
            started: Instant::now(),
            elapsed: Mutex::new(None),
            pause,
            backend: Mutex::new(if request.info.is_some() {
                "Info Channel (CPU)".into()
            } else if request.options.transport.spectrum != Spectrum::Rgb {
                "Spectral (CPU)".into()
            } else if request.pmc.is_some() {
                "PMC (CPU)".into()
            } else if request.options.transport.neural_cache {
                "Neural Radiance Cache (CPU)".into()
            } else if request.options.transport.surface_override != SurfaceOverride::Off {
                "Surface override (CPU)".into()
            } else if crate::pathtrace::uses_dielectric_priorities(&request.document) {
                "Dielectric priorities (CPU)".into()
            } else if crate::pathtrace::uses_light_masks(&request.document) {
                "Light linking (CPU)".into()
            } else if request.adaptive.is_some() && request.gpu.is_none() {
                "Adaptive sampling (CPU)".into()
            } else if request.options.camera_optics.requires_cpu() {
                "Camera optics (CPU)".into()
            } else if request
                .options
                .paint_layers()
                .is_some_and(crate::shader_presets::PaintedCinema::requires_cpu)
            {
                "Render pass (CPU)".into()
            } else if request.options.render_layer.is_some() {
                "Render layer (CPU)".into()
            } else if request.gpu.is_some() {
                "Preparing GPU".into()
            } else {
                "CPU".into()
            }),
            cancel: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            samples: AtomicU32::new(0),
            completed_samples: AtomicU32::new(0),
            image: Mutex::new(None),
            final_image: Mutex::new(None),
            final_alpha: Mutex::new(None),
            final_linear: Mutex::new(None),
            outcome: Mutex::new(None),
        });
        let job = Self {
            state: state.clone(),
            sequence_directory: None,
            target: if matches!(export, Some(Export::Multilayer(_))) {
                request.samples * (crate::shader_presets::PaintedCinema::LAST_PASS + 1)
            } else {
                request.samples
            },
        };
        let spawn = std::thread::Builder::new()
            .name("beaver-pathtrace".into())
            .spawn(move || {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match export {
                        Some(Export::Upscale) => run_upscaled(request, &state, context.as_ref()),
                        Some(Export::Multilayer(path)) => {
                            run_layered(request, &state, context.as_ref(), &path)
                        }
                        Some(Export::Deep(path, settings)) => {
                            run_deep(request, &state, context.as_ref(), &path, settings)
                        }
                        Some(Export::Sequence(sequence)) => {
                            run_sequence(request, &state, context.as_ref(), &sequence)
                        }
                        None => run(request, &state, context.as_ref()),
                    }));
                let mut outcome = result.unwrap_or_else(|_| {
                    Outcome::Failed(
                        "The render worker stopped unexpectedly. Try a lower resolution.".into(),
                    )
                });
                // Serialize completion with pause requests, including requests after
                // the last render checkpoint but before publishing the outcome.
                let mut paused = state.pause.paused.lock().unwrap();
                while outcome == Outcome::Complete
                    && *paused
                    && !state.cancel.load(Ordering::Relaxed)
                {
                    paused = state.pause.wake.wait(paused).unwrap();
                }
                if outcome == Outcome::Complete && state.cancel.load(Ordering::Relaxed) {
                    outcome = Outcome::Cancelled;
                }
                *state.outcome.lock().unwrap() = Some(outcome);
                *state.elapsed.lock().unwrap() = Some(state.started.elapsed());
                *paused = false;
                state.finished.store(true, Ordering::Release);
                drop(paused);
                if let Some(ctx) = context {
                    ctx.request_repaint();
                }
            });
        if let Err(error) = spawn {
            *job.state.outcome.lock().unwrap() = Some(Outcome::Failed(error.to_string()));
            *job.state.elapsed.lock().unwrap() = Some(job.state.started.elapsed());
            job.state.finished.store(true, Ordering::Release);
        }
        job
    }
    pub fn backend(&self) -> String {
        self.state.backend.lock().unwrap().clone()
    }
    pub fn cancel(&self) {
        // Use the waiter's mutex so a cancellation cannot lose its wakeup.
        let mut paused = self.state.pause.paused.lock().unwrap();
        self.state.cancel.store(true, Ordering::Relaxed);
        *paused = false;
        self.state.pause.wake.notify_all();
    }
    pub fn set_paused(&self, value: bool) {
        let mut paused = self.state.pause.paused.lock().unwrap();
        if !self.finished() && !self.state.cancel.load(Ordering::Relaxed) {
            *paused = value;
            self.state.pause.wake.notify_all();
        }
    }
    pub fn is_paused(&self) -> bool {
        self.state.pause.is_paused()
    }
    pub fn finished(&self) -> bool {
        self.state.finished.load(Ordering::Acquire)
    }
    pub fn samples(&self) -> u32 {
        self.state.completed_samples.load(Ordering::Relaxed)
            + self.state.samples.load(Ordering::Relaxed)
    }
    pub(crate) fn progress(&self) -> RenderProgress {
        let elapsed = self
            .state
            .elapsed
            .lock()
            .unwrap()
            .unwrap_or_else(|| self.state.started.elapsed());
        RenderProgress::new(self.samples(), self.target, elapsed)
    }
    pub fn take_image(&self) -> Option<RenderImages> {
        self.state.image.lock().unwrap().take()
    }
    pub fn take_final_linear(&self) -> Option<LinearImage> {
        self.state.final_linear.lock().unwrap().take()
    }
    pub fn take_final_alpha(&self) -> Option<Vec<u8>> {
        self.state.final_alpha.lock().unwrap().take()
    }
    pub fn take_final_image(&self) -> Option<ColorImage> {
        self.state.final_image.lock().unwrap().take()
    }
    pub fn outcome(&self) -> Option<Outcome> {
        self.state.outcome.lock().unwrap().clone()
    }
}

fn run_sequence(
    mut request: Request,
    state: &State,
    context: Option<&Context>,
    sequence: &Sequence,
) -> Outcome {
    let count = match sequence.frame_count() {
        Ok(count) => count,
        Err(error) => return Outcome::Failed(error),
    };
    if !state.pause.checkpoint(&state.cancel) {
        return Outcome::Cancelled;
    }
    let primary = sequence.animation.map(|i| &request.document.animations[i]);
    let fps = request
        .document
        .turntable
        .as_ref()
        .map_or_else(|| primary.unwrap().fps, |t| t.fps);
    let tracks: Vec<_> = sequence
        .animation
        .map(|i| (i, sequence.take))
        .into_iter()
        .chain(sequence.others.iter().copied())
        .collect();
    let manifest = serde_json::json!({
        "version": 1,
        "source": primary.map_or("Turntable", |c| c.name.as_str()),
        "take": primary.map_or("Turntable", |c| c.takes[sequence.take].name.as_str()),
        "sourceFramesPerSecond": fps, "outputFramesPerSecond": fps / f64::from(sequence.step),
        "firstFrame": sequence.start, "lastFrame": sequence.start + i64::from(count - 1) * i64::from(sequence.step),
        "step": sequence.step, "plannedFrames": count, "imageSize": request.output_rect().size(),
        "format": if sequence.exr { "linear OpenEXR" } else { "display PNG" },
        "turntable": request.document.turntable,
        "tracks": tracks.iter().map(|&(animation, take)| {
            let clip = &request.document.animations[animation];
            serde_json::json!({ "source": clip.name, "take": clip.takes[take].name })
        }).collect::<Vec<_>>(),
    });
    let write_manifest = (|| -> Result<(), String> {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(sequence.directory.join("sequence.json"))
            .map_err(|e| e.to_string())?;
        file.write_all(&serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())
    })();
    if let Err(error) = write_manifest {
        return Outcome::Failed(format!("Could not save animation metadata: {error}"));
    }
    for index in 0..count {
        if !state.pause.checkpoint(&state.cancel) {
            return Outcome::Cancelled;
        }
        let frame = sequence.start + i64::from(index) * i64::from(sequence.step);
        if let Some(animation) = sequence.animation
            && let Err(error) =
                request
                    .document
                    .evaluate_fbx_frame(animation, sequence.take, frame as f64)
        {
            return Outcome::Failed(format!("Frame {frame}: {error}"));
        }
        let seconds = frame as f64 / fps;
        for &(animation, take) in &sequence.others {
            let clip = &request.document.animations[animation];
            let local = clip
                .range(take)
                .map(|(start, end)| (seconds * clip.fps).clamp(start, end));
            if let Err(error) =
                local.and_then(|local| request.document.evaluate_fbx_frame(animation, take, local))
            {
                return Outcome::Failed(format!("Frame {frame}: {error}"));
            }
        }
        if let Some(turntable) = request.document.turntable.clone() {
            if let Err(error) =
                turntable.apply(&mut request.document, &mut request.camera, frame as f64)
            {
                return Outcome::Failed(format!("Frame {frame}: {error}"));
            }
            request.document.turntable.as_mut().unwrap().frame = frame as f64;
        }
        state.final_image.lock().unwrap().take();
        state.final_alpha.lock().unwrap().take();
        state.final_linear.lock().unwrap().take();
        state.samples.store(0, Ordering::Relaxed);
        state
            .completed_samples
            .store(index * request.samples, Ordering::Relaxed);
        let result = run(request.clone(), state, context);
        if result != Outcome::Complete {
            return result;
        }
        if !state.pause.checkpoint(&state.cancel) {
            return Outcome::Cancelled;
        }
        let path = sequence.path(frame);
        let result = if sequence.exr {
            let linear = state.final_linear.lock().unwrap();
            linear
                .as_ref()
                .ok_or_else(|| "Render did not produce linear pixels".to_owned())
                .and_then(|image| image.save(&path))
        } else {
            let image = state.final_image.lock().unwrap();
            let alpha = state.final_alpha.lock().unwrap();
            image
                .as_ref()
                .ok_or_else(|| "Render did not produce an image".to_owned())
                .and_then(|image| write_png_with_alpha(&path, image, alpha.as_deref()))
        };
        if let Err(error) = result {
            return Outcome::Failed(format!("Could not save frame {frame}: {error}"));
        }
        if let Some(context) = context {
            context.request_repaint();
        }
    }
    state.samples.store(0, Ordering::Relaxed);
    state
        .completed_samples
        .store(count * request.samples, Ordering::Relaxed);
    *state.backend.lock().unwrap() =
        format!("Saved {count} frames to {}", sequence.directory.display());
    Outcome::Complete
}
impl Drop for RenderJob {
    fn drop(&mut self) {
        self.cancel();
    }
}
pub(crate) const EXPORT_PREVIEW_INTERVAL: Duration = Duration::from_millis(250);

/// Export previews only show progress, so they follow the interval whatever the
/// flush setting. A small flush must not stall a final render with readbacks.
pub(crate) fn export_preview_due(last: Option<Instant>) -> bool {
    last.is_none_or(|last| last.elapsed() >= EXPORT_PREVIEW_INTERVAL)
}

/// Viewport updates pause tracing while the film is converted (and, on the GPU,
/// read back). At the default flush, wait this multiple of the previous update's
/// cost before the next one, so updates take at most about a fifth of the time.
const PREVIEW_COST_RATIO: u32 = 4;

#[derive(Default)]
pub(crate) struct PreviewCadence {
    last: Option<Instant>,
    cost: Duration,
}

impl PreviewCadence {
    pub(crate) fn due(&self) -> bool {
        self.last
            .is_none_or(|last| last.elapsed() >= self.cost * PREVIEW_COST_RATIO)
    }

    pub(crate) fn published(&mut self, started: Instant) {
        let now = Instant::now();
        self.cost = now.saturating_duration_since(started);
        self.last = Some(now);
    }
}

fn export_preview_pixels(
    rect: denoise::Rect,
    stride: usize,
) -> ([usize; 2], impl Iterator<Item = usize>) {
    let [width, height] = rect.size();
    let edge = width.max(height).max(640);
    let preview_width = (width * 640 / edge).max(1);
    let preview_height = (height * 640 / edge).max(1);
    let indices = (0..preview_height).flat_map(move |y| {
        let row = (rect.y + (2 * y + 1) * height / (2 * preview_height)) * stride;
        (0..preview_width).map(move |x| row + rect.x + (2 * x + 1) * width / (2 * preview_width))
    });
    ([preview_width, preview_height], indices)
}

pub(crate) fn export_preview(image: &ColorImage) -> ColorImage {
    export_preview_region(image, denoise::Rect::full(image.size))
}

pub(crate) fn export_preview_region(image: &ColorImage, rect: denoise::Rect) -> ColorImage {
    let (size, indices) = export_preview_pixels(rect, image.size[0]);
    ColorImage::new(size, indices.map(|index| image.pixels[index]).collect())
}

fn decode_ao_texture(encoded: &str) -> Result<crate::assets::ImageMap, String> {
    let bytes = STANDARD
        .decode(encoded)
        .map_err(|error| error.to_string())?;
    crate::assets::ImageMap::decode_color(&bytes)
}

pub(crate) fn prepare_scene(
    request: &Request,
    cancel: &AtomicBool,
) -> Result<Option<TraceScene>, String> {
    prepare_scene_at(
        request,
        &request.document,
        request.document.bounds(),
        cancel,
    )
}

fn prepare_scene_at(
    request: &Request,
    document: &Document,
    bounds: (crate::document::V3, f32),
    cancel: &AtomicBool,
) -> Result<Option<TraceScene>, String> {
    let caustics = request.caustics.filter(|_| {
        request.options.transport.spectrum == Spectrum::Rgb
            && request.options.transport.surface_override != SurfaceOverride::Clay
    });
    let caustic_guide = caustics.and_then(|_| {
        crate::pathtrace::caustics::guide_bounds_at(document, &request.assets, bounds, cancel)
    });
    let Some(mut scene) = TraceScene::with_bounds(document, request.assets.clone(), bounds, cancel)
    else {
        return Ok(None);
    };
    scene.frame_seed = request.sampling.frame_seed(&request.document);
    if let Some(layer) = &request.options.render_layer {
        scene.set_render_layer(document, layer);
    }
    scene.pmc = request.pmc;
    if request.options.transport.spectrum == Spectrum::Rgb
        && request.options.transport.neural_cache
        && request.pmc.is_none()
        && request.info.is_none()
        && request.direct_lighting.is_none()
        && request.bounces > 2
    {
        scene.enable_neural_cache();
    }
    scene.ray_epsilon = request.options.transport.ray_epsilon;
    scene.alpha_shadows = request.options.transport.alpha_shadows;
    scene.translucent_shadows = request.options.transport.translucent_shadows && caustics.is_none();
    scene.surface_override = request.options.transport.surface_override;
    if let Some(lighting) = &request.direct_lighting {
        let ao_texture = match lighting
            .ao_texture
            .as_deref()
            .map(decode_ao_texture)
            .transpose()
        {
            Ok(texture) => texture,
            Err(error) => return Err(format!("AO texture: {error}")),
        };
        scene.direct_lighting = Some(DirectLighting {
            gi: lighting.gi,
            ao_distance: lighting.ao_distance,
            ao_texture,
        });
    } else if let Some(settings) = caustics
        && !scene.prepare_caustics(settings, caustic_guide, cancel)
    {
        return Ok(None);
    }
    Ok(Some(scene))
}

fn run_upscaled(mut request: Request, state: &State, context: Option<&Context>) -> Outcome {
    let region = match validate_request(&request) {
        Ok(region) => region,
        Err(error) => return Outcome::Failed(error),
    };
    if !state.pause.checkpoint(&state.cancel) {
        return Outcome::Cancelled;
    }
    let preserve_rgb = request.options.environment_background;
    request.size = request.size.map(|edge| edge.div_ceil(2));
    request.region = None;
    let outcome = run(request, state, context);
    if outcome != Outcome::Complete {
        return outcome;
    }
    if !state.pause.checkpoint(&state.cancel) {
        return Outcome::Cancelled;
    }
    let Some(image) = state.final_image.lock().unwrap().take() else {
        return Outcome::Failed("The upsampler did not receive a render.".into());
    };
    let as_byte = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
    let Some(pixels) = crate::upsample::resize(
        image.size,
        region,
        |index| {
            image.pixels[index]
                .to_array()
                .map(|value| f32::from(value) / 255.)
        },
        |[r, g, b, a]| {
            eframe::egui::Color32::from_rgba_premultiplied(
                as_byte(r.min(a)),
                as_byte(g.min(a)),
                as_byte(b.min(a)),
                as_byte(a),
            )
        },
        &state.cancel,
    ) else {
        return Outcome::Cancelled;
    };
    let alpha = state.final_alpha.lock().unwrap().take();
    if let Some(alpha) = alpha {
        let Some(alpha) = crate::upsample::resize(
            image.size,
            region,
            |index| [0., 0., 0., f32::from(alpha[index]) / 255.],
            |value| as_byte(value[3]),
            &state.cancel,
        ) else {
            return Outcome::Cancelled;
        };
        *state.final_alpha.lock().unwrap() = Some(alpha);
    }
    let linear = state.final_linear.lock().unwrap().take();
    if let Some(linear) = linear {
        let Some(pixels) = crate::upsample::resize(
            linear.size,
            region,
            |index| {
                let [r, g, b, a] = linear.pixels[index];
                let weight = if preserve_rgb { 1. } else { a };
                [r * weight, g * weight, b * weight, a]
            },
            |[r, g, b, a]| {
                if preserve_rgb {
                    [r, g, b, a]
                } else if a > 1e-6 {
                    [r / a, g / a, b / a, a]
                } else {
                    [0., 0., 0., a]
                }
            },
            &state.cancel,
        ) else {
            return Outcome::Cancelled;
        };
        *state.final_linear.lock().unwrap() = Some(LinearImage {
            size: region.size(),
            pixels,
        });
    }
    *state.final_image.lock().unwrap() = Some(ColorImage::new(region.size(), pixels));
    state.backend.lock().unwrap().push_str(" + 2× upsampling");
    Outcome::Complete
}

fn run_deep(
    request: Request,
    state: &State,
    context: Option<&Context>,
    path: &Path,
    settings: crate::pathtrace::deep::Settings,
) -> Outcome {
    if let Err(error) = validate_request(&request) {
        return Outcome::Failed(error);
    }
    if !state.pause.checkpoint(&state.cancel) {
        return Outcome::Cancelled;
    }
    *state.backend.lock().unwrap() = "Deep image (CPU)".into();
    let scene = match prepare_scene(&request, &state.cancel) {
        Ok(Some(scene)) => scene,
        Ok(None) => return Outcome::Cancelled,
        Err(error) => return Outcome::Failed(error),
    };
    let motion = match prepare_motion(&request, &state.cancel) {
        Ok(Some(motion)) => motion,
        Ok(None) => return Outcome::Cancelled,
        Err(error) => return Outcome::Failed(error),
    };
    let temporary = match open_exr_temp(path) {
        Ok(file) => file,
        Err(error) => return Outcome::Failed(error),
    };
    let height = request.output_rect().height;
    let image = crate::pathtrace::deep::render(
        std::io::BufWriter::new(temporary.as_file()),
        &request,
        &scene,
        &motion,
        settings,
        &state.cancel,
        |rows| {
            let progress = (u64::from(request.samples) * rows as u64 / height as u64) as u32;
            state.samples.store(progress, Ordering::Relaxed);
            if let Some(context) = context {
                context.request_repaint();
            }
        },
    );
    match image {
        Err(error) => Outcome::Failed(error.to_string()),
        Ok(None) => Outcome::Cancelled,
        Ok(Some(image)) => {
            if !state.pause.checkpoint(&state.cancel) {
                return Outcome::Cancelled;
            }
            if let Err(error) = commit_exr(temporary, path) {
                return Outcome::Failed(error);
            }
            *state.final_image.lock().unwrap() = Some(image);
            *state.backend.lock().unwrap() = format!("Saved {}", path.display());
            Outcome::Complete
        }
    }
}

fn run_layered(
    mut request: Request,
    state: &State,
    context: Option<&Context>,
    path: &Path,
) -> Outcome {
    use crate::shader_presets::{PaintedCinema, ShaderPreset};
    let mut paint = request.options.painted_cinema;
    paint.retain_linear = true;
    let rect = request.output_rect();
    let layer_count = PaintedCinema::LAST_PASS as usize + 1;
    let bytes = rect
        .width
        .saturating_mul(rect.height)
        .saturating_mul((layer_count + 4) * 16);
    if bytes > 1024 * 1024 * 1024 {
        return Outcome::Failed(
            "Painted Cinema layers exceed 1 GiB. Reduce resolution or use a render region.".into(),
        );
    }
    if request.options.shader != ShaderPreset::PaintedCinema
        || !request.full_render
        || request.direct_lighting.is_some()
        || request.info.is_some()
    {
        return Outcome::Failed(
            "Multilayer export requires a Painted Cinema beauty render.".into(),
        );
    }
    let mut layers = Vec::with_capacity(layer_count);
    for pass in (1..=PaintedCinema::LAST_PASS).chain(std::iter::once(0)) {
        if !state.pause.checkpoint(&state.cancel) {
            return Outcome::Cancelled;
        }
        state.samples.store(0, Ordering::Relaxed);
        paint.pass = pass;
        request.options.painted_cinema = paint;
        let result = run(request.clone(), state, context);
        if result != Outcome::Complete {
            return result;
        }
        let Some(linear) = state.final_linear.lock().unwrap().take() else {
            return Outcome::Failed("A Painted Cinema pass did not produce linear pixels.".into());
        };
        layers.push((PaintedCinema::pass_label(pass), linear));
        if pass != 0 {
            state.final_image.lock().unwrap().take();
            state.final_alpha.lock().unwrap().take();
            state.samples.store(0, Ordering::Relaxed);
            state
                .completed_samples
                .fetch_add(request.samples, Ordering::Relaxed);
        }
    }
    layers.rotate_right(1);
    if !state.pause.checkpoint(&state.cancel) {
        return Outcome::Cancelled;
    }
    let mattes = match crate::pathtrace::cryptomatte::render(&request, rect, &state.cancel) {
        Ok(Some(mattes)) => mattes,
        Ok(None) => return Outcome::Cancelled,
        Err(error) => return Outcome::Failed(error),
    };
    match LinearImage::save_layers(path, &layers, &mattes, &state.cancel) {
        Ok(true) => {
            *state.final_linear.lock().unwrap() = Some(layers.remove(0).1);
            *state.backend.lock().unwrap() = format!("Saved {}", path.display());
            Outcome::Complete
        }
        Ok(false) => Outcome::Cancelled,
        Err(error) => Outcome::Failed(error),
    }
}

pub(crate) fn prepare_motion(
    request: &Request,
    cancel: &AtomicBool,
) -> Result<Option<Vec<(TraceScene, RenderOptions)>>, String> {
    let optics = &request.options.camera_optics;
    let (Some(geometry), Some((camera, [open, close]))) = (&optics.geometry, &optics.shutter)
    else {
        return Ok(Some(Vec::new()));
    };
    if request.info.is_some() {
        return Ok(Some(Vec::new()));
    }
    let start = geometry.starting_samples(&request.document);
    if start.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let bounds = request.document.bounds();
    let mut document = request.document.clone();
    let count = if open == close {
        1
    } else {
        // Bound retained acceleration structures for large imported stages.
        (1_000_000 / document.triangles.len().max(1))
            .clamp(2, 8)
            .min(request.samples as usize)
    };
    let mut scenes = Vec::with_capacity(count);
    for slice in 0..count {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let time = open + (close - open) * ((slice as f32 + 0.5) / count as f32);
        crate::pathtrace::motion::interpolate_samples(
            &mut document,
            &request.document,
            &start,
            time,
        );
        let Some(scene) = prepare_scene_at(request, &document, bounds, cancel)? else {
            return Ok(None);
        };
        let mut options = request.options.clone();
        options.camera_optics.shutter = Some((camera.clone(), [time, time]));
        scenes.push((scene, options));
    }
    Ok(Some(scenes))
}

fn validate_request(request: &Request) -> Result<denoise::Rect, String> {
    if request.size.contains(&0)
        || request.size.iter().any(|n| *n > 4096)
        || !(1..=MAX_SAMPLES).contains(&request.samples)
        || !(1..=128).contains(&request.bounces)
    {
        return Err("Invalid render dimensions or quality settings".into());
    }
    let region = request.output_rect();
    if region.width == 0
        || region.height == 0
        || region
            .x
            .checked_add(region.width)
            .is_none_or(|right| right > request.size[0])
        || region
            .y
            .checked_add(region.height)
            .is_none_or(|bottom| bottom > request.size[1])
        || (request.region.is_some() && !request.full_render)
    {
        return Err("Invalid render region".into());
    }
    Ok(region)
}

fn run(mut request: Request, state: &State, context: Option<&Context>) -> Outcome {
    let cancelled = || !state.pause.checkpoint(&state.cancel);
    let region = match validate_request(&request) {
        Ok(region) => region,
        Err(error) => return Outcome::Failed(error),
    };
    if cancelled() {
        return Outcome::Cancelled;
    }
    if request
        .options
        .paint_layers()
        .is_some_and(|paint| paint.pass != 0)
        && request.info.is_none()
        && request.direct_lighting.is_none()
    {
        request.denoise.enabled &= request.denoise.passes;
    }
    // ColorImage is premultiplied for display. Keep scene coverage separately
    // when the camera environment must also be written to straight-alpha PNG.
    let mut alpha = (request.full_render
        && request.options.transparent
        && request.options.environment_background
        && request.info.is_none())
    .then(|| vec![0; request.size[0] * request.size[1]]);
    let mut linear = if request.full_render
        && request.info.is_none()
        && request.options.painted_cinema.retain_linear
    {
        match LinearImage::new(request.size) {
            Ok(image) => Some(image),
            Err(error) => return Outcome::Failed(error),
        }
    } else {
        None
    };
    let adaptive = request
        .adaptive
        .filter(|_| request.info.is_none() && request.pmc.is_none());
    let distributed = if request.full_render
        && request.info.is_none()
        && adaptive.is_none()
        && !request.options.transport.neural_cache
        && request.options.camera_optics.geometry.is_none()
    {
        match crate::distributed::render(&request, &state.cancel, |done, total| {
            *state.backend.lock().unwrap() = format!("Distributed CPU ({done}/{total} tiles)");
            state.samples.store(
                (request.samples as usize * done / total) as u32,
                Ordering::Relaxed,
            );
            if let Some(context) = context {
                context.request_repaint();
            }
        }) {
            Ok(film) => film,
            Err(error) => {
                *state.backend.lock().unwrap() = format!("Local fallback: {error}");
                state.samples.store(0, Ordering::Relaxed);
                None
            }
        }
    } else {
        None
    };
    if cancelled() {
        return Outcome::Cancelled;
    }
    if distributed.is_none()
        && let Some(gpu) = &request.gpu
        && !request.options.camera_optics.requires_cpu()
        && request.options.render_layer.is_none()
        && !request
            .options
            .paint_layers()
            .is_some_and(crate::shader_presets::PaintedCinema::requires_cpu)
        && request.direct_lighting.is_none()
        && request.pmc.is_none()
        && request.info.is_none()
        && request.options.transport.spectrum == Spectrum::Rgb
        && !request.options.transport.neural_cache
        && request.options.transport.surface_override == SurfaceOverride::Off
        && !crate::pathtrace::uses_dielectric_priorities(&request.document)
        && !crate::pathtrace::uses_light_masks(&request.document)
    {
        let result = gpu.contexts().and_then(|devices| {
            let devices: Vec<_> = devices.iter().map(Arc::as_ref).collect();
            let names: Vec<_> = devices.iter().map(|gpu| gpu.name.as_str()).collect();
            *state.backend.lock().unwrap() = names.join(" + ");
            crate::gpu::GpuContext::render_on_devices(
                &devices,
                &request,
                &state.cancel,
                alpha.as_deref_mut(),
                linear.as_mut().map(|image| image.pixels.as_mut_slice()),
                |sample, image| {
                    if let Some(image) = image {
                        *state.image.lock().unwrap() = Some(image);
                    }
                    state.samples.store(sample, Ordering::Relaxed);
                    if let Some(context) = context {
                        context.request_repaint();
                    }
                },
            )
        });
        match result {
            Ok(None) => return Outcome::Cancelled,
            Ok(Some(image)) => {
                if cancelled() {
                    return Outcome::Cancelled;
                }
                if request.full_render {
                    *state.final_alpha.lock().unwrap() =
                        alpha.map(|pixels| region.crop(request.size, pixels));
                    *state.final_linear.lock().unwrap() = linear.map(|image| image.crop(region));
                    *state.final_image.lock().unwrap() = Some(region.crop_image(image));
                }
                return Outcome::Complete;
            }
            Err(error) => {
                if cancelled() {
                    return Outcome::Cancelled;
                }
                *state.backend.lock().unwrap() = format!("CPU fallback: {error}");
                state.samples.store(0, Ordering::Relaxed);
                *state.image.lock().unwrap() = None;
                if let Some(context) = context {
                    context.request_repaint();
                }
            }
        }
    }
    let scene = match prepare_scene(&request, &state.cancel) {
        Ok(Some(scene)) => scene,
        Ok(None) => return Outcome::Cancelled,
        Err(error) => return Outcome::Failed(error),
    };
    let motion = match prepare_motion(&request, &state.cancel) {
        Ok(Some(motion)) => motion,
        Ok(None) => return Outcome::Cancelled,
        Err(error) => return Outcome::Failed(error),
    };
    let adaptive = adaptive.map(|mut settings| {
        settings.minimum = settings.minimum.max(motion.len() as u32);
        settings
    });
    let trace_rect = request.trace_rect();
    drop(request.document);
    let diagnostic = request
        .info
        .as_ref()
        .map(|settings| info::Frame::new(settings, &scene, request.size));
    let mut film = distributed.unwrap_or_else(|| Film::new(request.size[0], request.size[1]));
    film.set_sampling(request.sampling);
    if adaptive.is_some() {
        film.enable_adaptive_sampling();
    }
    if request.region.is_some() {
        let trace_rect = adaptive.map_or(trace_rect, |settings| {
            trace_rect.aligned(request.size, settings.group.clamp(1, 4))
        });
        film.set_trace_region(trace_rect);
    }
    let mut guides = None;
    let mut finish = request.options.style_finish();
    if request.options.transport.surface_override != SurfaceOverride::Off {
        finish.strength = 0.;
    }
    let styled = finish.active();
    let rect = denoise::Rect::full(request.size);
    let mut last_preview = None;
    let mut cadence = PreviewCadence::default();
    let mut previous_flush = 0;
    state.samples.store(film.samples, Ordering::Relaxed);
    for sample in film.samples..request.samples {
        if cancelled() {
            return Outcome::Cancelled;
        }
        let (trace_scene, options) = if motion.is_empty() {
            (&scene, &request.options)
        } else {
            let (scene, options) = &motion[sample as usize % motion.len()];
            (scene, options)
        };
        if !film.add_pass(
            trace_scene,
            &request.camera,
            options,
            request.bounces,
            diagnostic.as_ref(),
            &state.cancel,
        ) {
            return Outcome::Cancelled;
        }
        let converged = adaptive.is_some_and(|settings| film.update_convergence(settings));
        let final_pass = film.samples == request.samples || converged;
        let flush = final_pass || film.samples % request.sampling.flush_samples == 0;
        if !flush {
            state.samples.store(film.samples, Ordering::Relaxed);
            continue;
        }
        let custom_flush = request.sampling.flush_samples > 1;
        if let Some(settings) = &request.info {
            if (!request.full_render || context.is_some())
                && (final_pass
                    || (custom_flush && !request.full_render)
                    || export_preview_due(last_preview))
            {
                let image = if request.full_render {
                    let (size, indices) = export_preview_pixels(region, request.size[0]);
                    info::image(
                        &film,
                        settings.channel,
                        size,
                        indices,
                        request.options.transparent,
                    )
                } else {
                    info::image(
                        &film,
                        settings.channel,
                        film.size,
                        0..film.accumulation().len(),
                        request.options.transparent,
                    )
                };
                *state.image.lock().unwrap() = Some(RenderImages::raw(image));
                last_preview = Some(Instant::now());
            }
        } else if !request.full_render {
            let filter = request
                .denoise
                .update_between(previous_flush, film.samples, final_pass);
            previous_flush = film.samples;
            if filter
                || (!styled && cadence.due())
                || custom_flush
                || film.samples.is_power_of_two()
                || final_pass
            {
                let started = Instant::now();
                if (filter || styled) && guides.is_none() {
                    guides = scene.guide_tile(
                        &request.camera,
                        &request.options,
                        request.size,
                        rect,
                        &state.cancel,
                    );
                    if guides.is_none() {
                        return Outcome::Cancelled;
                    }
                }
                let Some(raw) = crate::style_finish::from_guides(
                    film.image(&request.options),
                    finish,
                    request.size,
                    rect,
                    guides.as_deref(),
                    &state.cancel,
                ) else {
                    return Outcome::Cancelled;
                };
                let filtered = if filter {
                    let result = denoise::reconstruct(
                        &film,
                        guides.as_deref().unwrap(),
                        &request.options,
                        request.denoise,
                        &state.cancel,
                    )
                    .and_then(|image| {
                        crate::style_finish::from_guides(
                            image,
                            finish,
                            request.size,
                            rect,
                            guides.as_deref(),
                            &state.cancel,
                        )
                    });
                    if result.is_none() {
                        return Outcome::Cancelled;
                    }
                    result
                } else {
                    None
                };
                *state.image.lock().unwrap() = Some(RenderImages { raw, filtered });
                cadence.published(started);
            }
        } else if context.is_some() && (final_pass || export_preview_due(last_preview)) {
            let (size, indices) = export_preview_pixels(region, request.size[0]);
            let pixels = indices.map(|index| (index, film.accumulation()[index].beauty));
            let image = film.image_from(size, pixels, &request.options);
            *state.image.lock().unwrap() = Some(RenderImages::raw(image));
            last_preview = Some(Instant::now());
        }
        state.samples.store(film.samples, Ordering::Relaxed);
        if let Some(ctx) = context {
            ctx.request_repaint();
        }
        if final_pass {
            break;
        }
    }
    if cancelled() {
        return Outcome::Cancelled;
    }
    if request.full_render {
        if let Some(settings) = &request.info {
            let image = info::image(
                &film,
                settings.channel,
                film.size,
                0..film.accumulation().len(),
                request.options.transparent,
            );
            if cancelled() {
                return Outcome::Cancelled;
            }
            *state.final_image.lock().unwrap() = Some(region.crop_image(image));
            return Outcome::Complete;
        }
        let denoise_linear =
            request.denoise.passes && request.denoise.update_between(0, film.samples, true);
        let Some(image) = denoise::export_image(
            &film,
            &scene,
            &request.camera,
            &request.options,
            request.denoise,
            region,
            linear
                .as_mut()
                .filter(|_| denoise_linear)
                .map(|image| image.pixels.as_mut_slice()),
            &state.cancel,
        ) else {
            return Outcome::Cancelled;
        };
        for row in region.rows(request.size[0]) {
            if cancelled() {
                return Outcome::Cancelled;
            }
            if let Some(alpha) = &mut alpha {
                for index in row.clone() {
                    alpha[index] = film.alpha(index);
                }
            }
            if let Some(linear) = &mut linear
                && !denoise_linear
            {
                for index in row {
                    linear.pixels[index] = film.linear_pixel(index, &request.options);
                }
            }
        }
        *state.final_linear.lock().unwrap() = linear.map(|image| image.crop(region));
        *state.final_alpha.lock().unwrap() = alpha.map(|pixels| region.crop(request.size, pixels));
        *state.final_image.lock().unwrap() = Some(region.crop_image(image));
    }
    Outcome::Complete
}
static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

pub(crate) struct LinearImage {
    size: [usize; 2],
    pixels: Vec<[f32; 4]>,
}

impl LinearImage {
    fn crop(self, rect: denoise::Rect) -> Self {
        Self {
            size: rect.size(),
            pixels: rect.crop(self.size, self.pixels),
        }
    }

    fn new(size: [usize; 2]) -> Result<Self, String> {
        let count = size[0]
            .checked_mul(size[1])
            .ok_or("OpenEXR image is too large")?;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(count)
            .map_err(|e| format!("Could not allocate OpenEXR image: {e}"))?;
        pixels.resize(count, [0.; 4]);
        Ok(Self { size, pixels })
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        use image::ImageEncoder;
        let temporary = open_exr_temp(path)?;
        use std::io::Write;
        let mut writer = std::io::BufWriter::new(temporary.as_file());
        image::codecs::openexr::OpenExrEncoder::new(&mut writer)
            .write_image(
                bytemuck::cast_slice(&self.pixels),
                self.size[0] as u32,
                self.size[1] as u32,
                image::ExtendedColorType::Rgba32F,
            )
            .map_err(|error| error.to_string())?;
        writer.flush().map_err(|error| error.to_string())?;
        drop(writer);
        commit_exr(temporary, path)
    }

    fn save_layers(
        path: &Path,
        layers: &[(&str, Self)],
        mattes: &[crate::pathtrace::cryptomatte::Matte],
        cancel: &AtomicBool,
    ) -> Result<bool, String> {
        use exr::prelude::*;
        let temporary = open_exr_temp(path)?;
        let size = layers[0].1.size;
        let mut attributes =
            ImageAttributes::new(IntegerBounds::from_dimensions(Vec2(size[0], size[1])));
        let regular_parts = layers.iter().map(|(name, image)| {
            (
                LayerAttributes::named(*name),
                ["R", "G", "B", "A"].map(str::to_owned),
                image.pixels.as_slice(),
            )
        });
        let matte_parts = mattes.iter().map(|matte| {
            let name = matte.name;
            let hex = format!("{:08x}", crate::pathtrace::cryptomatte::hash(name));
            let key = &hex[..7];
            let manifest = serde_json::to_string(&matte.manifest).unwrap();
            for (field, value) in [
                ("name", name),
                ("hash", "MurmurHash3_32"),
                ("conversion", "uint32_to_float32"),
                ("manifest", manifest.as_str()),
            ] {
                let attribute = Text::new_or_panic(format!("cryptomatte/{key}/{field}"));
                attributes.other.insert(
                    attribute,
                    AttributeValue::Text(Text::from_slice_unchecked(value.as_bytes())),
                );
            }
            (
                LayerAttributes::named(name),
                ["R", "G", "B", "A"].map(|channel| format!("{name}00.{channel}")),
                matte.pixels.as_slice(),
            )
        });
        let layers: Layers<_> = regular_parts
            .chain(matte_parts)
            .map(|(attributes, [r, g, b, a], pixels)| {
                Layer::new(
                    Vec2(size[0], size[1]),
                    attributes,
                    Encoding::FAST_LOSSLESS,
                    SpecificChannels::build()
                        .with_channel::<f32>(r.as_str())
                        .with_channel::<f32>(g.as_str())
                        .with_channel::<f32>(b.as_str())
                        .with_channel::<f32>(a.as_str())
                        .with_pixel_fn(move |Vec2(x, y)| {
                            let [r, g, b, a] = pixels[y * size[0] + x];
                            (r, g, b, a)
                        }),
                )
            })
            .collect();
        use std::io::Write;
        let mut writer = std::io::BufWriter::new(temporary.as_file());
        Image::from_layers(attributes, layers)
            .write()
            .non_parallel()
            .to_buffered(&mut writer)
            .map_err(|error| error.to_string())?;
        writer.flush().map_err(|error| error.to_string())?;
        drop(writer);
        if cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        commit_exr(temporary, path)?;
        Ok(true)
    }
}
fn open_exr_temp(path: &Path) -> Result<tempfile::NamedTempFile, String> {
    let parent = path.parent().ok_or("Invalid OpenEXR destination")?;
    tempfile::Builder::new()
        .prefix(".beaver-render-")
        .suffix(".exr")
        .tempfile_in(parent)
        .map_err(|error| error.to_string())
}

fn commit_exr(temporary: tempfile::NamedTempFile, path: &Path) -> Result<(), String> {
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    temporary
        .persist(path)
        .map_err(|error| format!("Could not commit OpenEXR: {error}"))?;
    Ok(())
}

/// Encode beside the destination, then commit a complete PNG with a rename.
#[cfg(test)]
pub(crate) fn write_png(path: &Path, image: &ColorImage) -> Result<(), String> {
    write_png_with_alpha(path, image, None)
}

pub(crate) fn write_png_with_alpha(
    path: &Path,
    image: &ColorImage,
    alpha: Option<&[u8]>,
) -> Result<(), String> {
    if alpha.is_some_and(|coverage| coverage.len() != image.pixels.len()) {
        return Err("PNG coverage dimensions do not match the image".into());
    }
    use image::ImageEncoder;
    let parent = path.parent().ok_or("Invalid PNG destination")?;
    let temporary = parent.join(format!(
        ".beaver-render-{}-{}.png",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    ));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|e| e.to_string())?;
    let result = (|| {
        let bytes: Vec<u8> = image
            .pixels
            .iter()
            .enumerate()
            .flat_map(|(index, p)| {
                let mut rgba = p.to_srgba_unmultiplied();
                if let Some(alpha) = alpha {
                    rgba[3] = alpha[index];
                }
                rgba
            })
            .collect();
        image::codecs::png::PngEncoder::new(&file)
            .write_image(
                &bytes,
                image.size[0] as u32,
                image.size[1] as u32,
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        std::fs::rename(&temporary, path).map_err(|e| format!("Could not commit PNG: {e}"))?;
        Ok(())
    })();
    let _ = std::fs::remove_file(&temporary);
    result
}
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::document::Document;
    fn wait_paused(job: &RenderJob) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while job.state.pause.waiting.load(Ordering::Relaxed) == 0 {
            assert!(
                !job.finished(),
                "job completed before reaching its pause checkpoint"
            );
            assert!(Instant::now() < deadline, "worker did not pause");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn pause_resume_preserves_cpu_accumulation_and_cancel_wakes_workers() {
        let mut req = request();
        req.samples = 32;
        req.size = [48, 48];
        req.full_render = true;
        let baseline = RenderJob::start(req.clone(), None);
        wait(&baseline);
        let expected = baseline.take_final_image().unwrap();

        // Start behind a closed gate to exercise a pause during preparation too.
        let pause = Arc::new(RenderPause::default());
        *pause.paused.lock().unwrap() = true;
        req.pause = Some(pause);
        let job = RenderJob::start(req, None);
        wait_paused(&job);
        assert_eq!(job.samples(), 0);
        job.set_paused(true); // idempotent
        assert!(!job.finished());
        job.set_paused(false);
        let deadline = Instant::now() + Duration::from_secs(10);
        while job.samples() == 0 {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        job.set_paused(true);
        wait_paused(&job);
        let samples = job.samples();
        assert!(samples > 0 && samples < job.target);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(job.samples(), samples);
        job.set_paused(false);
        wait(&job);
        assert_eq!(job.outcome(), Some(Outcome::Complete));
        assert_eq!(job.take_final_image().unwrap().pixels, expected.pixels);
        job.set_paused(true); // completed jobs cannot become paused
        assert!(!job.is_paused());

        let mut req = request();
        req.samples = MAX_SAMPLES;
        req.size = [24, 24];
        let job = RenderJob::start(req, None);
        let deadline = Instant::now() + Duration::from_secs(10);
        while job.samples() == 0 {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        job.set_paused(true);
        wait_paused(&job);
        let samples = job.samples();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(
            job.samples(),
            samples,
            "paused accumulation must stay unchanged"
        );
        assert!(!job.finished());
        job.set_paused(false);
        while job.samples() == samples {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        job.set_paused(true);
        wait_paused(&job);
        job.cancel();
        job.set_paused(true); // cancellation cannot be undone by a late pause
        wait(&job);
        assert_eq!(job.outcome(), Some(Outcome::Cancelled));
        assert!(!job.is_paused());
    }

    #[test]
    fn dropping_a_paused_job_wakes_its_worker() {
        let mut req = request();
        let pause = Arc::new(RenderPause::default());
        *pause.paused.lock().unwrap() = true;
        req.pause = Some(pause);
        let job = RenderJob::start(req, None);
        wait_paused(&job);
        let state = job.state.clone();
        drop(job);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !state.finished.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(*state.outcome.lock().unwrap(), Some(Outcome::Cancelled));
    }

    #[test]
    fn render_progress_estimates_total_and_remaining_wall_time() {
        let progress = RenderProgress::new(25, 100, Duration::from_secs(30));
        assert_eq!(progress.fraction(), 0.25);
        assert_eq!(progress.estimated_total, Some(Duration::from_secs(120)));
        assert_eq!(progress.remaining, Some(Duration::from_secs(90)));
        // Aggregated sequence/layer samples estimate the whole job.
        let progress = RenderProgress::new(300, 400, Duration::from_secs(90));
        assert_eq!(progress.fraction(), 0.75);
        assert_eq!(progress.remaining, Some(Duration::from_secs(30)));
    }

    #[test]
    fn render_progress_does_not_guess_preparation_or_finishing_time() {
        for (samples, target, fraction) in
            [(0, 100, 0.), (100, 100, 1.), (120, 100, 1.), (0, 0, 0.)]
        {
            let progress = RenderProgress::new(samples, target, Duration::from_secs(10));
            assert_eq!(progress.fraction(), fraction);
            assert_eq!(progress.estimated_total, None);
            assert_eq!(progress.remaining, None);
        }
    }

    #[test]
    fn render_progress_freezes_elapsed_time_when_the_worker_finishes() {
        let job = RenderJob::start(request(), None);
        wait(&job);
        let progress = job.progress();
        assert_eq!(progress.fraction(), 1.);
        assert!(progress.elapsed > Duration::ZERO);
        assert_eq!(job.progress().elapsed, progress.elapsed);
    }

    #[test]
    fn fbx_sequences_save_distinct_frames_in_png_and_linear_exr() {
        for exr in [false, true] {
            let mut request = request();
            request.document = crate::fbx::tests::animated_document();
            request.assets = SceneAssets::new(&request.document);
            request.size = [12, 12];
            request.samples = 1;
            request.document.framing_bounds = Some(([1., 0.5, 0.], 5.));
            let temp = tempfile::tempdir().unwrap();
            let sequence = Sequence {
                animation: Some(0),
                take: 0,
                others: Vec::new(),
                start: 0,
                end: 24,
                step: 24,
                exr,
                directory: temp.path().into(),
            };
            let paths = [sequence.path(0), sequence.path(24)];
            let job = RenderJob::start_sequence(request, Context::default(), sequence).unwrap();
            wait(&job);
            assert_eq!(job.outcome(), Some(Outcome::Complete));
            assert_eq!(job.samples(), job.target);
            let a = crate::assets::decode_image(&std::fs::read(&paths[0]).unwrap()).unwrap();
            let b = crate::assets::decode_image(&std::fs::read(&paths[1]).unwrap()).unwrap();
            assert_eq!((a.width(), a.height()), (12, 12));
            assert_ne!(
                a.to_rgba32f(),
                b.to_rgba32f(),
                "each frame must evaluate its own geometry"
            );
            if exr {
                assert!(matches!(a, image::DynamicImage::ImageRgba32F(_)));
            }
            let manifest: serde_json::Value =
                serde_json::from_slice(&std::fs::read(temp.path().join("sequence.json")).unwrap())
                    .unwrap();
            assert_eq!(manifest["sourceFramesPerSecond"], 24.);
            assert_eq!(manifest["outputFramesPerSecond"], 1.);
            assert_eq!(manifest["plannedFrames"], 2);
        }
    }

    #[test]
    fn fbx_sequences_validate_ranges_protect_outputs_and_cancel() {
        let mut request = request();
        request.document = crate::fbx::tests::animated_document();
        request.assets = SceneAssets::new(&request.document);
        let temp = tempfile::tempdir().unwrap();
        let sequence = |start, end, step| Sequence {
            animation: Some(0),
            take: 0,
            others: Vec::new(),
            start,
            end,
            step,
            exr: false,
            directory: temp.path().into(),
        };
        for bad in [
            sequence(0, 24, 0),
            sequence(24, 0, 1),
            sequence(0, 25, 1),
            sequence(-1, 24, 1),
        ] {
            assert!(RenderJob::start_sequence(request.clone(), Context::default(), bad).is_err());
        }
        let path = sequence(0, 24, 1).path(12);
        std::fs::write(&path, b"previous frame").unwrap();
        assert!(
            RenderJob::start_sequence(request.clone(), Context::default(), sequence(0, 24, 1))
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"previous frame");
        // Remove only this test's known file; all output lives in the tempdir.
        std::fs::remove_file(path).unwrap();
        request.samples = 65_536;
        let job =
            RenderJob::start_sequence(request, Context::default(), sequence(0, 24, 1)).unwrap();
        job.cancel();
        wait(&job);
        assert_eq!(job.outcome(), Some(Outcome::Cancelled));
        assert!(
            std::fs::read_dir(temp.path()).unwrap().all(|p| p
                .unwrap()
                .path()
                .extension()
                .is_none_or(|e| e == "json"))
        );
    }
    #[test]
    fn sampling_keeps_static_usd_frames_and_cpu_chunks_reproducible() {
        let render = |time, static_noise, chunk_edge| {
            let mut req = request();
            req.document.usd = Some(serde_json::json!({"time": time}));
            req.samples = 3;
            req.full_render = true;
            req.sampling = Sampling {
                static_noise,
                chunk_edge,
                coherent_ratio: 0.5,
                flush_samples: 2,
                ..Sampling::default()
            };
            let job = RenderJob::start(req, None);
            let deadline = Instant::now() + Duration::from_secs(15);
            while !job.finished() {
                assert!(Instant::now() < deadline, "Render timed out");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(job.outcome(), Some(Outcome::Complete));
            assert_eq!(job.samples(), 3);
            job.take_final_image().unwrap().pixels
        };
        let reference = render(1.0, true, 0);
        assert_eq!(reference, render(2.0, true, 16));
        assert_ne!(render(1.0, false, 16), render(2.0, false, 16));
    }

    pub(crate) fn request() -> Request {
        let document = Document::sphere();
        let assets = SceneAssets::new(&document);
        Request {
            pause: None,
            sampling: Sampling::default(),
            adaptive: None,
            gpu: None,
            denoise: denoise::Settings::off(),
            document,
            assets,
            camera: Camera::default(),
            options: RenderOptions {
                shader: Default::default(),
                style_strength: 1.,
                painted_cinema: Default::default(),
                ortho: false,
                wire: false,
                exposure: 0.,
                gamma: 1.,
                saturation: 1.,
                white_balance: [1.; 3],
                highlight_compression: 0.,
                post_process: Default::default(),
                camera_optics: Default::default(),
                render_layer: None,
                camera_response: Default::default(),
                vignette: 0.,
                dither: false,
                key: 1.,
                fill: 0.3,
                ambient: 1.,
                light_angle: 0.8,
                background: [0.; 3],
                transparent: true,
                focal: 50.,
                environment_rotation: 0.,
                environment_axes: crate::viewport::IDENTITY_AXES,
                environment_background: false,
                environment_reflections: true,
                environment_tint: [1.; 3],
                atmosphere: 0.,
                glass_softness: 0.,
                transport: Default::default(),
                studio_directions: None,
                studio_colors: [[1.; 3]; 3],
                rim: 0.,
                lens: None,
                ground: None,
                shadow_softness: 0.,
                reinhard: false,
                display_transform: None,
                display_lut: None,
                lut_strength: 1.,
            },
            size: [24, 24],
            region: None,
            samples: 2,
            bounces: 2,
            full_render: false,
            caustics: None,
            direct_lighting: None,
            pmc: None,
            info: None,
        }
    }
    #[test]
    fn final_region_matches_full_frame_image_alpha_and_linear_crop() {
        let region = denoise::Rect {
            x: 17,
            y: 13,
            width: 9,
            height: 11,
        };
        let render = |crop| {
            let mut request = request();
            request.size = [63, 52];
            request.region = crop;
            request.full_render = true;
            request.samples = 8;
            request.denoise = denoise::Settings::default();
            request.adaptive = Some(adaptive::Settings {
                minimum: 4,
                group: 4,
                ..Default::default()
            });
            request.options.environment_background = true;
            request.options.post_process = crate::post_process::Settings {
                bloom: 0.5,
                glare: 0.5,
                chromatic_aberration: 0.5,
            };
            request.options.vignette = 0.5;
            request.options.dither = true;
            request.options.shader = crate::shader_presets::ShaderPreset::PaintedCinema;
            request.options.painted_cinema.retain_linear = true;
            let job = RenderJob::start(request, None);
            wait(&job);
            assert_eq!(job.outcome(), Some(Outcome::Complete));
            (
                job.take_final_image().unwrap(),
                job.take_final_alpha().unwrap(),
                job.take_final_linear().unwrap(),
            )
        };
        let (whole, full_alpha, full_linear) = render(None);
        let (cropped, alpha, linear) = render(Some(region));
        assert_eq!(cropped, region.crop_image(whole));
        assert_eq!(alpha, region.crop([63, 52], full_alpha));
        assert_eq!(linear.size, region.size());
        assert_eq!(linear.pixels, full_linear.crop(region).pixels);
    }

    fn wait(job: &RenderJob) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !job.finished() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    #[test]
    fn spectral_transport_renders_viewport_and_final_images() {
        for (spectrum, full_render) in [(Spectrum::D65, false), (Spectrum::Flat, true)] {
            let mut req = request();
            req.options.transport.spectrum = spectrum;
            req.options.environment_background = true;
            req.full_render = full_render;
            let job = RenderJob::start(req, None);
            wait(&job);
            assert_eq!(job.backend(), "Spectral (CPU)");
            assert_eq!(job.outcome(), Some(Outcome::Complete));
            let image = if full_render {
                let alpha = job.take_final_alpha().unwrap();
                assert!(alpha.contains(&0));
                assert!(alpha.contains(&255));
                job.take_final_image().unwrap()
            } else {
                job.take_image().unwrap().raw
            };
            assert_eq!(image.size, [24, 24]);
            assert!(image.pixels.iter().any(|pixel| pixel.r() > 0));
        }
    }

    #[test]
    fn neural_kernel_renders_viewport_and_final_images() {
        for full_render in [false, true] {
            let mut req = request();
            req.options.transport.neural_cache = true;
            req.bounces = 4;
            req.full_render = full_render;
            let job = RenderJob::start(req, None);
            wait(&job);
            assert_eq!(job.backend(), "Neural Radiance Cache (CPU)");
            assert_eq!(job.outcome(), Some(Outcome::Complete));
            let image = if full_render {
                job.take_final_image().unwrap()
            } else {
                job.take_image().unwrap().raw
            };
            assert_eq!(image.size, [24, 24]);
            assert!(image.pixels.iter().any(|pixel| pixel.a() > 0));
        }
    }

    #[test]
    fn surface_overrides_render_neutral_diffuse_under_white_light() {
        let render = |mode, full_render| {
            let mut req = request();
            req.document.materials[0] =
                crate::document::material("Red metal", [0.8, 0.05, 0.02], 1., 0.3);
            req.options.transport.surface_override = mode;
            req.options.studio_directions = Some([[0., 0., 1.]; 3]);
            req.options.ambient = 0.;
            req.options.fill = 0.;
            req.camera.yaw = 0.;
            req.camera.pitch = 0.;
            req.full_render = full_render;
            let job = RenderJob::start(req, None);
            wait(&job);
            let image = if full_render {
                job.take_final_image().unwrap()
            } else {
                job.take_image().unwrap().raw
            };
            image.pixels[12 * 24 + 12]
        };
        for full_render in [false, true] {
            let clay = render(SurfaceOverride::Clay, full_render);
            let irradiance = render(SurfaceOverride::Irradiance, full_render);
            assert_eq!([clay.g(), clay.b()], [clay.r(); 2]);
            assert_eq!([irradiance.g(), irradiance.b()], [irradiance.r(); 2]);
            assert!(clay.r() > 0 && irradiance.r() > clay.r());
        }
    }
    #[test]
    fn worker_finishes_and_publishes_progress() {
        let job = RenderJob::start(request(), None);
        wait(&job);
        assert_eq!(job.samples(), 2);
        assert_eq!(job.outcome(), Some(Outcome::Complete));
        assert_eq!(job.take_image().unwrap().raw.size, [24, 24]);
    }
    #[test]
    fn adaptive_preview_and_export_finish_below_the_sample_ceiling() {
        for full_render in [false, true] {
            let mut req = request();
            req.document.triangles.clear();
            req.assets = SceneAssets::new(&req.document);
            req.adaptive = Some(adaptive::Settings {
                minimum: 6,
                ..adaptive::Settings::default()
            });
            req.samples = MAX_SAMPLES;
            req.full_render = full_render;
            req.denoise = denoise::Settings::default();
            let job = RenderJob::start(req, None);
            wait(&job);
            assert_eq!(job.outcome(), Some(Outcome::Complete));
            assert_eq!(job.samples(), 6);
            let image = if full_render {
                job.take_final_image().unwrap()
            } else {
                job.take_image().unwrap().filtered.unwrap()
            };
            assert!(image.pixels.iter().all(|pixel| pixel.a() == 0));
        }
    }

    #[test]
    fn diagnostics_match_between_viewport_and_export_without_beauty_processing() {
        for (channel, _, _) in info::Channel::CHOICES {
            let diagnostic_request = |full_render| {
                let mut req = request();
                req.full_render = full_render;
                req.options.shader = crate::shader_presets::ShaderPreset::Watercolor;
                req.options.exposure = 12.;
                req.denoise = denoise::Settings::default();
                req.info = Some(info::Settings::new(channel, 8., None, &req.document));
                req
            };
            let viewport = RenderJob::start(diagnostic_request(false), None);
            let export = RenderJob::start(diagnostic_request(true), None);
            wait(&viewport);
            wait(&export);
            assert_eq!(viewport.backend(), "Info Channel (CPU)");
            assert_eq!(viewport.samples(), 2);
            assert_eq!(export.outcome(), Some(Outcome::Complete));
            let viewport = viewport.take_image().unwrap();
            assert!(viewport.filtered.is_none());
            let export = export.take_final_image().unwrap();
            assert_eq!(viewport.raw.pixels, export.pixels, "{channel:?}");
            assert_eq!(export.pixels[0].a(), 0);
            let center = export.pixels[12 * 24 + 12];
            assert_eq!(center.a(), 255);
            match channel {
                info::Channel::Motion => assert_eq!(center.to_array(), [128, 128, 0, 255]),
                info::Channel::Uv => assert_eq!(center.b(), 0),
                info::Channel::Depth | info::Channel::Noise => {
                    assert_eq!(center.r(), center.g());
                    assert_eq!(center.g(), center.b());
                }
                _ => assert_ne!(center.to_array(), [0, 0, 0, 255]),
            }
        }
    }

    #[test]
    fn motion_reprojects_a_model_relative_to_the_captured_state() {
        let mut req = request();
        crate::models::assign(&mut req.document, 0, "Sphere".into());
        let reference =
            info::MotionReference::capture(&req.document, &req.camera, req.options.clone());
        let right = crate::viewport::CameraBasis::new(&req.camera).unrotate([0.5, 0., 0.]);
        crate::models::set_transform(&mut req.document, 0, right, [0.; 3], [1.; 3]).unwrap();
        req.info = Some(info::Settings::new(
            info::Channel::Motion,
            8.,
            Some(Arc::new(reference)),
            &req.document,
        ));
        req.full_render = true;
        let job = RenderJob::start(req, None);
        wait(&job);
        let image = job.take_final_image().unwrap();
        let center = image.pixels[12 * 24 + 12];
        assert!(center.r() > 140);
        assert!(
            center.g().abs_diff(128) <= 1,
            "zero vertical motion can round to either adjacent 8-bit code"
        );
        assert_eq!(center.a(), 255);
    }

    #[test]
    fn usd_motion_matches_mesh_paths_across_frame_evaluations() {
        let mut req = request();
        let count = req.document.triangles.len();
        req.document.usd = Some(serde_json::json!({"prims": [{
            "path": "/Sphere", "triangleStart": 0, "triangleCount": count,
        }]}));
        let reference =
            info::MotionReference::capture(&req.document, &req.camera, req.options.clone());
        req.document.framing_bounds = Some(req.document.bounds());
        let right = crate::viewport::CameraBasis::new(&req.camera).unrotate([0.5, 0., 0.]);
        for triangle in &mut req.document.triangles {
            triangle.positions = triangle.positions.map(|p| crate::document::add(p, right));
        }
        req.info = Some(info::Settings::new(
            info::Channel::Motion,
            8.,
            Some(Arc::new(reference)),
            &req.document,
        ));
        req.full_render = true;
        let job = RenderJob::start(req, None);
        wait(&job);
        let image = job.take_final_image().unwrap();
        let center = image.pixels[12 * 24 + 12];
        assert!(center.r() > 140);
        assert!(
            center.g().abs_diff(128) <= 1,
            "zero vertical motion can round to either adjacent 8-bit code"
        );
        assert_eq!(center.a(), 255);
    }

    #[test]
    fn pmc_publishes_preview_and_final_images() {
        for full_render in [false, true] {
            let mut req = request();
            req.pmc = Some(crate::pathtrace::pmc::Settings::default());
            req.full_render = full_render;
            let job = RenderJob::start(req, None);
            wait(&job);
            assert_eq!(job.backend(), "PMC (CPU)");
            assert_eq!(job.samples(), 2);
            assert_eq!(job.outcome(), Some(Outcome::Complete));
            let image = if full_render {
                job.take_final_image().unwrap()
            } else {
                job.take_image().unwrap().raw
            };
            assert_eq!(image.size, [24, 24]);
            assert_eq!(image.pixels[0].a(), 0);
            assert_eq!(image.pixels[12 * 24 + 12].a(), 255);
        }
    }
    #[test]
    fn cancelled_full_render_has_no_final_image() {
        let mut req = request();
        req.size = [48, 48];
        req.samples = 2048;
        req.full_render = true;
        let job = RenderJob::start(req, None);
        let deadline = Instant::now() + Duration::from_secs(10);
        while job.samples() == 0 && !job.finished() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        job.cancel();
        wait(&job);
        assert_eq!(job.outcome(), Some(Outcome::Cancelled));
        assert!(job.take_final_image().is_none());
    }

    #[test]
    fn completed_render_keeps_full_resolution_for_saving() {
        let mut req = request();
        req.size = [768, 16];
        req.full_render = true;
        let job = RenderJob::start(req, Some(Context::default()));
        wait(&job);
        assert_eq!(job.outcome(), Some(Outcome::Complete));
        let render = job.take_final_image().unwrap();
        assert_eq!(render.size, [768, 16]);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("render.png");
        write_png(&path, &render).unwrap();
        let image = image::open(path).unwrap().to_rgba8();
        assert_eq!(image.dimensions(), (768, 16));
        assert_eq!(image.get_pixel(0, 0)[3], 0);
        assert!(image.get_pixel(384, 8)[3] > 0);
    }
    #[test]
    fn environment_visibility_keeps_camera_color_and_independent_png_alpha() {
        let mut req = request();
        req.assets.environment = Some(std::sync::Arc::new(crate::assets::Environment::uniform(
            [0.22; 3],
        )));
        req.full_render = true;
        req.options.environment_background = true;
        req.options.environment_reflections = false;
        let job = RenderJob::start(req, None);
        wait(&job);
        assert_eq!(job.outcome(), Some(Outcome::Complete));
        let image = job.take_final_image().unwrap();
        let alpha = job.take_final_alpha().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("environment.png");
        write_png_with_alpha(&path, &image, Some(&alpha)).unwrap();
        let png = image::open(path).unwrap().to_rgba8();
        assert!(png.get_pixel(0, 0)[0] > 10);
        assert_eq!(png.get_pixel(0, 0)[3], 0);
        assert_eq!(png.get_pixel(12, 12)[3], 255);
        assert_eq!(image.pixels[0].a(), 255);
    }

    #[test]
    fn png_encoding_preserves_straight_alpha() {
        let path = std::env::temp_dir().join(format!("beaver-alpha-{}.png", std::process::id()));
        let image = ColorImage::filled(
            [1, 1],
            eframe::egui::Color32::from_rgba_unmultiplied(200, 100, 50, 128),
        );
        write_png(&path, &image).unwrap();
        let decoded = image::open(&path).unwrap().to_rgba8();
        let pixel = decoded.get_pixel(0, 0);
        assert_eq!(pixel[3], 128);
        assert!(pixel[0] > 195 && pixel[1] > 95 && pixel[2] > 45);
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn denoised_preview_retains_the_exact_raw_render() {
        let mut raw_request = request();
        raw_request.size = [32, 32];
        raw_request.samples = 8;
        let raw_job = RenderJob::start(raw_request, None);
        wait(&raw_job);
        let raw = raw_job.take_image().unwrap();
        assert!(raw.filtered.is_none());
        let mut filtered_request = request();
        filtered_request.size = [32, 32];
        filtered_request.samples = 8;
        filtered_request.denoise = denoise::Settings {
            enabled: true,
            strength: 1.,
            ..denoise::Settings::default()
        };
        let filtered_job = RenderJob::start(filtered_request, None);
        wait(&filtered_job);
        let images = filtered_job.take_image().unwrap();
        assert_eq!(images.raw.pixels, raw.raw.pixels);
        let filtered = images.filtered.unwrap();
        assert!(
            filtered
                .pixels
                .iter()
                .zip(&images.raw.pixels)
                .filter(|(a, b)| a != b)
                .count()
                > 10
        );
        for (a, b) in filtered.pixels.iter().zip(&images.raw.pixels) {
            assert_eq!(a.a(), b.a());
        }
    }
    #[test]
    fn upscaled_render_keeps_odd_crop_and_independent_environment_alpha() {
        let mut request = request();
        request.full_render = true;
        request.size = [35, 31];
        request.region = Some(denoise::Rect {
            x: 3,
            y: 7,
            width: 29,
            height: 23,
        });
        request.options.environment_background = true;
        request.options.shader = crate::shader_presets::ShaderPreset::PaintedCinema;
        request.options.painted_cinema.retain_linear = true;
        let job = RenderJob::start_upscaled(request, Context::default());
        wait(&job);
        assert_eq!(job.outcome(), Some(Outcome::Complete));
        assert_eq!(job.take_final_image().unwrap().size, [29, 23]);
        let alpha = job.take_final_alpha().unwrap();
        assert!(alpha.contains(&0) && alpha.contains(&255));
        assert_eq!(alpha.len(), 29 * 23);
        assert_eq!(job.take_final_linear().unwrap().size, [29, 23]);
    }

    #[test]
    fn motion_shutter_changes_model_coverage_and_preserves_fixed_end_sample() {
        let mut req = request();
        req.full_render = true;
        req.size = [36, 36];
        req.samples = 8;
        crate::models::ensure(&mut req.document);
        let model = crate::models::all(&req.document)[0].clone();
        let start = Arc::new(crate::pathtrace::motion::Geometry::capture(&req.document));
        let mut moved = model.position();
        moved[0] += 0.6;
        crate::models::set_position(&mut req.document, model.id, moved).unwrap();
        let render = |request| {
            let job = RenderJob::start(request, None);
            wait(&job);
            assert_eq!(job.outcome(), Some(Outcome::Complete));
            job.take_final_image().unwrap()
        };
        let still = render(req.clone());
        req.options.camera_optics.geometry = Some(start);
        req.options.camera_optics.shutter = Some((req.camera.clone(), [0., 1.]));
        let moving = render(req.clone());
        let partial = |image: &ColorImage| {
            image
                .pixels
                .iter()
                .filter(|p| p.a() > 0 && p.a() < 255)
                .count()
        };
        assert_ne!(moving, still);
        assert!(partial(&moving) > partial(&still));
        req.options.camera_optics.shutter = Some((req.camera.clone(), [1., 1.]));
        let endpoint = render(req);
        assert!(
            endpoint
                .pixels
                .iter()
                .zip(still.pixels)
                .filter(|(a, b)| a.a() != b.a())
                .count()
                < 20
        );
    }

    #[test]
    fn deep_scanline_export_records_cropped_depth_samples() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("deep.exr");
        let mut request = request();
        request.full_render = true;
        request.samples = 4;
        request.size = [20, 20];
        request.region = Some(denoise::Rect {
            x: 7,
            y: 7,
            width: 6,
            height: 6,
        });
        let pause = Arc::new(RenderPause::default());
        *pause.paused.lock().unwrap() = true;
        request.pause = Some(pause);
        let job = RenderJob::start_deep(
            request,
            Context::default(),
            path.clone(),
            crate::pathtrace::deep::Settings {
                samples_per_pixel: 2,
                merge_tolerance: 0.01,
            },
        );
        wait_paused(&job);
        assert!(!path.exists(), "paused export must not commit its output");
        job.set_paused(false);
        wait(&job);
        assert_eq!(job.outcome(), Some(Outcome::Complete));
        assert_eq!(job.take_final_image().unwrap().size, [6, 6]);
        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::io::BufReader::new(std::fs::File::open(path).unwrap());
        let meta = exr::meta::MetaData::read_from_buffered(&mut file, true).unwrap();
        let header = &meta.headers[0];
        assert!(header.deep);
        assert_eq!(header.max_samples_per_pixel, Some(2));
        assert_eq!(header.layer_size, exr::math::Vec2(6, 6));
        assert_eq!(header.own_attributes.layer_position, exr::math::Vec2(7, 7));
        let mut offsets = [0; 8 * 6];
        file.read_exact(&mut offsets).unwrap();
        let mut found_depth = false;
        for (index, &offset) in offsets.as_chunks::<8>().0.iter().enumerate() {
            file.seek(SeekFrom::Start(u64::from_le_bytes(offset)))
                .unwrap();
            let row = exr::block::chunk::CompressedDeepScanLineBlock::read(&mut file, 6 * 2 * 20)
                .unwrap();
            assert_eq!(row.y_coordinate, 7 + index as i32);
            let counts = bytemuck::cast_slice::<i8, u8>(&row.compressed_pixel_offset_table);
            let mut previous = 0;
            for &sample in counts.as_chunks::<4>().0 {
                let count = u32::from_le_bytes(sample);
                assert!(count >= previous && count - previous <= 2);
                previous = count;
            }
            assert_eq!(row.compressed_sample_data_le.len(), previous as usize * 20);
            for &sample in row.compressed_sample_data_le[previous as usize * 16..]
                .as_chunks::<4>()
                .0
            {
                assert!(f32::from_le_bytes(sample) > 0.);
                found_depth = true;
            }
        }
        assert!(found_depth);
    }

    #[test]
    fn painted_cinema_multipart_export_contains_named_linear_layers() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("layers.exr");
        let mut request = request();
        request.options.shader = crate::shader_presets::ShaderPreset::PaintedCinema;
        request.full_render = true;
        request.samples = 2;
        request.size = [12, 12];
        request.denoise.passes = true;
        let pause = Arc::new(RenderPause::default());
        *pause.paused.lock().unwrap() = true;
        request.pause = Some(pause);
        let job = RenderJob::start_layered(request, Context::default(), path.clone());
        wait_paused(&job);
        assert!(!path.exists(), "paused export must not commit its output");
        job.set_paused(false);
        wait(&job);
        assert_eq!(job.outcome(), Some(Outcome::Complete));
        assert_eq!(job.samples(), job.target);
        let meta = exr::meta::MetaData::read_from_file(&path, true).unwrap();
        let names: Vec<_> = meta
            .headers
            .iter()
            .map(|header| {
                header
                    .own_attributes
                    .layer_name
                    .as_ref()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(names.len(), 14);
        assert_eq!(names[0], "Composite");
        assert_eq!(names[1], "Key diffuse");
        assert_eq!(names[9], "Material base color");
        assert_eq!(names[10], "Shadow loss");
        assert_eq!(names[11], "Glossy reflection");
        assert_eq!(names[12], "CryptoObject");
        assert_eq!(names[13], "CryptoMaterial");
        let hash = format!(
            "{:08x}",
            crate::pathtrace::cryptomatte::hash("CryptoObject")
        );
        let name = format!("cryptomatte/{}/manifest", &hash[..7]);
        let manifest = meta.headers[0]
            .own_attributes
            .other
            .iter()
            .find_map(|(key, value)| (key.to_string() == name).then_some(value));
        assert!(
            matches!(manifest, Some(exr::meta::attribute::AttributeValue::Text(data)) if !data.as_slice().is_empty())
        );
        assert!(
            meta.headers[12]
                .channels
                .list
                .iter()
                .any(|channel| channel.name.to_string() == "CryptoObject00.R")
        );
        assert!(job.take_final_linear().is_some());
    }

    #[test]
    fn painted_cinema_linear_passes_reconstruct_beauty_and_round_trip_exr() {
        use crate::shader_presets::{PaintedCinema, ShaderPreset};
        let render = |pass, layers| {
            let mut req = request();
            // The ambient layer is lit by the environment image.
            req.assets.environment = Some(std::sync::Arc::new(
                crate::assets::Environment::uniform([0.22; 3]),
            ));
            req.size = [16, 16];
            req.samples = 4;
            req.full_render = true;
            req.options.shader = ShaderPreset::PaintedCinema;
            req.options.painted_cinema.pass = pass;
            req.options.painted_cinema.layers = layers;
            req.options.painted_cinema.retain_linear = true;
            req.options.studio_directions = Some([[0.4, 0., 0.8], [-0.4, 0., 0.8], [0.8, 0., 0.7]]);
            req.options.rim = 0.4;
            req.options.transport.firefly_clamp = 0.25;
            let job = RenderJob::start(req, None);
            wait(&job);
            assert_eq!(job.outcome(), Some(Outcome::Complete));
            job.take_final_linear().unwrap()
        };
        let beauty = render(0, [1.; 8]);
        let gains = [0.5, 0.2, 1.5, 0.75, 0., 1.8, 0.3, 1.2];
        let mixed = render(0, gains);
        let passes: Vec<_> = (1..=8).map(|pass| render(pass, [4.; 8])).collect();
        for (i, (beauty, mixed)) in beauty.pixels.iter().zip(&mixed.pixels).enumerate() {
            for c in 0..3 {
                let sum: f32 = passes.iter().map(|pass| pass.pixels[i][c]).sum();
                let weighted: f32 = passes
                    .iter()
                    .zip(gains)
                    .map(|(pass, gain)| pass.pixels[i][c] * gain)
                    .sum();
                assert!((sum - beauty[c]).abs() < 2e-6);
                assert!((weighted - mixed[c]).abs() < 2e-6);
            }
            assert!(passes.iter().all(|pass| pass.pixels[i][3] == beauty[3]));
        }
        assert!(passes[0].pixels.iter().any(|pixel| pixel[0] > 0.));
        assert!(passes[3].pixels.iter().any(|pixel| pixel[0] > 0.));
        let albedo = render(PaintedCinema::BASE_COLOR, [1.; 8]);
        assert_ne!(albedo.pixels, beauty.pixels);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("key.exr");
        passes[0].save(&path).unwrap();
        let decoded = image::open(path).unwrap().into_rgba32f();
        assert_eq!(decoded.dimensions(), (16, 16));
        assert_eq!(
            decoded.as_raw().as_slice(),
            bytemuck::cast_slice::<[f32; 4], f32>(&passes[0].pixels)
        );
    }

    #[test]
    fn cpu_png_matches_the_final_preview_with_or_without_the_style_finish() {
        use crate::shader_presets::ShaderPreset;
        for (shader, denoise) in [
            (ShaderPreset::OpenPbr, denoise::Settings::default()),
            (ShaderPreset::Watercolor, denoise::Settings::default()),
            (ShaderPreset::Watercolor, denoise::Settings::off()),
            (ShaderPreset::PaintedCinema, denoise::Settings::default()),
        ] {
            let preview_request = || {
                let mut req = request();
                req.size = [32, 32];
                req.samples = 8;
                req.denoise = denoise;
                req.options.shader = shader;
                req
            };
            let job = RenderJob::start(preview_request(), None);
            wait(&job);
            let preview = job.take_image().unwrap();
            let expected = preview.filtered.unwrap_or(preview.raw);
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("beaver-export.png");
            let mut export = preview_request();
            export.full_render = true;
            let job = RenderJob::start(export, None);
            wait(&job);
            assert_eq!(job.outcome(), Some(Outcome::Complete));
            write_png(&path, &job.take_final_image().unwrap()).unwrap();
            let actual = image::open(path).unwrap().to_rgba8();
            let expected: Vec<u8> = expected
                .pixels
                .iter()
                .flat_map(|p| p.to_srgba_unmultiplied())
                .collect();
            assert_eq!(actual.as_raw(), &expected, "{shader:?}, {denoise:?}");
        }
    }
}
