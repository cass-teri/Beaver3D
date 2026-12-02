//! Send models to ZBrush through GoZ, as other GoZ applications do.
//!
//! Each model becomes a GoZ file in ZBrush's shared `GoZProjects/Default`
//! folder; a model that came from ZBrush rewrites the file it came from, so
//! ZBrush updates that SubTool. The files are listed in
//! `GoZBrush/GoZ_ObjectList.txt` and `GoZBrushFromApp` asks ZBrush to load
//! them. When a SubTool's topology is unchanged only its vertex positions are
//! rewritten, which keeps its subdivision levels, masks and creases in ZBrush.
use super::mesh::ModelMesh;
use crate::goz;
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};

const APPLICATION: &str = "Beaver3D";

/// ZBrush's shared GoZ folder: `%PUBLIC%\Pixologic` or `/Users/Shared/Pixologic`.
pub(crate) fn shared_folder() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        let public = std::env::var_os("PUBLIC")
            .map_or_else(|| PathBuf::from(r"C:\Users\Public"), PathBuf::from);
        Some(public.join("Pixologic"))
    } else if cfg!(target_os = "macos") {
        Some(PathBuf::from("/Users/Shared/Pixologic"))
    } else {
        None
    }
}

fn launcher(root: &Path) -> PathBuf {
    let folder = root.join("GoZBrush");
    if cfg!(target_os = "macos") {
        folder.join("GoZBrushFromApp.app")
    } else {
        folder.join("GoZBrushFromApp.exe")
    }
}

/// Check that GoZ is set up before writing anything.
pub(crate) fn check_setup(root: &Path) -> Result<(), String> {
    if !root.join("GoZBrush").is_dir() {
        return Err(format!(
            "ZBrush's GoZ folder was not found at {}. Start ZBrush and use GoZ once to set it up.",
            root.display()
        ));
    }
    let launcher = launcher(root);
    if !launcher.exists() {
        return Err(format!(
            "{} is missing. In ZBrush, choose Preferences > GoZ > Force Reinstall, then send again.",
            launcher.display()
        ));
    }
    // GoZDLL's GetGoZAppIOPrefs aborts on an invalid application index, before
    // it even reads the mesh. A launcher alone is not a complete GoZ setup.
    let app = root.join("GoZApps").join(APPLICATION);
    let info = fs::read_to_string(app.join("GoZ_Info.txt")).unwrap_or_default();
    let pref = |key: &str| {
        info.lines().find_map(|line| {
            let (name, value) = line.split_once('=')?;
            (name.trim() == key).then(|| value.trim().trim_matches('"'))
        })
    };
    if pref("NAME") != Some(APPLICATION)
        || pref("EXTENSION") != Some(".GoZ")
        || pref("EDIT_COMMAND")
            .filter(|command| !command.is_empty())
            .is_none_or(|command| !app.join(command).is_file())
    {
        return Err("Beaver3D's GoZ entry is not installed or is incomplete. Run python rust/tools/install_goz.py --install, then restart ZBrush before sending. This prevents ZBrush crashing on an unregistered GoZ application.".into());
    }
    Ok(())
}

pub(crate) struct Outgoing {
    pub(crate) mesh: ModelMesh,
    /// The GoZ file the model was imported from or last sent to.
    pub(crate) source: Option<PathBuf>,
    /// PolyGroup of each model slot.
    pub(crate) groups: Vec<u16>,
}

pub(crate) struct Sent {
    pub(crate) model: u64,
    /// Canonical path, as GoZ imports record their sources.
    pub(crate) path: PathBuf,
    /// Only vertex positions changed; ZBrush keeps the SubTool's history.
    pub(crate) in_place: bool,
}

/// A file name ZBrush accepts for a new SubTool.
fn file_stem(name: &str) -> String {
    let stem: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    let stem = stem.trim_matches('_');
    if stem.is_empty() {
        "Beaver3D_Model".into()
    } else {
        stem.into()
    }
}

/// Paths ZBrush reads without Windows' verbatim `\\?\` prefix.
fn plain(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.into()
    } else {
        text.into_owned()
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let directory = path.parent().ok_or("GoZ path has no folder")?;
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(|e| e.to_string())?;
    file.write_all(bytes).map_err(|e| e.to_string())?;
    file.persist(path)
        .map_err(|e| format!("Could not write {}: {}", path.display(), e.error))?;
    Ok(())
}

/// Write the models' GoZ files and the object list under `root`. Does not
/// start ZBrush; see [`notify`].
pub(crate) fn write_transfer(
    models: Vec<Outgoing>,
    root: &Path,
    progress: &Mutex<String>,
) -> Result<Vec<Sent>, String> {
    let project = root.join("GoZProjects").join("Default");
    fs::create_dir_all(&project).map_err(|e| format!("{}: {e}", project.display()))?;
    let linked = |source: &Option<PathBuf>| {
        source
            .as_ref()
            .filter(|path| path.parent().is_some_and(Path::is_dir))
            .cloned()
    };
    // Sources keep their layout; new SubTools follow the first readable one.
    let mut sources = Vec::new();
    for model in &models {
        let parsed = linked(&model.source).and_then(|path| {
            let data = fs::read(&path).ok()?;
            let flags = goz::parse(&path, &data, false).ok()?.flags;
            Some((data, flags))
        });
        sources.push(parsed);
    }
    let default_flags = sources
        .iter()
        .flatten()
        .map(|(_, flags)| *flags)
        .next()
        .unwrap_or(0);
    let mut reserved: HashSet<String> = models
        .iter()
        .filter_map(|model| linked(&model.source))
        .filter_map(|path| Some(path.file_name()?.to_string_lossy().to_lowercase()))
        .collect();
    let count = models.len();
    let mut sent = Vec::with_capacity(count);
    for (index, (model, source)) in models.into_iter().zip(sources).enumerate() {
        *progress.lock().unwrap() = format!(
            "Writing {} for ZBrush ({}/{count})…",
            model.mesh.model.name,
            index + 1
        );
        let path = match linked(&model.source) {
            Some(path) => path,
            None => {
                let stem = file_stem(&model.mesh.model.name);
                let mut suffix = 1;
                loop {
                    let name = if suffix == 1 {
                        format!("{stem}.GoZ")
                    } else {
                        format!("{stem}_{suffix}.GoZ")
                    };
                    let candidate = project.join(&name);
                    if !candidate.exists() && reserved.insert(name.to_lowercase()) {
                        break candidate;
                    }
                    suffix += 1;
                }
            }
        };
        let mut in_place = None;
        if let Some((data, _)) = &source
            && !model.mesh.triangles.is_empty()
        {
            in_place = goz::with_positions(&path, data, &model.mesh.triangles)?;
        }
        let updated = in_place.is_some();
        let bytes = in_place.unwrap_or_else(|| {
            let name = path.file_stem().map_or_else(
                || file_stem(&model.mesh.model.name),
                |s| s.to_string_lossy().into(),
            );
            let flags = source.as_ref().map_or(default_flags, |(_, flags)| *flags);
            goz::encode(&name, &model.mesh.mesh, &model.groups, flags)
        });
        write_atomic(&path, &bytes)?;
        sent.push(Sent {
            model: model.mesh.model.id,
            path: fs::canonicalize(&path).unwrap_or(path),
            in_place: updated,
        });
    }
    // ZBrush lists each object without its extension, one per line.
    let newline = if cfg!(windows) { "\r\n" } else { "\n" };
    let list: String = sent
        .iter()
        .map(|sent| plain(&sent.path.with_extension("")) + newline)
        .collect();
    write_atomic(
        &root.join("GoZBrush").join("GoZ_ObjectList.txt"),
        list.as_bytes(),
    )?;
    // The SDK requires the sending app to select itself. An absent/stale
    // selection gives ZBrush an invalid index; another app selects its flips.
    write_atomic(
        &root.join("GoZBrush").join("GoZ_Application.txt"),
        format!("{APPLICATION}\n").as_bytes(),
    )?;
    Ok(sent)
}

/// Ask ZBrush to load the object list, starting ZBrush if needed.
pub(crate) fn notify(root: &Path) -> Result<(), String> {
    check_setup(root)?;
    let launcher = launcher(root);
    let mut command = if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("/usr/bin/open");
        command.arg(&launcher);
        command
    } else {
        crate::process::background_command(&launcher)
    };
    command
        .current_dir(launcher.parent().unwrap_or(root))
        .spawn()
        .map(drop)
        .map_err(|e| format!("Could not start {}: {e}", launcher.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{document::*, models, send::mesh::model_meshes};

    fn root() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join("GoZBrush")).unwrap();
        temp
    }

    fn outgoing(doc: &Document, source: Option<PathBuf>) -> Vec<Outgoing> {
        let ids: Vec<u64> = models::all(doc).iter().map(|m| m.id).collect();
        model_meshes(doc, &ids)
            .into_iter()
            .map(|mesh| Outgoing {
                groups: (0..mesh.slots.len() as u16).map(|g| g + 1).collect(),
                mesh,
                source: source.clone(),
            })
            .collect()
    }

    #[test]
    fn new_models_round_trip_as_quads_with_uvs_groups_and_paint() {
        let temp = root();
        let mut doc = Document::obj(
            "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nv 2 0 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nvt 0.5 0\n\
             f 1/1 2/2 3/3 4/4\nf 2/2 5/5 3/3\n",
            "Clay figure".into(),
        )
        .unwrap();
        for triangle in &mut doc.triangles {
            triangle.colors = Some([0x336699; 3]);
        }
        models::ensure(&mut doc);
        let sent = write_transfer(
            outgoing(&doc, None),
            temp.path(),
            &Mutex::new(String::new()),
        )
        .unwrap();
        assert_eq!(sent.len(), 1);
        assert!(!sent[0].in_place);
        assert_eq!(
            sent[0].path.file_name().unwrap().to_string_lossy(),
            "Clay_figure.GoZ"
        );
        let data = fs::read(&sent[0].path).unwrap();
        let blocks = goz::blocks(&data).unwrap();
        assert_eq!(blocks[&20001].count, 2, "one quad and one triangle");
        let back = goz::parse(&sent[0].path, &data, false).unwrap().document;
        assert_eq!(back.name, "Clay_figure");
        assert_eq!(back.triangles.len(), 3);
        for (a, b) in back.triangles.iter().zip(&doc.triangles) {
            assert_eq!(a.positions, b.positions);
            assert_eq!(a.uv, b.uv);
            assert_eq!(a.colors, Some([0x336699; 3]));
        }
        assert_eq!(back.materials[0]["name"], "Clay_figure / PolyGroup 1");
        let list = fs::read_to_string(temp.path().join("GoZBrush/GoZ_ObjectList.txt")).unwrap();
        let listed = goz::object_paths(&temp.path().join("GoZBrush/GoZ_ObjectList.txt")).unwrap();
        assert_eq!(list.lines().count(), 1);
        assert_eq!(
            fs::read_to_string(temp.path().join("GoZBrush/GoZ_Application.txt")).unwrap(),
            "Beaver3D\n"
        );
        assert_eq!(fs::canonicalize(&listed[0]).unwrap(), sent[0].path);
        // A second model of the same name does not replace the first file.
        let again = write_transfer(
            outgoing(&doc, None),
            temp.path(),
            &Mutex::new(String::new()),
        )
        .unwrap();
        assert!(again[0].path.ends_with("Clay_figure_2.GoZ"));
    }

    #[test]
    fn moved_subtool_rewrites_only_positions_and_keeps_other_blocks() {
        let temp = root();
        let folder = temp.path().join("GoZProjects/Default");
        fs::create_dir_all(&folder).unwrap();
        let source = folder.join("Quad.GoZ");
        fs::write(&source, crate::goz::tests::quad()).unwrap();
        let mut app = crate::model_editor::tests::app();
        app.open_scene(source.clone(), false);
        app.finish_local_import();
        let id = models::all(&app.doc)[0].id;
        let position = models::all(&app.doc)[0].position();
        models::set_position(&mut app.doc, id, add(position, [0., 2., 0.])).unwrap();
        let linked = PathBuf::from(app.doc.materials[0]["beaverGoZSource"].as_str().unwrap());
        let before = fs::read(&source).unwrap();
        let sent = write_transfer(
            outgoing(&app.doc, Some(linked.clone())),
            temp.path(),
            &Mutex::new(String::new()),
        )
        .unwrap();
        assert!(sent[0].in_place);
        assert_eq!(sent[0].path, linked);
        let after = fs::read(&source).unwrap();
        assert_eq!(after.len(), before.len());
        let points = goz::blocks(&before).unwrap()[&10001];
        let range = points.offset..points.offset + points.data.len();
        assert_ne!(after[range.clone()], before[range.clone()]);
        assert_eq!(after[..range.start], before[..range.start]);
        assert_eq!(after[range.end..], before[range.end..]);
        let back = goz::parse(&source, &after, false).unwrap().document;
        assert_eq!(back.triangles[0].positions[0][1], 2.);

        // Changed topology replaces the SubTool with the new mesh.
        app.doc.triangles.truncate(1);
        let sent = write_transfer(
            outgoing(&app.doc, Some(linked)),
            temp.path(),
            &Mutex::new(String::new()),
        )
        .unwrap();
        assert!(!sent[0].in_place);
        let rewritten = fs::read(&source).unwrap();
        let back = goz::parse(&source, &rewritten, false).unwrap();
        assert_eq!(back.document.triangles.len(), 1);
        assert_eq!(back.flags, 1024, "keeps the source's UV layout");
        assert_eq!(back.document.triangles[0].uv, app.doc.triangles[0].uv);
    }

    #[test]
    fn stems_and_verbatim_paths_suit_zbrush() {
        assert_eq!(file_stem("Body / Head (v2)"), "Body___Head__v2");
        assert_eq!(file_stem("…"), "Beaver3D_Model");
        assert_eq!(
            plain(Path::new(r"\\?\C:\Users\Public\x")),
            r"C:\Users\Public\x"
        );
        assert_eq!(plain(Path::new(r"\\?\UNC\host\share\x")), r"\\host\share\x");
        let temp = tempfile::tempdir().unwrap();
        assert!(check_setup(temp.path()).is_err());
    }

    #[test]
    fn missing_or_broken_application_is_rejected_before_launching_zbrush() {
        let temp = root();
        let launcher = launcher(temp.path());
        if cfg!(target_os = "macos") {
            fs::create_dir_all(&launcher).unwrap();
        } else {
            fs::write(&launcher, b"not an executable").unwrap();
        }
        assert!(check_setup(temp.path()).unwrap_err().contains("GoZ entry"));
        assert!(notify(temp.path()).unwrap_err().contains("GoZ entry"));
        let app = temp.path().join("GoZApps/Beaver3D");
        fs::create_dir_all(&app).unwrap();
        fs::write(
            app.join("GoZ_Info.txt"),
            "NAME = \"Beaver3D\"\nEXTENSION = \".GoZ\"\nEDIT_COMMAND = \"Receive.bat\"\n",
        )
        .unwrap();
        assert!(check_setup(temp.path()).is_err());
        fs::write(app.join("Receive.bat"), b"receiver").unwrap();
        assert!(check_setup(temp.path()).is_ok());
    }
}
