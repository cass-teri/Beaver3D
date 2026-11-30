//! Isolated OpenUSD worker. Cancellation terminates the SDK process; only a
//! complete, validated snapshot may replace the currently displayed document.
use crate::{assets::SceneAssets, document::*};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufReader, Read},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
pub(crate) const MAX_SUBDIVISION_LEVEL: u32 = 3;
/// Pixels per UDIM tile in imported texture atlases (see tools/usd_udim.py).
pub(crate) const UDIM_TILE_SIZES: [u32; 3] = [1024, 2048, 4096];
pub(crate) const DEFAULT_UDIM_TILE_SIZE: u32 = 2048;

pub(crate) fn import_options(
    mut options: Value,
    limit: u32,
    lod_bias: Option<f32>,
    udim_tile_size: u32,
) -> Value {
    options["maxSubdivisionLevel"] = json!(limit);
    options["adaptiveLodBias"] = json!(lod_bias);
    options["udimTileSize"] = json!(udim_tile_size);
    options
}

struct SdkProcess(std::process::Child);
impl Drop for SdkProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
pub struct Imported {
    pub doc: Document,
    pub settings: Value,
    pub assets: SceneAssets,
    pub materials_only: bool,
}
pub struct Job {
    pub recent_source: Option<PathBuf>,
    preview: Arc<Mutex<Option<Imported>>>,
    cancel: Arc<AtomicBool>,
    pub progress: Arc<Mutex<String>>,
    result: Arc<Mutex<Option<Result<Imported, String>>>>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}
impl Job {
    pub fn start(path: PathBuf, options: Value) -> Self {
        let mut job = Self::begin(path.clone(), None, options, true);
        job.recent_source = Some(path);
        job
    }
    pub fn reload(source: Arc<Vec<u8>>, options: Value) -> Self {
        Self::begin(PathBuf::from("Source.usdz"), Some(source), options, false)
    }
    pub fn append(path: PathBuf, options: Value) -> Self {
        let mut job = Self::begin(path.clone(), None, options, false);
        job.recent_source = Some(path);
        job
    }
    fn begin(
        path: PathBuf,
        source: Option<Arc<Vec<u8>>>,
        options: Value,
        progressive: bool,
    ) -> Self {
        let preview = Arc::new(Mutex::new(None));
        let preview_worker = preview.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new("Opening USD stage…".into()));
        let result = Arc::new(Mutex::new(None));
        let (c, p, r) = (cancel.clone(), progress.clone(), result.clone());
        std::thread::spawn(move || {
            let value = import_with_preview(
                &path,
                source,
                &options,
                &c,
                &p,
                if progressive {
                    Some(&preview_worker)
                } else {
                    None
                },
            );
            *r.lock().unwrap() = Some(value);
        });
        Self {
            recent_source: None,
            preview,
            cancel,
            progress,
            result,
        }
    }
    pub fn take_preview(&self) -> Option<Imported> {
        self.preview.lock().unwrap().take()
    }
    pub fn take(&self) -> Option<Result<Imported, String>> {
        self.result.lock().unwrap().take()
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
fn blender() -> PathBuf {
    if let Some(path) = std::env::var_os("BEAVER_BLENDER") {
        return path.into();
    }
    let libraries = steam_libraries();
    let mut candidates = vec![PathBuf::from(
        "/Applications/Blender.app/Contents/MacOS/Blender",
    )];
    candidates.extend(installed_blenders());
    for library in libraries {
        let base = library.join("steamapps/common/Blender");
        candidates.extend([
            base.join("Blender.app/Contents/MacOS/Blender"),
            base.join("blender"),
            base.join("blender.exe"),
        ]);
    }
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("blender"))
}

/// Windows installer locations, `Program Files\Blender Foundation\Blender X.Y`,
/// newest version first.
fn installed_blenders() -> Vec<PathBuf> {
    let mut found = Vec::new();
    for variable in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
        let Some(root) = std::env::var_os(variable) else {
            continue;
        };
        let Ok(entries) = fs::read_dir(PathBuf::from(root).join("Blender Foundation")) else {
            continue;
        };
        for entry in entries.flatten() {
            let executable = entry.path().join("blender.exe");
            if executable.is_file() {
                found.push((entry.file_name().to_string_lossy().into_owned(), executable));
            }
        }
    }
    newest_first(found)
}

fn newest_first(mut installs: Vec<(String, PathBuf)>) -> Vec<PathBuf> {
    let version = |name: &str| -> Vec<u32> {
        name.trim_start_matches(|c: char| !c.is_ascii_digit())
            .split('.')
            .map(|part| part.trim().parse().unwrap_or(0))
            .collect()
    };
    installs.sort_by_key(|(name, _)| std::cmp::Reverse(version(name)));
    let mut paths: Vec<PathBuf> = installs.into_iter().map(|(_, path)| path).collect();
    paths.dedup();
    paths
}

fn steam_libraries() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        roots.extend([
            home.join("Library/Application Support/Steam"),
            home.join(".local/share/Steam"),
            home.join(".steam/steam"),
        ]);
    }
    if let Some(programs) = std::env::var_os("PROGRAMFILES(X86)") {
        roots.push(PathBuf::from(programs).join("Steam"));
    }
    let mut libraries = roots.clone();
    for root in roots {
        if let Ok(vdf) = fs::read_to_string(root.join("steamapps/libraryfolders.vdf")) {
            libraries.extend(steam_library_paths(&vdf));
        }
    }
    libraries
}

fn steam_library_paths(vdf: &str) -> Vec<PathBuf> {
    vdf.lines()
        .filter_map(|line| {
            let fields: Vec<_> = line.split('"').collect();
            if fields.get(1) == Some(&"path") {
                fields
                    .get(3)
                    .map(|path| PathBuf::from(path.replace("\\\\", "\\")))
            } else {
                None
            }
        })
        .collect()
}

/// Export a .blend to USD and, when the scene is animated, a baked FBX at
/// `animation` with a `.json` sidecar (see tools/export_blend.py).
fn export_blend(
    input: &Path,
    output: &Path,
    animation: &Path,
    dir: &Path,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let script = dir.join("export_blend.py");
    fs::write(&script, include_str!("../tools/export_blend.py")).map_err(|e| e.to_string())?;
    let log_path = dir.join("blender.log");
    let log = fs::File::create(&log_path).map_err(|e| e.to_string())?;
    let child = crate::process::background_command(blender())
        .args(["--background", "--factory-startup", "--disable-autoexec"])
        .arg(input)
        .args(["--python-exit-code", "1", "--python"])
        .arg(&script).arg("--").arg(output).arg(animation)
        .stdout(log.try_clone().map_err(|e| e.to_string())?).stderr(log)
        .spawn().map_err(|e| format!("Cannot start Blender: {e}. Install Blender or set BEAVER_BLENDER to its executable."))?;
    let mut process = SdkProcess(child);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Blender import cancelled".into());
        }
        if let Some(status) = process.0.try_wait().map_err(|e| e.to_string())? {
            if !status.success() || !output.is_file() {
                return Err(format!(
                    "Blender export failed ({status}): {}",
                    fs::read_to_string(&log_path).unwrap_or_default()
                ));
            }
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}

pub(crate) fn painter() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("BEAVER_PAINTER") {
        return Ok(path.into());
    }
    let mut candidates = vec![PathBuf::from(
        "/Applications/Adobe Substance 3D Painter/Adobe Substance 3D Painter.app/Contents/MacOS/Adobe Substance 3D Painter",
    )];
    // The Adobe installer's default location on Windows.
    for variable in ["ProgramW6432", "ProgramFiles"] {
        if let Some(root) = std::env::var_os(variable) {
            candidates.push(
                PathBuf::from(root)
                    .join("Adobe/Adobe Substance 3D Painter/Adobe Substance 3D Painter.exe"),
            );
        }
    }
    for library in steam_libraries() {
        if let Ok(entries) = fs::read_dir(library.join("steamapps/common")) {
            for entry in entries.flatten() {
                if entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("Substance 3D Painter")
                {
                    candidates.push(entry.path().join(
                        "Adobe Substance 3D Painter.app/Contents/MacOS/Adobe Substance 3D Painter",
                    ));
                    candidates.push(entry.path().join("Adobe Substance 3D Painter.exe"));
                }
            }
        }
    }
    candidates.into_iter().find(|p| p.is_file()).ok_or_else(|| {
        "Substance Painter not found. Install Painter or set BEAVER_PAINTER to its executable."
            .into()
    })
}

/// A Painter bridge failure: the bridge's summary first, then the stage it
/// reached, its exit status and the full detail for copying.
pub(crate) fn painter_failure(
    label: &str,
    fallback: &str,
    directory: &Path,
    status: std::process::ExitStatus,
) -> String {
    let log = fs::read_to_string(directory.join("painter.log")).unwrap_or_default();
    let failure = fs::read(directory.join("PainterFailure.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let summary = failure
        .as_ref()
        .and_then(|value| value["summary"].as_str())
        .filter(|line| !line.is_empty())
        .or_else(|| log.lines().rev().find(|line| !line.trim().is_empty()))
        .unwrap_or(fallback);
    let detail = failure
        .as_ref()
        .and_then(|value| value["detail"].as_str())
        .unwrap_or(log.trim());
    let progress = fs::read(directory.join("PainterProgress.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let mut message = format!("{label}: {summary}");
    if let Some(stage) = progress
        .as_ref()
        .and_then(|value| value["message"].as_str())
    {
        message.push_str(&format!("\nStage: {stage}"));
    }
    message.push_str(&format!("\nBridge process: {status}"));
    if !detail.is_empty() && detail != summary {
        message.push_str("\n\n");
        message.push_str(detail);
    }
    message
}

fn export_spp(
    input: &Path,
    output: &Path,
    dir: &Path,
    cancel: &AtomicBool,
    progress: &Mutex<String>,
) -> Result<(), String> {
    for (name, code) in [
        ("import_spp.py", include_str!("../tools/import_spp.py")),
        (
            "painter_export.py",
            include_str!("../tools/painter_export.py"),
        ),
        ("painter_usd.py", include_str!("../tools/painter_usd.py")),
        ("painter_link.py", include_str!("../tools/painter_link.py")),
    ] {
        fs::write(dir.join(name), code).map_err(|e| e.to_string())?;
    }
    let log_path = dir.join("painter.log");
    let log = fs::File::create(&log_path).map_err(|e| e.to_string())?;
    let child = crate::process::background_command(python()?)
        .arg("-B")
        .arg(dir.join("import_spp.py"))
        .arg("--input")
        .arg(input)
        .arg("--output")
        .arg(output)
        .arg("--painter")
        .arg(painter()?)
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log)
        .spawn()
        .map_err(|e| format!("Cannot start Painter bridge: {e}"))?;
    let mut process = SdkProcess(child);
    loop {
        if let Ok(bytes) = fs::read(dir.join("PainterProgress.json"))
            && let Ok(value) = serde_json::from_slice::<Value>(&bytes)
            && let Some(message) = value["message"].as_str()
        {
            *progress.lock().unwrap() = message.into();
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("Painter import cancelled".into());
        }
        if let Some(status) = process.0.try_wait().map_err(|e| e.to_string())? {
            if !status.success() || !output.is_file() {
                return Err(painter_failure(
                    "Painter import failed",
                    "Painter did not produce a USD export",
                    dir,
                    status,
                ));
            }
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}

fn bundled_python(exe: &Path) -> Option<PathBuf> {
    let directory = exe.parent()?;
    [
        directory.join("runtime/python/python.exe"),
        directory.join("../Resources/OpenUSD/python/bin/python3"),
    ]
    .into_iter()
    .find(|path| path.is_file())
}

pub(crate) fn python() -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("BEAVER_USD_PYTHON") {
        return Ok(p.into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if let Some(resources) = bundled_python(&exe) {
        return Ok(resources);
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(".runtime");
    if let Ok(bytes) = fs::read(root.join("runtime.json")) {
        let info: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        if let Some(p) = info["python"].as_str() {
            let p = root.join(p);
            if p.exists() {
                return Ok(p);
            }
        }
    }
    Err("OpenUSD runtime missing. Reinstall the complete Beaver3D package. For source builds, run python rust/tools/setup_usd_runtime.py, or set BEAVER_USD_PYTHON to a Python with the packages in rust/tools/requirements-usd.txt installed.".into())
}
#[cfg(test)]
pub(crate) fn import_request(
    path: &Path,
    source: Option<Arc<Vec<u8>>>,
    options: &Value,
    cancel: &AtomicBool,
    progress: &Mutex<String>,
) -> Result<Imported, String> {
    import_with_preview(path, source, options, cancel, progress, None)
}
fn import_with_preview(
    path: &Path,
    source: Option<Arc<Vec<u8>>>,
    options: &Value,
    cancel: &AtomicBool,
    progress: &Mutex<String>,
    preview: Option<&Mutex<Option<Imported>>>,
) -> Result<Imported, String> {
    let started = std::time::Instant::now();
    let mut first_geometry_ms = None;
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let dir = temp.path();
    let output = dir.join("output");
    let source_path = dir.join("Source.usdz");
    let path = if let Some(source) = source {
        fs::write(&source_path, source.as_slice()).map_err(|e| e.to_string())?;
        source_path.as_path()
    } else {
        path
    };
    let converted = dir.join("Blender.usdc");
    let animation = dir.join("Blender.fbx");
    let is_blend = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("blend"));
    let is_spp = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("spp"));
    let mut options = options.clone();
    let path = if is_spp {
        *progress.lock().unwrap() = "Opening Painter and exporting mesh and textures…".into();
        export_spp(path, &converted, dir, cancel, progress)?;
        options["name"] = json!(path.file_name().unwrap_or_default().to_string_lossy());
        converted.as_path()
    } else if is_blend {
        *progress.lock().unwrap() = "Exporting Blender geometry, textures and animation…".into();
        export_blend(path, &converted, &animation, dir, cancel)?;
        options["name"] = json!(path.file_name().unwrap_or_default().to_string_lossy());
        converted.as_path()
    } else {
        path
    };
    // Animation pairs with the complete document, so skip the geometry preview.
    let animated = is_blend && animation.is_file();
    let preview = if animated { None } else { preview };
    fs::write(
        dir.join("bridge.py"),
        include_str!("../tools/import_usd.py"),
    )
    .map_err(|e| e.to_string())?;
    fs::write(
        dir.join("request.json"),
        serde_json::to_vec(&options).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    fs::write(
        dir.join("usd_graph.py"),
        include_str!("../tools/usd_graph.py"),
    )
    .map_err(|e| e.to_string())?;
    for (name, data) in [
        ("usd_color.py", include_str!("../tools/usd_color.py")),
        ("usd_mesh.py", include_str!("../tools/usd_mesh.py")),
        (
            "usd_subdivision.py",
            include_str!("../tools/usd_subdivision.py"),
        ),
        (
            "usd_materialx.py",
            include_str!("../tools/usd_materialx.py"),
        ),
        ("usd_udim.py", include_str!("../tools/usd_udim.py")),
        (
            "usd_geometry_utils.py",
            include_str!("../tools/usd_geometry_utils.py"),
        ),
    ] {
        fs::write(dir.join(name), data).map_err(|e| e.to_string())?;
    }
    // -I omits the script directory from sys.path; load only our private helper.
    let log = fs::File::create(dir.join("errors.log")).map_err(|e| e.to_string())?;
    let child = crate::process::background_command(python()?)
        .args(["-I", "-B"])
        .arg(dir.join("bridge.py"))
        .arg("--input")
        .arg(path)
        .arg("--output")
        .arg(&output)
        .arg("--request")
        .arg(dir.join("request.json"))
        .env("PXR_WORK_THREAD_LIMIT", "4")
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .map_err(|e| format!("Cannot start OpenUSD: {e}"))?;
    let mut process = SdkProcess(child);
    let child = &mut process.0;
    let mut preview_ready = false;
    loop {
        if !preview_ready
            && output.join("Geometry.json").exists()
            && let Some(preview) = preview
        {
            let geometry = match load_snapshot(&output, "Geometry.json", true) {
                Ok(geometry) => geometry,
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error);
                }
            };
            first_geometry_ms = Some(started.elapsed().as_secs_f64() * 1000.);
            *preview.lock().unwrap() = Some(geometry);
            preview_ready = true;
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("USD import cancelled".into());
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            if !status.success() {
                let log = fs::read_to_string(dir.join("errors.log")).unwrap_or_default();
                let detail = log
                    .lines()
                    .rev()
                    .find(|line| {
                        let line = line.trim();
                        !line.is_empty() && !line.starts_with('#')
                    })
                    .unwrap_or("OpenUSD worker exited without an error message");
                return Err(format!(
                    "USD import failed ({status}): {}\n\n{log}",
                    detail.trim()
                ));
            }
            break;
        }
        if let Ok(bytes) = fs::read(output.join("Progress.json"))
            && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
            && let Some(s) = v["message"].as_str()
        {
            *progress.lock().unwrap() = s.into();
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    if !preview_ready && let Some(preview) = preview {
        *preview.lock().unwrap() = Some(load_snapshot(&output, "Geometry.json", true)?);
        first_geometry_ms = Some(started.elapsed().as_secs_f64() * 1000.);
        preview_ready = true;
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("USD import cancelled".into());
    }
    *progress.lock().unwrap() = "Preparing material textures for rendering…".into();
    let mut imported = load_snapshot(&output, "Import.json", !preview_ready)?;
    if cancel.load(Ordering::Relaxed) {
        return Err("USD import cancelled".into());
    }
    if animated {
        *progress.lock().unwrap() = "Pairing Blender animation with the scene…".into();
        attach_blender_animation(&animation, &mut imported.doc);
    }
    if let Some(usd) = &mut imported.doc.usd {
        usd["timings"]["workerReadyMs"] = json!(started.elapsed().as_secs_f64() * 1000.);
        if let Some(ms) = first_geometry_ms {
            usd["timings"]["firstGeometryMs"] = json!(ms);
        }
    }
    Ok(imported)
}
/// Attach Blender's baked animation. Failure leaves a static scene and a note
/// in the USD report rather than failing the import.
fn attach_blender_animation(path: &Path, doc: &mut Document) {
    let frame = fs::read(path.with_extension("json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|info| info["frame"].as_f64());
    let notes = fs::read(path)
        .map_err(|e| e.to_string())
        .and_then(|data| crate::fbx::animation::attach_by_material_name(data, doc, frame))
        .unwrap_or_else(|error| vec![format!("Blender animation was not imported: {error}")]);
    if let Some(usd) = &mut doc.usd {
        if !usd["diagnostics"].is_array() {
            usd["diagnostics"] = json!([]);
        }
        let diagnostics = usd["diagnostics"].as_array_mut().unwrap();
        diagnostics.extend(notes.into_iter().map(Value::from));
    }
}

pub(crate) fn load_snapshot(
    dir: &Path,
    header_name: &str,
    geometry: bool,
) -> Result<Imported, String> {
    let header: Value =
        serde_json::from_slice(&fs::read(dir.join(header_name)).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let count = header["triangleCount"]
        .as_u64()
        .ok_or("Missing USD triangle count")? as usize;
    let file = fs::File::open(dir.join("Mesh.bin")).map_err(|e| e.to_string())?;
    if file.metadata().map_err(|e| e.to_string())?.len() != count as u64 * 124 {
        return Err("Incomplete USD mesh snapshot".into());
    }
    let mut reader = BufReader::new(file);
    let mut triangles = Vec::with_capacity(if geometry { count } else { 0 });
    for _ in 0..if geometry { count } else { 0 } {
        let mut bytes = [0u8; 124];
        reader.read_exact(&mut bytes).map_err(|e| e.to_string())?;
        let f: [f32; 30] = std::array::from_fn(|i| {
            f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
        });
        triangles.push(Triangle {
            positions: std::array::from_fn(|i| std::array::from_fn(|j| f[i * 3 + j])),
            normals: std::array::from_fn(|i| std::array::from_fn(|j| f[9 + i * 3 + j])),
            uv: std::array::from_fn(|i| [f[18 + i * 2], f[19 + i * 2]]),
            colors: None,
            uv1: Some(std::array::from_fn(|i| [f[24 + i * 2], f[25 + i * 2]])),
            material: u32::from_le_bytes(bytes[120..124].try_into().unwrap()) as usize,
        });
    }
    let doc = Document {
        framing_bounds: None,
        appended_models: Vec::new(),
        format_version: 1,
        name: header["name"].as_str().unwrap_or("USD scene").into(),
        materials: serde_json::from_value(header["materials"].clone())
            .map_err(|e| e.to_string())?,
        triangles,
        environment: if header_name == "Geometry.json" {
            None
        } else {
            EnvironmentFile::load(dir)?
        },
        usd: Some(header["usd"].clone()),
        animations: Vec::new(),
        turntable: None,
        usd_source: if header_name == "Geometry.json" {
            None
        } else {
            fs::read(dir.join("Source.usdz")).ok().map(Arc::new)
        },
        rebuilt: Vec::new(),
    };
    if geometry {
        doc.validate()?;
    }
    let assets = SceneAssets::new(&doc);
    Ok(Imported {
        materials_only: !geometry,
        doc,
        settings: header.get("settings").cloned().unwrap_or(json!({})),
        assets,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn newest_installed_blender_is_preferred() {
        let found = newest_first(vec![
            ("Blender 4.4".into(), PathBuf::from("a")),
            ("Blender 5.2".into(), PathBuf::from("b")),
            ("Blender 4.10".into(), PathBuf::from("c")),
            ("Blender".into(), PathBuf::from("d")),
        ]);
        assert_eq!(found, ["b", "c", "a", "d"].map(PathBuf::from));
    }
    #[test]
    fn bundled_python_follows_relocated_application() {
        let stage = tempfile::tempdir().unwrap();
        let directory = stage.path().join("Installed App With Spaces");
        let executable = directory.join("Beaver3D.exe");
        assert!(bundled_python(&executable).is_none());
        let runtime = directory.join("runtime/python/python.exe");
        fs::create_dir_all(runtime.parent().unwrap()).unwrap();
        fs::write(&runtime, []).unwrap();
        assert_eq!(bundled_python(&executable), Some(runtime));
    }

    #[test]
    fn bundled_python_keeps_macos_bundle_layout() {
        let stage = tempfile::tempdir().unwrap();
        let executable = stage.path().join("Contents/MacOS/Beaver3D");
        fs::create_dir_all(executable.parent().unwrap()).unwrap();
        let runtime = stage
            .path()
            .join("Contents/Resources/OpenUSD/python/bin/python3");
        fs::create_dir_all(runtime.parent().unwrap()).unwrap();
        fs::write(&runtime, []).unwrap();
        assert_eq!(
            bundled_python(&executable).unwrap().canonicalize().unwrap(),
            runtime.canonicalize().unwrap()
        );
    }

    #[test]
    fn steam_library_locations() {
        let paths = steam_library_paths(
            r#""libraryfolders"
{
    "path" "/Volumes/Games/Steam Library"
    "label" "Games"
    "path" "D:\\SteamLibrary"
}"#,
        );
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/Volumes/Games/Steam Library"),
                PathBuf::from(r"D:\SteamLibrary")
            ]
        );
    }

    #[test]
    #[ignore = "requires Blender and BEAVER_TEST_BLEND fixture"]
    fn blender_import_retains_geometry_textures_and_source() {
        let path =
            PathBuf::from(std::env::var_os("BEAVER_TEST_BLEND").expect("set BEAVER_TEST_BLEND"));
        let imported = import_request(
            &path,
            None,
            &json!({}),
            &AtomicBool::new(false),
            &Mutex::new(String::new()),
        )
        .unwrap();
        assert!(!imported.doc.triangles.is_empty());
        assert!(imported.doc.materials.iter().any(|m| {
            m["inputs"]["base_color"]["texture"]["data"]
                .as_str()
                .is_some_and(|data| !data.is_empty())
        }));
        assert!(imported.doc.usd_source.is_some());
    }

    #[test]
    #[ignore = "requires Blender and the OpenUSD runtime"]
    fn blender_animation_imports_as_a_timeline_track() {
        let folder = tempfile::tempdir().unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/blend_animation_fixture.py");
        let status = crate::process::background_command(blender())
            .args([
                "--background",
                "--factory-startup",
                "--python-exit-code",
                "1",
            ])
            .arg("--python")
            .arg(&script)
            .arg("--")
            .arg(folder.path())
            .status()
            .expect("set BEAVER_BLENDER to a Blender executable");
        assert!(status.success());
        let import = |name: &str| {
            import_request(
                &folder.path().join(name),
                None,
                &json!({}),
                &AtomicBool::new(false),
                &Mutex::new(String::new()),
            )
            .unwrap()
            .doc
        };
        assert!(import("Static.blend").animations.is_empty());

        let mut scene = import("Animated.blend");
        let notes = scene.usd.as_ref().unwrap()["diagnostics"].to_string();
        assert!(!notes.contains("Blender animation"), "{notes}");
        assert_eq!(scene.animations.len(), 1);
        let clip = &scene.animations[0];
        assert_eq!(clip.fps, 24.);
        assert_eq!((clip.takes[0].start, clip.takes[0].end), (1., 48.));
        assert_eq!(clip.frame, 12., "opens at the frame the scene was saved at");
        let slot = |name: &str| {
            scene
                .materials
                .iter()
                .position(|m| m["name"] == name)
                .unwrap_or_else(|| panic!("missing material {name}"))
        };
        let [red, blue, skin, flag, clay] =
            ["Paint_Red_1", "Paint_Red", "Skin", "BeaverDefault", "Clay"].map(slot);
        // Render-level subdivision applies, and the render-hidden helper is absent.
        let clay_triangles = scene.triangles.iter().filter(|t| t.material == clay);
        assert_eq!(clay_triangles.count(), 6 * 16 * 2);
        let bounds = |doc: &Document, slot: usize| {
            let mut b = ([f32::MAX; 3], [f32::MIN; 3]);
            for p in doc
                .triangles
                .iter()
                .filter(|t| t.material == slot)
                .flat_map(|t| t.positions)
            {
                for (i, value) in p.into_iter().enumerate() {
                    b.0[i] = b.0[i].min(value);
                    b.1[i] = b.1[i].max(value);
                }
            }
            b
        };
        scene.evaluate_fbx_frame(0, 0, 1.).unwrap();
        let first = [red, blue, skin, flag].map(|s| bounds(&scene, s));
        scene.evaluate_fbx_frame(0, 0, 48.).unwrap();
        let last = [red, blue, skin, flag].map(|s| bounds(&scene, s));
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        // Blender (x, y, z) arrives as (x, z, -y). The mover and its
        // constraint-driven follower slide 3 m along X.
        assert!(near(last[0].0[0] - first[0].0[0], 3.), "{first:?} {last:?}");
        assert!(near(last[0].1[0] - first[0].1[0], 3.));
        assert_eq!(first[1], last[1], "unanimated meshes stay put");
        // The skinned 1 m limb bends from upright to lying along Blender -Y.
        assert!(near(first[2].1[1] - first[2].0[1], 1.), "{:?}", first[2]);
        assert!(near(last[2].1[1] - last[2].0[1], 0.2), "{:?}", last[2]);
        // The shape key moves the flag's top edge 1 m along Blender +Y.
        assert!(
            near(last[3].0[2] - first[3].0[2], -1.),
            "{:?} {:?}",
            first[3],
            last[3]
        );
    }

    #[test]
    #[ignore = "requires Painter with no open project and BEAVER_TEST_SPP"]
    fn painter_import_retains_textures_through_save_and_reload() {
        let path = PathBuf::from(std::env::var_os("BEAVER_TEST_SPP").expect("set BEAVER_TEST_SPP"));
        let scene = import_request(
            &path,
            None,
            &json!({}),
            &AtomicBool::new(false),
            &Mutex::new(String::new()),
        )
        .unwrap();
        assert!(!scene.doc.triangles.is_empty());
        assert!(scene.doc.materials.iter().any(|m| {
            m["inputs"]["base_color"]["texture"]["data"]
                .as_str()
                .is_some_and(|data| !data.is_empty())
        }));
        assert!(scene.doc.usd_source.is_some());
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("Painter.beaver");
        scene.doc.save(&project, &scene.settings).unwrap();
        let (loaded, _) = Document::load(&project).unwrap();
        assert_eq!(loaded.materials, scene.doc.materials);
        assert_eq!(loaded.triangles.len(), scene.doc.triangles.len());
        let reload = import_request(
            Path::new("Source.usdz"),
            loaded.usd_source,
            &json!({}),
            &AtomicBool::new(false),
            &Mutex::new(String::new()),
        )
        .unwrap();
        assert_eq!(reload.doc.triangles.len(), scene.doc.triangles.len());
    }

    #[test]
    fn openpbr_graph_worker_renders_and_survives_source_reload() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/OpenPBRStudy/OpenPBRStudy.usda");
        let scene = import_request(
            &path,
            None,
            &json!({}),
            &AtomicBool::new(false),
            &Mutex::new(String::new()),
        )
        .unwrap();
        assert_eq!(scene.doc.triangles.len(), 3840);
        assert!(
            scene.assets.warnings.is_empty(),
            "{:?}",
            scene.assets.warnings
        );
        assert!(
            scene.doc.usd.as_ref().unwrap()["diagnostics"]
                .as_array()
                .unwrap()
                .is_empty(),
            "{}",
            scene.doc.usd.as_ref().unwrap()["diagnostics"]
        );
        let painted = scene
            .doc
            .materials
            .iter()
            .position(|m| m["name"] == "GraphPaint")
            .unwrap();
        assert!(scene.assets.materials[painted].get("base_color").is_some());
        let emitter = scene
            .doc
            .materials
            .iter()
            .position(|m| m["name"] == "TextureEmission")
            .unwrap();
        assert!(
            scene.assets.materials[emitter]
                .get("emission_color")
                .is_some()
        );
        let options = crate::viewport::RenderOptions {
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
            fill: 0.35,
            ambient: 1.,
            light_angle: 0.8,
            background: [0.05; 3],
            transparent: false,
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
        };
        let camera = crate::viewport::Camera {
            yaw: 0.15,
            pitch: 0.15,
            roll: 0.,
            distance: 1.5,
            ..Default::default()
        };
        let image = crate::viewport::render(&scene.doc, &camera, 800, 300, &options, &scene.assets);
        let bytes: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
        image::save_buffer(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("target/usd-openpbr.png"),
            &bytes,
            800,
            300,
            image::ColorType::Rgba8,
        )
        .unwrap();
        let mut changed = scene.doc.clone();
        changed.materials[emitter]["inputs"]["emission_luminance"] = json!({"value":[0,0,0]});
        let dark = crate::viewport::render(&changed, &camera, 800, 300, &options, &scene.assets);
        assert!(
            image
                .pixels
                .iter()
                .zip(dark.pixels)
                .filter(|(a, b)| **a != *b)
                .count()
                > 1000
        );
        let reload = import_request(
            Path::new("Source.usdz"),
            scene.doc.usd_source.clone(),
            &json!({}),
            &AtomicBool::new(false),
            &Mutex::new(String::new()),
        )
        .unwrap();
        assert_eq!(reload.doc.materials, scene.doc.materials);
    }

    #[test]
    fn progressive_job_sends_geometry_once_then_materials_without_copying_mesh() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/OpenPBRStudy/OpenPBRStudy.usda");
        let job = Job::start(path, json!({}));
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let complete = loop {
            if let Some(result) = job.take() {
                break result.unwrap();
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        };
        let preview = job.take_preview().unwrap();
        assert!(job.take_preview().is_none());
        assert!(!preview.materials_only);
        assert_eq!(preview.doc.triangles.len(), 3840);
        assert!(preview.doc.usd_source.is_none());
        assert!(
            preview
                .assets
                .materials
                .iter()
                .all(|m| m.get("base_color").is_none())
        );
        assert!(complete.materials_only);
        assert!(complete.doc.triangles.is_empty());
        assert!(complete.doc.usd_source.is_some());
        assert_eq!(complete.doc.materials.len(), preview.doc.materials.len());
        assert!(
            complete.doc.usd.as_ref().unwrap()["timings"]["firstGeometryMs"]
                .as_f64()
                .unwrap()
                <= complete.doc.usd.as_ref().unwrap()["timings"]["workerReadyMs"]
                    .as_f64()
                    .unwrap()
        );
    }
    #[test]
    fn cancelled_sdk_job_cannot_publish_a_completed_scene() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/OpenPBRStudy/OpenPBRStudy.usda");
        let job = Job::start(path, json!({}));
        job.cancel();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(result) = job.take() {
                assert!(result.is_err());
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn assert_painted_sequence_stable(frames: &[eframe::egui::ColorImage]) {
        assert_eq!(
            frames.first(),
            frames.last(),
            "Revisiting a frame changed its render"
        );
        for pair in frames[..frames.len() - 1].windows(2) {
            let difference: u64 = pair[0]
                .pixels
                .iter()
                .zip(&pair[1].pixels)
                .map(|(a, b)| {
                    u64::from(a.r().abs_diff(b.r()))
                        + u64::from(a.g().abs_diff(b.g()))
                        + u64::from(a.b().abs_diff(b.b()))
                })
                .sum();
            let mean = difference as f64 / (3 * pair[0].pixels.len()) as f64;
            assert!(
                mean > 0.05 && mean < 12.,
                "Adjacent frame mean RGB difference: {mean}"
            );
        }
    }

    #[test]
    fn studio_robot_openusd_import() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../TestAssets/StudioRobot/StudioRobot.usdc");
        let scene = import_request(
            &path,
            None,
            &json!({}),
            &AtomicBool::new(false),
            &Mutex::new(String::new()),
        )
        .unwrap();
        assert_eq!(scene.doc.triangles.len(), 58734);
        assert_eq!(scene.doc.materials.len(), 7);
        assert!(scene.doc.usd_source.is_some());
        let mut options = crate::viewport::RenderOptions {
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
            fill: 0.35,
            ambient: 1.,
            light_angle: 0.8,
            background: [0.055, 0.065, 0.08],
            transparent: false,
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
        };
        let camera = crate::viewport::Camera::default();
        let render = |camera: &crate::viewport::Camera,
                      options: &crate::viewport::RenderOptions| {
            crate::viewport::render(&scene.doc, camera, 512, 512, options, &scene.assets)
        };
        let image = render(&camera, &options);
        assert!(image.pixels.iter().any(|p| p.r() > 90));
        let bytes: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
        image::save_buffer(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("target/usd-robot.png"),
            &bytes,
            512,
            512,
            image::ColorType::Rgba8,
        )
        .unwrap();

        options.shader = crate::shader_presets::ShaderPreset::PaintedCinema;
        options.shadow_softness = 0.12;
        options.rim = 0.45;
        let painted = render(&camera, &options);
        assert_ne!(painted, image);
        let orbit = crate::viewport::Camera {
            yaw: camera.yaw + 0.45,
            ..camera
        };
        assert_ne!(painted, render(&orbit, &options));
        options.light_angle += 1.4;
        assert_ne!(painted, render(&camera, &options));
        let preview = |doc: &Document,
                       camera: &crate::viewport::Camera,
                       options: &crate::viewport::RenderOptions,
                       assets: &SceneAssets| {
            crate::viewport::render(doc, camera, 144, 144, options, assets)
        };
        let offsets = [0., 0.035, 0.07, 0.105, 0.14, 0.];
        let orbit_frames: Vec<_> = (0..48)
            .map(|step| step as f32 * std::f32::consts::TAU / 48.)
            .chain(std::iter::once(0.))
            .map(|offset| {
                let camera = crate::viewport::Camera {
                    yaw: camera.yaw + offset,
                    ..camera
                };
                preview(&scene.doc, &camera, &options, &scene.assets)
            })
            .collect();
        assert_painted_sequence_stable(&orbit_frames);
        let light_frames: Vec<_> = offsets
            .into_iter()
            .map(|offset| {
                let mut options = options.clone();
                options.light_angle += offset * 2.;
                preview(&scene.doc, &camera, &options, &scene.assets)
            })
            .collect();
        assert_painted_sequence_stable(&light_frames);

        let stage_folder = tempfile::tempdir().unwrap();
        let stage = stage_folder.path().join("PaintedMotion.usda");
        fs::write(
            &stage,
            r#"#usda 1.0
(
    startTimeCode = 0
    endTimeCode = 8
    upAxis = "Y"
)
def Xform "Animated" {
    double xformOp:rotateY.timeSamples = {0: 0, 8: 24}
    uniform token[] xformOpOrder = ["xformOp:rotateY"]
    def Mesh "PaintedBox" {
        point3f[] points = [(-1,-0.7,-0.5),(1,-0.7,-0.5),(1,0.7,-0.5),(-1,0.7,-0.5),
                            (-1,-0.7,0.5),(1,-0.7,0.5),(1,0.7,0.5),(-1,0.7,0.5)]
        int[] faceVertexCounts = [4,4,4,4,4,4]
        int[] faceVertexIndices = [3,2,1,0,4,5,6,7,0,1,5,4,7,6,2,3,0,4,7,3,5,1,2,6]
        uniform token subdivisionScheme = "none"
    }
}
"#,
        )
        .unwrap();
        let animated_frames: Vec<_> = [0, 2, 4, 6, 8, 0]
            .into_iter()
            .map(|time| {
                let frame = import_request(
                    &stage,
                    None,
                    &json!({"time": time}),
                    &AtomicBool::new(false),
                    &Mutex::new(String::new()),
                )
                .unwrap();
                assert_eq!(
                    frame.doc.usd.as_ref().unwrap()["time"].as_f64(),
                    Some(time as f64)
                );
                preview(&frame.doc, &camera, &options, &frame.assets)
            })
            .collect();
        assert_painted_sequence_stable(&animated_frames);

        let bytes: Vec<_> = painted.pixels.iter().flat_map(|p| p.to_array()).collect();
        image::save_buffer(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("target/painted-cinema-robot.png"),
            &bytes,
            512,
            512,
            image::ColorType::Rgba8,
        )
        .unwrap();

        assert!(
            scene.assets.warnings.is_empty(),
            "{:?}",
            scene.assets.warnings
        );
        let target = tempfile::tempdir().unwrap();
        let package = target.path().join("Robot.beaver");
        scene.doc.save(&package, &scene.settings).unwrap();
        let (restored, _) = Document::load(&package).unwrap();
        assert_eq!(restored.usd_source, scene.doc.usd_source);
        assert_eq!(restored.usd, scene.doc.usd);
    }
}
