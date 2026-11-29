use crate::studio_presets::LightingPreset;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

const RECENT_LIMIT: usize = 10;
pub(crate) const IDLE_REFINEMENT: &str = "rustPathTracing";
const IDLE_REFINEMENT_PREFERENCE: &str = "refineViewportWhenIdle";

#[derive(Clone, Copy)]
pub(crate) enum RecentKind {
    Scene,
    Project,
}

#[derive(Default)]
pub(crate) struct Preferences {
    path: Option<PathBuf>,
    values: StoredPreferences,
    lighting_presets: Vec<LightingPreset>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct StoredPreferences {
    output: Map<String, Value>,
    viewport: Map<String, Value>,
    recent_scenes: Vec<PathBuf>,
    recent_projects: Vec<PathBuf>,
}

/// Beaver3D's per-user settings folder, such as `%APPDATA%\Beaver3D`.
pub(crate) fn directory() -> Option<PathBuf> {
    let base = if cfg!(target_os = "macos") {
        env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    } else if cfg!(target_os = "windows") {
        env::var_os("APPDATA").map(PathBuf::from)
    } else {
        env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
    };
    base.map(|dir| dir.join("Beaver3D"))
}

impl Preferences {
    pub(crate) fn load() -> Self {
        Self::read(directory().map(|dir| dir.join("preferences.json")))
    }

    fn read(path: Option<PathBuf>) -> Self {
        let values = path
            .as_ref()
            .and_then(|path| fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let lighting_presets = path
            .as_ref()
            .and_then(|path| {
                let library = path.with_file_name("RustLightingPresets.json");
                let bytes = fs::read(&library)
                    .or_else(|error| {
                        if error.kind() == io::ErrorKind::NotFound {
                            fs::read(path.with_file_name("LightingPresets.json"))
                        } else {
                            Err(error)
                        }
                    })
                    .ok()?;
                serde_json::from_slice(&bytes).ok()
            })
            .unwrap_or_default();
        Self {
            path,
            values,
            lighting_presets,
        }
    }

    pub(crate) fn value(&self, key: &str) -> Option<&Value> {
        self.values.viewport.get(key)
    }

    pub(crate) fn flag(&self, key: &str, default: bool) -> bool {
        self.values
            .viewport
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(default)
    }

    pub(crate) fn apply_output(&self, settings: &mut Value) {
        if let Value::Null = settings {
            *settings = Value::Object(Map::new());
        }
        if let Some(settings) = settings.as_object_mut() {
            settings.extend(self.values.output.clone());
        }
        self.apply_idle_refinement(settings);
    }

    /// User-only viewport preference. Ignore legacy scene/output values, which
    /// could have been enabled by a preset rather than by the user.
    pub(crate) fn idle_refinement(&self) -> bool {
        self.flag(IDLE_REFINEMENT_PREFERENCE, false)
    }

    pub(crate) fn set_idle_refinement(&mut self, enabled: bool) -> io::Result<()> {
        self.set(IDLE_REFINEMENT_PREFERENCE, Value::Bool(enabled))
    }

    /// Mirror the preference for settings inspection; rendering reads the
    /// preference itself, never this scene-owned copy.
    pub(crate) fn apply_idle_refinement(&self, settings: &mut Value) {
        settings[IDLE_REFINEMENT] = Value::Bool(self.idle_refinement());
    }

    pub(crate) fn set_output(&mut self, key: &str, value: Value) -> io::Result<()> {
        self.set_output_values(Map::from_iter([(key.into(), value)]))
    }

    pub(crate) fn set_output_values(&mut self, values: Map<String, Value>) -> io::Result<()> {
        self.values.output.extend(values);
        self.write()
    }

    pub(crate) fn set(&mut self, key: &str, value: Value) -> io::Result<()> {
        self.values.viewport.insert(key.into(), value);
        self.write()
    }

    pub(crate) fn recent(&self, kind: RecentKind) -> &[PathBuf] {
        match kind {
            RecentKind::Scene => &self.values.recent_scenes,
            RecentKind::Project => &self.values.recent_projects,
        }
    }

    pub(crate) fn record_recent(&mut self, kind: RecentKind, path: &Path) -> io::Result<()> {
        let path = std::path::absolute(path)?;
        if path.to_str().is_none() {
            return Ok(());
        }
        let recent = match kind {
            RecentKind::Scene => &mut self.values.recent_scenes,
            RecentKind::Project => &mut self.values.recent_projects,
        };
        if recent.first() == Some(&path) {
            return Ok(());
        }
        recent.retain(|entry| entry != &path);
        recent.insert(0, path);
        recent.truncate(RECENT_LIMIT);
        self.write()
    }

    pub(crate) fn lighting_presets(&self) -> &[LightingPreset] {
        &self.lighting_presets
    }

    pub(crate) fn add_lighting_preset(&mut self, preset: LightingPreset) -> io::Result<()> {
        self.lighting_presets.push(preset);
        if let Err(error) = self.write_lighting_presets() {
            self.lighting_presets.pop();
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn remove_lighting_preset(&mut self, index: usize) -> io::Result<()> {
        let preset = self.lighting_presets.remove(index);
        if let Err(error) = self.write_lighting_presets() {
            self.lighting_presets.insert(index, preset);
            return Err(error);
        }
        Ok(())
    }

    fn write_lighting_presets(&self) -> io::Result<()> {
        write_json(
            &self.path()?.with_file_name("RustLightingPresets.json"),
            &self.lighting_presets,
        )
    }

    fn write(&self) -> io::Result<()> {
        write_json(self.path()?, &self.values)
    }

    fn path(&self) -> io::Result<&Path> {
        self.path.as_deref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "No user configuration directory")
        })
    }
}

fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let directory = path
        .parent()
        .expect("preferences path has a parent directory");
    fs::create_dir_all(directory)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer_pretty(file.as_file_mut(), value)?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn idle_refinement_defaults_off_ignores_legacy_output_and_persists_user_choice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let mut preferences = Preferences::read(Some(path.clone()));
        preferences
            .set_output(IDLE_REFINEMENT, json!(true))
            .unwrap();
        assert!(!preferences.idle_refinement());
        for enabled in [true, false] {
            preferences.set_idle_refinement(enabled).unwrap();
            preferences = Preferences::read(Some(path.clone()));
            let mut settings = json!({"rustPathTracing": !enabled});
            preferences.apply_output(&mut settings);
            assert_eq!(preferences.idle_refinement(), enabled);
            assert_eq!(settings[IDLE_REFINEMENT], enabled);
        }
    }

    #[test]
    fn keeps_separate_bounded_recent_histories_across_launches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let mut preferences = Preferences::read(Some(path.clone()));
        let project = dir.path().join("Kitchen.beaver");
        let scene = dir.path().join("Kitchen.usdz");
        preferences
            .record_recent(RecentKind::Project, &project)
            .unwrap();
        for i in 0..RECENT_LIMIT {
            let entry = dir.path().join(format!("Scene {i}.obj"));
            preferences
                .record_recent(RecentKind::Scene, &entry)
                .unwrap();
        }
        preferences
            .record_recent(RecentKind::Scene, &scene)
            .unwrap();
        let reopened = dir.path().join("Scene 3.obj");
        preferences
            .record_recent(RecentKind::Scene, &reopened)
            .unwrap();

        let preferences = Preferences::read(Some(path));
        assert_eq!(preferences.recent(RecentKind::Project), &[project]);
        let scenes = preferences.recent(RecentKind::Scene);
        assert_eq!(scenes.len(), RECENT_LIMIT);
        assert_eq!(scenes[..2], [reopened, scene]);
        assert!(!scenes.contains(&dir.path().join("Scene 0.obj")));
    }

    #[test]
    fn restores_output_and_viewport_preferences_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Beaver3D/preferences.json");
        let mut preferences = Preferences::read(Some(path.clone()));
        assert!(preferences.flag("compositionGuides", true));
        preferences.set_output("resolution", json!(1024)).unwrap();
        preferences.set("compositionGuides", json!(false)).unwrap();
        preferences.set_output("resolution", json!(4096)).unwrap();

        let preferences = Preferences::read(Some(path));
        let mut settings = json!({"resolution": 2048, "focalLength": 50.0});
        preferences.apply_output(&mut settings);
        assert_eq!(
            settings,
            json!({"resolution": 4096, "focalLength": 50.0, "rustPathTracing": false})
        );
        assert!(!preferences.flag("compositionGuides", true));
    }
}
