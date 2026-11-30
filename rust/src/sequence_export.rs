//! Image-sequence assembly. Frames are decoded one at a time and streamed to a
//! separate FFmpeg process; only a complete export is committed to its destination.
use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

#[derive(Clone)]
struct Source {
    directory: PathBuf,
    frames: Vec<PathBuf>,
    size: [u32; 2],
    fps: f64,
    exr: bool,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    version: u32,
    first_frame: i64,
    last_frame: i64,
    step: u32,
    planned_frames: u32,
    output_frames_per_second: f64,
    image_size: [u32; 2],
    format: String,
}

impl Source {
    fn load(directory: &Path) -> Result<Self, String> {
        let directory = directory.canonicalize().map_err(|e| e.to_string())?;
        let manifest: Manifest =
            serde_json::from_slice(&fs::read(directory.join("sequence.json")).map_err(|e| {
                format!("Choose a rendered sequence folder containing sequence.json: {e}")
            })?)
            .map_err(|e| format!("Invalid sequence metadata: {e}"))?;
        let count = manifest
            .last_frame
            .checked_sub(manifest.first_frame)
            .filter(|&n| n >= 0)
            .and_then(|span| span.checked_div(i64::from(manifest.step)))
            .and_then(|n| n.checked_add(1));
        let aligned = manifest
            .last_frame
            .checked_sub(manifest.first_frame)
            .and_then(|span| span.checked_rem(i64::from(manifest.step)))
            == Some(0);
        if manifest.version != 1
            || !aligned
            || count != Some(i64::from(manifest.planned_frames))
            || manifest.planned_frames == 0
            || manifest.planned_frames > 1_000_000
            || !manifest.output_frames_per_second.is_finite()
            || manifest.output_frames_per_second <= 0.
            || manifest.image_size.contains(&0)
            || manifest.image_size.iter().any(|&n| n > 16384)
        {
            return Err("Invalid or unsupported sequence metadata".into());
        }
        let exr = match manifest.format.as_str() {
            "display PNG" => false,
            "linear OpenEXR" => true,
            _ => return Err("This sequence format is not supported".into()),
        };
        let extension = if exr { "exr" } else { "png" };
        let frames: Vec<_> = (0..manifest.planned_frames)
            .map(|index| manifest.first_frame + i64::from(index) * i64::from(manifest.step))
            .map(|frame| directory.join(format!("frame_{frame:06}.{extension}")))
            .filter(|path| path.is_file())
            .collect();
        if frames.is_empty() {
            return Err("This sequence folder has no rendered frames yet.".into());
        }
        Ok(Self {
            directory,
            frames,
            exr,
            size: manifest.image_size,
            fps: manifest.output_frames_per_second,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Mp4,
    Gif,
}

impl Format {
    fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Gif => "gif",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4 (H.264)",
            Self::Gif => "Animated GIF",
        }
    }
}

#[derive(Clone, Copy)]
struct Settings {
    format: Format,
    fps: f64,
    width: u32,
    looping: bool,
}

impl Settings {
    fn size(self, source: &Source) -> Result<[u32; 2], String> {
        if !self.fps.is_finite()
            || !(0.1..=240.).contains(&self.fps)
            || !(1..=8192).contains(&self.width)
        {
            return Err(
                "Use a frame rate from 0.1 to 240 and a width from 1 to 8192 pixels".into(),
            );
        }
        if self.format == Format::Gif && self.fps > 100. {
            return Err(
                "GIF supports at most 100 frames per second. Use MP4 for higher frame rates."
                    .into(),
            );
        }
        let height = (f64::from(self.width) * f64::from(source.size[1]) / f64::from(source.size[0]))
            .round()
            .max(1.) as u32;
        if height > 8192 {
            return Err("The export height exceeds 8192 pixels".into());
        }
        Ok([self.width, height])
    }
}

pub(crate) struct PanelState {
    source: Option<Arc<Source>>,
    settings: Settings,
    job: Option<Job>,
    loading: Option<SequenceLoad>,
    pending: Option<PathBuf>,
    message: String,
}

type SequenceLoad = Arc<Mutex<Option<Result<Source, String>>>>;

impl Default for PanelState {
    fn default() -> Self {
        Self {
            source: None,
            settings: Settings {
                format: Format::Mp4,
                fps: 24.,
                width: 1920,
                looping: true,
            },
            job: None,
            loading: None,
            pending: None,
            message: String::new(),
        }
    }
}

/// Installed packages resolve beside the application. Development checkouts use
/// the same provisioned binary, never an unrelated executable from PATH.
fn ffmpeg() -> Result<PathBuf, String> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    find_ffmpeg(&executable, Path::new(env!("CARGO_MANIFEST_DIR")))
}

fn find_ffmpeg(executable: &Path, development: &Path) -> Result<PathBuf, String> {
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let parent = executable
        .parent()
        .ok_or("Cannot locate application folder")?;
    let candidates = [
        parent.join("runtime/ffmpeg").join(name),
        parent.join("../Resources/FFmpeg").join(name),
        development.join(".runtime/ffmpeg").join(name),
    ];
    candidates.into_iter().find(|path| path.is_file())
        .ok_or_else(|| "Bundled FFmpeg is missing. Run python rust/tools/setup_ffmpeg_runtime.py, or reinstall Beaver3D.".into())
}

struct State {
    cancel: AtomicBool,
    sent: AtomicUsize,
    encoded: AtomicUsize,
    child: Mutex<Option<Child>>,
    result: Mutex<Option<Result<PathBuf, String>>>,
}

struct Job {
    state: Arc<State>,
    total: usize,
}

impl Job {
    fn start(
        source: Arc<Source>,
        settings: Settings,
        display: RenderOptions,
        path: PathBuf,
        ctx: egui::Context,
    ) -> Result<Self, String> {
        settings.size(&source)?;
        let encoder = ffmpeg()?;
        if path.exists() {
            return Err("Choose a new filename; existing exports are protected.".into());
        }
        if path.extension().and_then(|s| s.to_str()) != Some(settings.format.extension()) {
            return Err(format!("Use a .{} filename", settings.format.extension()));
        }
        let state = Arc::new(State {
            cancel: AtomicBool::new(false),
            sent: AtomicUsize::new(0),
            encoded: AtomicUsize::new(0),
            child: Mutex::new(None),
            result: Mutex::new(None),
        });
        let total = source.frames.len();
        let worker = state.clone();
        std::thread::spawn(move || {
            let result = encode(&worker, &source, settings, &display, &path, &encoder);
            let result = if result.is_err() && worker.cancel.load(Ordering::Relaxed) {
                Err("Export cancelled.".into())
            } else {
                result
            };
            *worker.result.lock().unwrap() = Some(result);
            ctx.request_repaint();
        });
        Ok(Self { state, total })
    }
    fn cancel(&self) {
        self.state.cancel.store(true, Ordering::Relaxed);
        if let Some(child) = self.state.child.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Kill and reap on every error path, including a broken input pipe or bad frame.
struct ProcessGuard<'a>(&'a State);
impl Drop for ProcessGuard<'_> {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn command(
    encoder: &Path,
    source: &Source,
    settings: Settings,
    destination: &Path,
) -> Result<Command, String> {
    let [width, height] = settings.size(source)?;
    let mut command = crate::process::background_command(encoder);
    command
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-y",
            "-f",
            "rawvideo",
            "-pixel_format",
            "rgb24",
            "-video_size",
        ])
        .arg(format!("{}x{}", source.size[0], source.size[1]))
        .arg("-framerate")
        .arg(settings.fps.to_string())
        .args(["-i", "pipe:0", "-an"]);
    let scale = format!("scale={width}:{height}:flags=lanczos,setsar=1");
    match settings.format {
        Format::Mp4 => {
            command
                .arg("-vf")
                .arg(format!("{scale},pad=ceil(iw/2)*2:ceil(ih/2)*2"))
                .args([
                    "-c:v",
                    "libx264",
                    "-preset",
                    "medium",
                    "-crf",
                    "18",
                    "-pix_fmt",
                    "yuv420p",
                    "-movflags",
                    "+faststart",
                    "-f",
                    "mp4",
                ]);
        }
        Format::Gif => {
            // A per-frame palette avoids buffering an entire animation in the
            // split graph while a global palette waits for the last frame.
            command.arg("-filter_complex").arg(format!(
                "[0:v]{scale},split[a][b];[a]palettegen=stats_mode=single:reserve_transparent=0[p];[b][p]paletteuse=new=1:dither=sierra2_4a[v]"))
                .args(["-map", "[v]", "-loop", if settings.looping { "0" } else { "-1" }, "-f", "gif"]);
        }
    }
    command
        .args(["-progress", "pipe:1", "-nostats"])
        .arg(destination);
    Ok(command)
}

fn frame_rgb(path: &Path, source: &Source, display: &RenderOptions) -> Result<Vec<u8>, String> {
    let image = image::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if [image.width(), image.height()] != source.size {
        return Err(format!(
            "{} has different dimensions from the sequence",
            path.display()
        ));
    }
    if source.exr {
        let image = image.to_rgba32f();
        let size = source.size.map(|n| n as usize);
        let exposure = 2_f32.powf(display.exposure);
        Ok(image
            .pixels()
            .enumerate()
            .flat_map(|(index, pixel)| {
                let [r, g, b, a] = pixel.0;
                let rgb =
                    display.display_rgb([r, g, b], exposure, display.vignette_gain(index, size));
                let dither = display.dither_offset(index);
                rgb.map(|v| {
                    (v * a.clamp(0., 1.) * 255. + dither)
                        .round()
                        .clamp(0., 255.) as u8
                })
            })
            .collect())
    } else {
        Ok(image
            .to_rgba8()
            .pixels()
            .flat_map(|pixel| {
                let [r, g, b, a] = pixel.0;
                [r, g, b].map(|v| ((u32::from(v) * u32::from(a) + 127) / 255) as u8)
            })
            .collect())
    }
}

fn encode(
    state: &Arc<State>,
    source: &Source,
    settings: Settings,
    display: &RenderOptions,
    path: &Path,
    encoder: &Path,
) -> Result<PathBuf, String> {
    let parent = path.parent().ok_or("Choose an export destination")?;
    let temporary = tempfile::Builder::new()
        .prefix(".beaver-movie-")
        .suffix(&format!(".{}", settings.format.extension()))
        .tempfile_in(parent)
        .map_err(|e| e.to_string())?;
    let diagnostics = tempfile::tempfile().map_err(|e| e.to_string())?;
    if state.cancel.load(Ordering::Relaxed) {
        return Err("Export cancelled.".into());
    }
    let mut child = command(encoder, source, settings, temporary.path())?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(diagnostics.try_clone().map_err(|e| e.to_string())?)
        .spawn()
        .map_err(|e| format!("Could not start bundled FFmpeg: {e}"))?;
    let mut input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    *state.child.lock().unwrap() = Some(child);
    let guard = ProcessGuard(state);
    let progress = state.clone();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            if let Some(frame) = line
                .strip_prefix("frame=")
                .and_then(|s| s.trim().parse::<usize>().ok())
            {
                progress.encoded.store(frame, Ordering::Relaxed);
            }
        }
    });
    let result = (|| {
        for (index, frame) in source.frames.iter().enumerate() {
            if state.cancel.load(Ordering::Relaxed) {
                return Err("Export cancelled.".into());
            }
            let bytes = frame_rgb(frame, source, display)?;
            input
                .write_all(&bytes)
                .map_err(|e| format!("FFmpeg stopped reading frames: {e}"))?;
            state.sent.store(index + 1, Ordering::Relaxed);
        }
        Ok(())
    })();
    drop(input);
    if result.is_err()
        && let Some(child) = state.child.lock().unwrap().as_mut()
    {
        let _ = child.kill();
    }
    let status = loop {
        if state.cancel.load(Ordering::Relaxed)
            && let Some(child) = state.child.lock().unwrap().as_mut()
        {
            let _ = child.kill();
        }
        let status = state
            .child
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .try_wait()
            .map_err(|e| e.to_string())?;
        if let Some(status) = status {
            break status;
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    drop(guard);
    let _ = reader.join();
    if !status.success() || result.is_err() {
        use std::io::{Seek, SeekFrom};
        let mut log = diagnostics;
        let length = log.metadata().map_err(|e| e.to_string())?.len();
        log.seek(SeekFrom::Start(length.saturating_sub(8192)))
            .map_err(|e| e.to_string())?;
        let mut message = String::new();
        let _ = log.read_to_string(&mut message);
        return Err(format!(
            "{}\n{}",
            result
                .err()
                .unwrap_or_else(|| format!("FFmpeg exited with {status}")),
            message.trim()
        ));
    }
    if state.cancel.load(Ordering::Relaxed) {
        return Err("Export cancelled.".into());
    }
    temporary.as_file().sync_all().map_err(|e| e.to_string())?;
    temporary
        .persist_noclobber(path)
        .map_err(|e| format!("Could not save export: {e}"))?;
    Ok(path.to_path_buf())
}

impl BeaverApp {
    pub(crate) fn mcp_sequence_export_state(&self) -> Value {
        json!({"message":self.sequence_export.message,"loading":self.sequence_export.loading.is_some(),"source":self.sequence_export.source.as_ref().map(|s|json!({"directory":s.directory,"frames":s.frames.len(),"size":s.size,"fps":s.fps,"exr":s.exr})),"job":self.sequence_export.job.as_ref().map(|j|json!({"total":j.total,"read":j.state.sent.load(Ordering::Relaxed),"encoded":j.state.encoded.load(Ordering::Relaxed),"cancelling":j.state.cancel.load(Ordering::Relaxed)}))})
    }

    pub(crate) fn mcp_sequence_export(
        &mut self,
        action: &str,
        args: &Value,
        ctx: &egui::Context,
    ) -> Result<Value, String> {
        use crate::plugins::mcp::application::{boolean, number, path};
        if action == "cancel" {
            if let Some(job) = &self.sequence_export.job {
                job.cancel();
            }
            return Ok(self.mcp_sequence_export_state());
        }
        if action != "start" {
            return Err("Unknown sequence export action.".into());
        }
        if self.sequence_export.job.is_some() || self.sequence_export.loading.is_some() {
            return Err("A sequence export/load is already running.".into());
        }
        let source = Arc::new(Source::load(&path(args, "source")?)?);
        let format = match args["format"].as_str() {
            Some("gif") => Format::Gif,
            Some("mp4") => Format::Mp4,
            _ => return Err("format must be gif or mp4.".into()),
        };
        let width = number(args, "width", source.size[0].min(8192) as f64, 1., 8192.)?;
        if width.fract() != 0. {
            return Err("width must be an integer.".into());
        }
        let settings = Settings {
            format,
            fps: number(args, "fps", source.fps, 0.1, 240.)?,
            width: width as u32,
            looping: boolean(args, "looping", true)?,
        };
        let job = Job::start(
            source.clone(),
            settings,
            self.output_options(),
            path(args, "path")?,
            ctx.clone(),
        )?;
        self.sequence_export.source = Some(source);
        self.sequence_export.settings = settings;
        self.sequence_export.message.clear();
        self.sequence_export.job = Some(job);
        Ok(self.mcp_sequence_export_state())
    }

    pub(crate) fn load_export_sequence(&mut self, directory: &Path) {
        // A running encode owns its source snapshot and keeps the panel controls stable.
        if self.sequence_export.job.is_some() {
            self.sequence_export.pending = Some(directory.to_path_buf());
            return;
        }
        let result = Arc::new(Mutex::new(None));
        self.sequence_export.loading = Some(result.clone());
        self.sequence_export.source = None;
        self.sequence_export.message = "Checking sequence…".into();
        self.reveal_panel = Some(panel_layout::Panel::SequenceExport);
        let directory = directory.to_path_buf();
        std::thread::spawn(move || {
            *result.lock().unwrap() = Some(Source::load(&directory));
        });
    }

    pub(crate) fn poll_sequence_export(&mut self, ctx: &egui::Context) {
        let result = self
            .sequence_export
            .job
            .as_ref()
            .and_then(|job| job.state.result.lock().unwrap().take());
        if let Some(result) = result {
            self.sequence_export.job = None;
            self.sequence_export.message = match result {
                Ok(path) => format!("Saved {}", path.display()),
                Err(error) => error,
            };
            self.status = self.sequence_export.message.clone();
        }
        if self.sequence_export.job.is_none()
            && let Some(directory) = self.sequence_export.pending.take()
        {
            self.load_export_sequence(&directory);
        }
        let loaded = self
            .sequence_export
            .loading
            .as_ref()
            .and_then(|loading| loading.lock().unwrap().take());
        if let Some(loaded) = loaded {
            self.sequence_export.loading = None;
            match loaded {
                Ok(source) => {
                    self.sequence_export.settings.fps = source.fps;
                    self.sequence_export.settings.width = source.size[0].min(8192);
                    self.sequence_export.source = Some(Arc::new(source));
                    self.sequence_export.message = "Sequence ready to export.".into();
                }
                Err(error) => self.sequence_export.message = error,
            }
        }
        if self.sequence_export.job.is_some() || self.sequence_export.loading.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    pub(crate) fn sequence_export_panel(&mut self, ui: &mut egui::Ui) {
        let busy = self.sequence_export.job.is_some() || self.sequence_export.loading.is_some();
        if controls::action(
            ui,
            !busy,
            controls::OUTPUT,
            egui::Button::new("Choose sequence folder…"),
        )
        .clicked()
            && let Some(directory) = rfd::FileDialog::new()
                .set_title("Choose a rendered image sequence")
                .pick_folder()
        {
            self.load_export_sequence(&directory);
        }
        if let Some(source) = self.sequence_export.source.clone() {
            ui.label(source.directory.display().to_string());
            ui.small(format!(
                "{} frames · {} × {} · {:.3} source FPS",
                source.frames.len(),
                source.size[0],
                source.size[1],
                source.fps
            ));
            ui.add_enabled_ui(!busy, |ui| {
                let settings = &mut self.sequence_export.settings;
                egui::ComboBox::from_id_salt("sequence-export-format")
                    .selected_text(settings.format.label())
                    .show_ui(ui, |ui| {
                        for format in [Format::Mp4, Format::Gif] {
                            ui.selectable_value(&mut settings.format, format, format.label());
                        }
                    });
                ui.horizontal(|ui| {
                    ui.label("Frames per second");
                    ui.add(
                        egui::DragValue::new(&mut settings.fps)
                            .speed(0.1)
                            .range(0.1..=240.),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("Width (px)");
                    ui.add(egui::DragValue::new(&mut settings.width).range(1..=8192));
                });
                if settings.format == Format::Gif {
                    ui.checkbox(&mut settings.looping, "Loop forever");
                    ui.small("GIF timing rounds to 10 ms; use 100 FPS or less.");
                }
                if let Ok([mut width, mut height]) = settings.size(&source) {
                    if settings.format == Format::Mp4 {
                        width += width % 2;
                        height += height % 2;
                    }
                    ui.small(format!(
                        "{width} × {height} · {:.2} seconds",
                        source.frames.len() as f64 / settings.fps
                    ));
                }
            });
            ui.small("Aspect ratio is preserved. Transparent areas use black.");
            if source.exr {
                ui.small("Linear EXR uses the current scene’s display settings.");
            }
            let settings = self.sequence_export.settings;
            if controls::action(ui, !busy, controls::OUTPUT, egui::Button::new("Export…")).clicked()
            {
                let extension = settings.format.extension();
                if let Some(path) = rfd::FileDialog::new()
                    .set_title("Export image sequence")
                    .add_filter(settings.format.label(), &[extension])
                    .set_file_name(format!("animation.{extension}"))
                    .save_file()
                {
                    match Job::start(
                        source,
                        settings,
                        self.output_options(),
                        path,
                        ui.ctx().clone(),
                    ) {
                        Ok(job) => {
                            self.sequence_export.job = Some(job);
                            self.sequence_export.message.clear();
                        }
                        Err(error) => self.sequence_export.message = error,
                    }
                }
            }
        } else {
            ui.small("Render an image sequence or choose a folder containing sequence.json.");
        }
        if let Some(job) = &self.sequence_export.job {
            let sent = job.state.sent.load(Ordering::Relaxed);
            let encoded = job.state.encoded.load(Ordering::Relaxed).min(job.total);
            ui.add(
                egui::ProgressBar::new(encoded as f32 / job.total as f32).text(format!(
                    "Read {sent}/{} · Encoded {encoded}/{}",
                    job.total, job.total
                )),
            );
            let cancelling = job.state.cancel.load(Ordering::Relaxed);
            if ui
                .add_enabled(
                    !cancelling,
                    egui::Button::new(if cancelling {
                        "Cancelling…"
                    } else {
                        "Cancel export"
                    }),
                )
                .clicked()
            {
                job.cancel();
            }
        }
        if !self.sequence_export.message.is_empty() {
            ui.label(&self.sequence_export.message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(directory: &Path, exr: bool) -> Source {
        let size = [17, 11];
        fs::create_dir_all(directory).unwrap();
        for (frame, color) in [
            (-3, [255, 0, 0, 255]),
            (-1, [0, 255, 0, 255]),
            (1, [0, 0, 255, 255]),
        ] {
            let name = directory.join(format!(
                "frame_{frame:06}.{}",
                if exr { "exr" } else { "png" }
            ));
            if exr {
                image::Rgba32FImage::from_pixel(
                    size[0],
                    size[1],
                    image::Rgba(color.map(|v| v as f32 / 255.)),
                )
                .save(name)
                .unwrap();
            } else {
                image::RgbaImage::from_pixel(size[0], size[1], image::Rgba(color))
                    .save(name)
                    .unwrap();
            }
        }
        fs::write(
            directory.join("sequence.json"),
            serde_json::to_vec(&json!({
                "version": 1, "firstFrame": -3, "lastFrame": 1, "step": 2,
                "plannedFrames": 3, "outputFramesPerSecond": 12.5, "imageSize": size,
                "format": if exr { "linear OpenEXR" } else { "display PNG" },
            }))
            .unwrap(),
        )
        .unwrap();
        Source::load(directory).unwrap()
    }

    fn state() -> Arc<State> {
        Arc::new(State {
            cancel: AtomicBool::new(false),
            sent: AtomicUsize::new(0),
            encoded: AtomicUsize::new(0),
            child: Mutex::new(None),
            result: Mutex::new(None),
        })
    }

    fn settings(format: Format) -> Settings {
        Settings {
            format,
            fps: 12.5,
            width: 17,
            looping: true,
        }
    }

    #[test]
    fn reads_stepped_negative_and_partial_frames_and_rejects_invalid_sequences() {
        let temporary = tempfile::tempdir().unwrap();
        let source = fixture(temporary.path(), false);
        assert_eq!(source.frames.len(), 3);
        assert_eq!(source.fps, 12.5);
        fs::remove_file(&source.frames[1]).unwrap();
        let partial = Source::load(temporary.path()).unwrap();
        assert_eq!(
            partial.frames,
            [source.frames[0].clone(), source.frames[2].clone()]
        );
        for frame in &partial.frames {
            fs::remove_file(frame).unwrap();
        }
        assert!(Source::load(temporary.path()).is_err());
        fixture(temporary.path(), false);
        let path = temporary.path().join("sequence.json");
        let original: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for (key, value) in [
            ("step", json!(0)),
            ("lastFrame", json!(2)),
            ("firstFrame", json!(i64::MIN)),
            ("plannedFrames", json!(0)),
            ("outputFramesPerSecond", json!(-1)),
            ("imageSize", json!([0, 11])),
        ] {
            let mut invalid = original.clone();
            invalid[key] = value;
            fs::write(&path, serde_json::to_vec(&invalid).unwrap()).unwrap();
            assert!(Source::load(temporary.path()).is_err(), "{key}");
        }
    }

    #[test]
    fn bundled_encoder_exports_gif_and_h264_with_frame_order_size_and_timing() {
        let temporary = tempfile::tempdir().unwrap();
        let source = fixture(&temporary.path().join("Séquence ' with spaces"), false);
        let encoder = ffmpeg().unwrap();
        let display = render_job::tests::request().options;
        for format in [Format::Mp4, Format::Gif] {
            let output = temporary
                .path()
                .join(format!("movie.{}", format.extension()));
            let progress = state();
            encode(
                &progress,
                &source,
                settings(format),
                &display,
                &output,
                &encoder,
            )
            .unwrap();
            assert_eq!(progress.sent.load(Ordering::Relaxed), 3);
            assert!(progress.child.lock().unwrap().is_none());
            let mut decoder = Command::new(&encoder);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                decoder.creation_flags(0x08000000);
            }
            let decoded = decoder
                .args(["-v", "error", "-i"])
                .arg(&output)
                .args([
                    "-vf",
                    "scale=2:2",
                    "-fps_mode",
                    "passthrough",
                    "-pix_fmt",
                    "rgb24",
                    "-f",
                    "rawvideo",
                    "pipe:1",
                ])
                .output()
                .unwrap();
            assert!(
                decoded.status.success(),
                "{}",
                String::from_utf8_lossy(&decoded.stderr)
            );
            assert_eq!(decoded.stdout.len(), 3 * 2 * 2 * 3);
            for (channel, frame) in decoded.stdout.as_chunks::<12>().0.iter().enumerate() {
                assert!(
                    frame[channel] > 180,
                    "{format:?} frame {channel}: {frame:?}"
                );
                assert!(frame[(channel + 1) % 3] < 35, "{frame:?}");
            }
            let mut probe = Command::new(&encoder);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                probe.creation_flags(0x08000000);
            }
            let probe = probe
                .args(["-v", "error", "-i"])
                .arg(&output)
                .args(["-map", "0:v", "-c", "copy", "-f", "framecrc", "pipe:1"])
                .output()
                .unwrap();
            assert!(probe.status.success());
            let probe = String::from_utf8(probe.stdout).unwrap();
            let timebase = probe
                .lines()
                .find_map(|line| line.strip_prefix("#tb 0: "))
                .unwrap();
            let (n, d) = timebase.split_once('/').unwrap();
            let tick = n.parse::<f64>().unwrap() / d.parse::<f64>().unwrap();
            let mut pts = Vec::new();
            for line in probe.lines().filter(|line| !line.starts_with('#')) {
                let fields: Vec<_> = line.split(',').map(str::trim).collect();
                pts.push(fields[2].parse::<f64>().unwrap() * tick);
                assert!(
                    (fields[3].parse::<f64>().unwrap() * tick - 0.08).abs() < 0.001,
                    "{probe}"
                );
            }
            pts.sort_by(f64::total_cmp);
            assert_eq!(pts.len(), 3);
            assert!((pts[2] - pts[0] - 0.16).abs() < 0.001, "{probe}");
            assert!(
                probe.contains(if format == Format::Mp4 {
                    "18x12"
                } else {
                    "17x11"
                }),
                "{probe}"
            );
            if format == Format::Gif {
                let data = fs::read(&output).unwrap();
                assert!(data.windows(11).any(|w| w == b"NETSCAPE2.0"));
                let mut once = settings(format);
                once.looping = false;
                let path = temporary.path().join("once.gif");
                encode(&state(), &source, once, &display, &path, &encoder).unwrap();
                assert!(
                    !fs::read(path)
                        .unwrap()
                        .windows(11)
                        .any(|w| w == b"NETSCAPE2.0")
                );
            }
        }
    }

    #[test]
    fn exr_uses_display_transform_and_alpha_is_flattened() {
        let temporary = tempfile::tempdir().unwrap();
        let source = fixture(temporary.path(), true);
        let mut display = render_job::tests::request().options;
        display.reinhard = true;
        display.exposure = 0.;
        display.dither = false;
        let expected = display.display_rgb([1., 0., 0.], 1., 1.);
        let pixels = frame_rgb(&source.frames[0], &source, &display).unwrap();
        assert_eq!(&pixels[..3], &expected.map(|v| (v * 255.).round() as u8));
        let png = fixture(&temporary.path().join("png"), false);
        image::RgbaImage::from_pixel(17, 11, image::Rgba([250, 100, 0, 128]))
            .save(&png.frames[0])
            .unwrap();
        assert_eq!(
            &frame_rgb(&png.frames[0], &png, &display).unwrap()[..3],
            &[125, 50, 0]
        );
        let output = temporary.path().join("exr.mp4");
        encode(
            &state(),
            &source,
            settings(Format::Mp4),
            &display,
            &output,
            &ffmpeg().unwrap(),
        )
        .unwrap();
        assert!(output.metadata().unwrap().len() > 0);
    }

    #[test]
    fn cancellation_corrupt_frames_and_existing_destinations_leave_no_partial_output() {
        let temporary = tempfile::tempdir().unwrap();
        let source = fixture(&temporary.path().join("source"), false);
        let encoder = ffmpeg().unwrap();
        let display = render_job::tests::request().options;
        let path = temporary.path().join("movie.mp4");
        let cancelled = state();
        cancelled.cancel.store(true, Ordering::Relaxed);
        assert!(
            encode(
                &cancelled,
                &source,
                settings(Format::Mp4),
                &display,
                &path,
                &encoder
            )
            .is_err()
        );
        assert!(!path.exists());
        image::RgbaImage::new(2, 2).save(&source.frames[1]).unwrap();
        let progress = state();
        let error = encode(
            &progress,
            &source,
            settings(Format::Mp4),
            &display,
            &path,
            &encoder,
        )
        .unwrap_err();
        assert!(error.contains("different dimensions"), "{error}");
        assert!(progress.child.lock().unwrap().is_none());
        assert!(!path.exists());
        let source = fixture(&source.directory, false);
        fs::write(&path, b"existing export").unwrap();
        assert!(
            encode(
                &state(),
                &source,
                settings(Format::Mp4),
                &display,
                &path,
                &encoder
            )
            .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), b"existing export");
        assert!(!fs::read_dir(temporary.path()).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".beaver-movie-")
        }));
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    #[test]
    fn cancels_an_active_encoder_and_reaps_the_child_process() {
        use std::time::Instant;
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("cancel.mp4");
        let frame = temporary.path().join("frame.png");
        image::RgbaImage::from_pixel(17, 11, image::Rgba([250, 100, 0, 255]))
            .save(&frame)
            .unwrap();
        let source = Source {
            directory: temporary.path().to_path_buf(),
            frames: vec![frame; 30_000],
            size: [17, 11],
            fps: 24.,
            exr: false,
        };
        let settings = Settings {
            format: Format::Mp4,
            fps: 24.,
            width: 17,
            looping: true,
        };
        let job = Job::start(
            Arc::new(source),
            settings,
            render_job::tests::request().options,
            path.clone(),
            egui::Context::default(),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while job.state.child.lock().unwrap().is_none() {
            assert!(Instant::now() < deadline, "Encoder did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
        job.cancel();
        loop {
            if let Some(result) = job.state.result.lock().unwrap().take() {
                assert_eq!(result.unwrap_err(), "Export cancelled.");
                break;
            }
            assert!(Instant::now() < deadline, "Cancellation did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!path.exists());
        assert!(job.state.child.lock().unwrap().is_none());
    }

    #[test]
    fn finds_ffmpeg_in_relocated_windows_and_macos_packages() {
        let temporary = tempfile::tempdir().unwrap();
        let executable = temporary.path().join("moved app/Beaver3D");
        let windows = executable.parent().unwrap().join("runtime/ffmpeg");
        fs::create_dir_all(&windows).unwrap();
        let name = if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        };
        let windows = windows.join(name);
        fs::write(&windows, b"test").unwrap();
        let missing_checkout = temporary.path().join("no-checkout");
        assert_eq!(
            find_ffmpeg(&executable, &missing_checkout).unwrap(),
            windows
        );
        let macos = temporary.path().join("Moved.app/Contents/MacOS/Beaver3D");
        let runtime = temporary
            .path()
            .join("Moved.app/Contents/Resources/FFmpeg")
            .join(name);
        fs::create_dir_all(runtime.parent().unwrap()).unwrap();
        fs::create_dir_all(macos.parent().unwrap()).unwrap();
        fs::write(runtime, b"test").unwrap();
        assert!(find_ffmpeg(&macos, &missing_checkout).unwrap().is_file());
    }
}
