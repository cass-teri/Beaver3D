//! The bundled macOS helper reads native archives in a temporary directory.
use crate::document::Document;
use serde_json::Value;
use std::{fs, path::Path};

fn run(project: &Path, camera_only: bool) -> Result<tempfile::TempDir, String> {
    let helper = std::env::var_os("BEAVER_LEGACY_ARCHIVE")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .map(|path| path.with_file_name("beaver-legacy-archive"))
        })
        .filter(|path| path.is_file())
        .ok_or("Open this SceneKit project with the packaged Beaver3D macOS app to convert it.")?;
    let stage = tempfile::tempdir().map_err(|error| error.to_string())?;
    let mut command = std::process::Command::new(helper);
    command.arg(project).arg(stage.path());
    if camera_only {
        command.arg("--camera-only");
    }
    let output = command.output().map_err(|error| error.to_string())?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "SceneKit conversion failed: {}",
            message.lines().next().unwrap_or_default()
        ));
    }
    Ok(stage)
}

fn read_camera(stage: &Path) -> Result<Option<Value>, String> {
    let path = stage.join("Camera.json");
    if path.is_file() {
        let bytes = fs::read(path).map_err(|error| error.to_string())?;
        serde_json::from_slice(&bytes).map_err(|error| error.to_string())
    } else {
        Ok(None)
    }
}

pub(crate) fn read_project_camera(project: &Path) -> Result<Option<Value>, String> {
    let stage = run(project, true)?;
    read_camera(stage.path())
}

pub(crate) fn convert(project: &Path) -> Result<(Document, Option<Value>), String> {
    let stage = run(project, false)?;
    let bytes =
        fs::read(stage.path().join("Asset.mesh.json")).map_err(|error| error.to_string())?;
    let document = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    Ok((document, read_camera(stage.path())?))
}
