//! Send models to Substance 3D Painter.
//!
//! The models are written as one OBJ whose materials are Texture Set names.
//! `tools/painter_send.py` then either reloads that mesh into the linked
//! Painter project, keeping its layers and matching Texture Sets by name, or
//! creates a new project from it. Beaver never saves Painter projects.
use super::mesh::ModelMesh;
use crate::document::*;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Where the mesh is sent.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Destination {
    /// Replace the mesh of this saved project.
    Update(PathBuf),
    New,
}

/// The Painter projects the models were imported from.
pub(crate) fn projects(doc: &Document, slots: impl IntoIterator<Item = usize>) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    for slot in slots {
        if let Some(source) = doc.materials[slot]["beaverPainterSource"].as_str() {
            let source = PathBuf::from(source);
            if !found.contains(&source) {
                found.push(source);
            }
        }
    }
    found
}

/// OBJ material names for each model slot: the Texture Set a surface was
/// imported from, otherwise its material name. Different slots never share a
/// name, so each becomes its own Texture Set.
pub(crate) fn texture_set_names(doc: &Document, meshes: &[ModelMesh]) -> Vec<Vec<String>> {
    let mut taken: HashSet<String> = HashSet::new();
    // Texture Set names of surfaces left out of the send stay reserved, so an
    // unrelated surface can never take over (and receive) their painting.
    let reserved: HashSet<&str> = doc
        .materials
        .iter()
        .filter_map(|material| material["beaverPainterTextureSet"].as_str())
        .collect();
    let mut named: HashMap<usize, String> = HashMap::new();
    // Painter's own names first, so they keep their Texture Sets.
    let order: Vec<(usize, bool)> = meshes
        .iter()
        .flat_map(|mesh| mesh.slots.iter().copied())
        .map(|slot| {
            (
                slot,
                doc.materials[slot]["beaverPainterTextureSet"].is_string(),
            )
        })
        .collect();
    for linked in [true, false] {
        for &(slot, is_linked) in order.iter().filter(|(_, l)| *l == linked) {
            if named.contains_key(&slot) {
                continue;
            }
            let material: &Value = &doc.materials[slot];
            let base = if is_linked {
                material["beaverPainterTextureSet"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            } else {
                clean(material["name"].as_str().unwrap_or("Surface"))
            };
            let mut name = base.clone();
            let mut suffix = 2;
            while (!is_linked && reserved.contains(name.as_str())) || !taken.insert(name.clone()) {
                name = format!("{base}_{suffix}");
                suffix += 1;
            }
            named.insert(slot, name);
        }
    }
    meshes
        .iter()
        .map(|mesh| mesh.slots.iter().map(|slot| named[slot].clone()).collect())
        .collect()
}

/// An OBJ identifier: no whitespace, never empty.
fn clean(name: &str) -> String {
    let name: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_whitespace() || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    if name.is_empty() {
        "Surface".into()
    } else {
        name
    }
}

/// Whether the UVs reach past the first tile, as UDIM layouts do.
pub(crate) fn uses_udims(meshes: &[ModelMesh]) -> bool {
    let mut beyond = false;
    for mesh in meshes {
        for polygon in &mesh.mesh.polygons {
            for corner in &polygon.corners[..polygon.sides as usize] {
                if corner.uv.iter().any(|&v| v < -1e-4) {
                    return false;
                }
                beyond |= corner.uv.iter().any(|&v| v > 1. + 1e-4);
            }
        }
    }
    beyond
}

/// Remove floating-point drift at UV tile edges in the hand-off only. USD
/// subdivision can put an edge at 1.0000001; Painter then rejects the face as
/// spanning tiles, even though it belongs entirely to tile 1001.
fn painter_uv(uv: [f32; 2]) -> [f32; 2] {
    uv.map(|value| {
        let edge = value.round();
        if (value - edge).abs() <= 1e-6 {
            edge
        } else {
            value
        }
    })
}

/// Polygonal OBJ of the models with per-corner UVs and normals. `names`
/// gives each model's slot names (see [`texture_set_names`]). Models without
/// UVs are written without texture coordinates for Painter to unwrap.
pub(crate) fn write_obj(
    path: &Path,
    meshes: &[ModelMesh],
    names: &[Vec<String>],
) -> std::io::Result<()> {
    let library = path.with_extension("mtl");
    let mut out = std::io::BufWriter::new(fs::File::create(path)?);
    writeln!(out, "# Beaver3D scene for Substance 3D Painter")?;
    writeln!(
        out,
        "mtllib {}",
        library.file_name().unwrap_or_default().to_string_lossy()
    )?;
    let mut materials: Vec<&str> = Vec::new();
    let (mut vertices, mut uvs, mut normals) = (0_usize, 0_usize, 0_usize);
    for (mesh, names) in meshes.iter().zip(names) {
        writeln!(out, "o {}", clean(&mesh.model.name))?;
        for p in &mesh.mesh.positions {
            writeln!(out, "v {} {} {}", p[0], p[1], p[2])?;
        }
        let textured = mesh.has_uvs();
        let mut uv_index: HashMap<[u32; 2], usize> = HashMap::new();
        let mut normal_index: HashMap<[u32; 3], usize> = HashMap::new();
        let mut corners = Vec::new();
        for polygon in &mesh.mesh.polygons {
            for corner in &polygon.corners[..polygon.sides as usize] {
                let uv = if textured {
                    let uv = painter_uv(corner.uv);
                    let next = uvs + uv_index.len() + 1;
                    Some(*uv_index.entry(uv.map(f32::to_bits)).or_insert_with(|| {
                        let _ = writeln!(out, "vt {} {}", uv[0], uv[1]);
                        next
                    }))
                } else {
                    None
                };
                let next = normals + normal_index.len() + 1;
                let normal = *normal_index
                    .entry(corner.normal.map(f32::to_bits))
                    .or_insert_with(|| {
                        let n = corner.normal;
                        let _ = writeln!(out, "vn {} {} {}", n[0], n[1], n[2]);
                        next
                    });
                corners.push((uv, normal));
            }
        }
        let mut order: Vec<usize> = (0..mesh.mesh.polygons.len()).collect();
        order.sort_by_key(|&i| mesh.mesh.polygons[i].material);
        let mut offsets = Vec::with_capacity(mesh.mesh.polygons.len());
        let mut offset = 0;
        for polygon in &mesh.mesh.polygons {
            offsets.push(offset);
            offset += polygon.sides as usize;
        }
        let mut current = None;
        for i in order {
            let polygon = &mesh.mesh.polygons[i];
            if current != Some(polygon.material) {
                current = Some(polygon.material);
                let name = names[polygon.material].as_str();
                if !materials.contains(&name) {
                    materials.push(name);
                }
                writeln!(out, "usemtl {name}")?;
            }
            write!(out, "f")?;
            for (c, &v) in polygon.vertices().iter().enumerate() {
                let (uv, normal) = corners[offsets[i] + c];
                let v = vertices + v as usize + 1;
                match uv {
                    Some(uv) => write!(out, " {v}/{uv}/{normal}")?,
                    None => write!(out, " {v}//{normal}")?,
                }
            }
            writeln!(out)?;
        }
        vertices += mesh.mesh.positions.len();
        uvs += uv_index.len();
        normals += normal_index.len();
    }
    out.flush()?;
    let mut mtl = std::io::BufWriter::new(fs::File::create(library)?);
    for name in materials {
        writeln!(mtl, "newmtl {name}\nKd 0.8 0.8 0.8\n")?;
    }
    mtl.flush()
}

/// A machine-local folder for meshes handed to Painter. Painter remembers the
/// mesh path of a project, so the file stays after sending.
fn hand_off_folder() -> PathBuf {
    let base = if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Caches"))
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
    };
    base.unwrap_or_else(std::env::temp_dir)
        .join("Beaver3D")
        .join("Painter")
}

fn file_stem(name: &str) -> String {
    let stem: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    let stem = stem.trim_matches('_');
    if stem.is_empty() {
        "Scene".into()
    } else {
        stem.into()
    }
}

pub(crate) struct Request {
    pub(crate) materials: Vec<super::painter_materials::Material>,
    pub(crate) meshes: Vec<ModelMesh>,
    pub(crate) names: Vec<Vec<String>>,
    pub(crate) destination: Destination,
    /// Base name for the mesh file.
    pub(crate) label: String,
}

/// Kill the bridge if the send is cancelled or fails; Painter stays open.
struct Bridge(std::process::Child);
impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Write the mesh and run the Painter bridge. Returns Painter's summary.
pub(crate) fn run(
    request: Request,
    progress: &Mutex<String>,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let folder = hand_off_folder();
    fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    // Keep each hand-off intact: an older Painter project may still refer to it.
    let folder = tempfile::Builder::new()
        .prefix(&format!("{}-", file_stem(&request.label)))
        .tempdir_in(folder)
        .map_err(|e| e.to_string())?
        .keep();
    let mesh = folder.join(format!("{}.obj", file_stem(&request.label)));
    *progress.lock().unwrap() = "Writing the mesh for Painter…".into();
    write_obj(&mesh, &request.meshes, &request.names)
        .map_err(|e| format!("Could not write {}: {e}", mesh.display()))?;
    // A linked project owns its editable material stack. Replacing it with
    // evaluated fills would obscure its original masks, generators and shaders.
    let materials = if matches!(request.destination, Destination::New) {
        Some(super::painter_materials::write(
            &folder,
            &request.materials,
            &request.meshes,
            uses_udims(&request.meshes),
            progress,
            cancel,
        )?)
    } else {
        None
    };
    let context = folder.join("PainterContext.json");
    fs::write(
        &context,
        serde_json::to_vec(&super::painter_materials::contexts(&request.materials))
            .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let dir = temp.path();
    for (name, code) in [
        ("import_spp.py", include_str!("../../tools/import_spp.py")),
        (
            "painter_link.py",
            include_str!("../../tools/painter_link.py"),
        ),
        (
            "painter_send.py",
            include_str!("../../tools/painter_send.py"),
        ),
        (
            "painter_materials.py",
            include_str!("../../tools/painter_materials.py"),
        ),
    ] {
        fs::write(dir.join(name), code).map_err(|e| e.to_string())?;
    }
    let names: Vec<&String> = {
        let mut unique = Vec::new();
        for name in request.names.iter().flatten() {
            if !unique.contains(&name) {
                unique.push(name);
            }
        }
        unique
    };
    fs::write(
        dir.join("names.json"),
        serde_json::to_vec(&names).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let log_path = dir.join("painter.log");
    let log = fs::File::create(&log_path).map_err(|e| e.to_string())?;
    let mut command = crate::process::background_command(crate::usd::python()?);
    command
        .arg("-B")
        .arg(dir.join("painter_send.py"))
        .arg("--mesh")
        .arg(&mesh)
        .arg("--names")
        .arg(dir.join("names.json"))
        .arg("--context")
        .arg(context)
        .arg("--painter")
        .arg(crate::usd::painter()?)
        .arg("--directory")
        .arg(dir);
    if let Some(materials) = materials {
        command.arg("--materials").arg(materials);
    }
    if let Destination::Update(project) = &request.destination {
        command.arg("--project").arg(project);
    }
    if uses_udims(&request.meshes) {
        command.arg("--udim");
    }
    if request.meshes.iter().any(|mesh| !mesh.has_uvs()) {
        command.arg("--unwrap");
    }
    let child = command
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log)
        .spawn()
        .map_err(|e| format!("Cannot start the Painter bridge: {e}"))?;
    let mut bridge = Bridge(child);
    loop {
        if let Ok(bytes) = fs::read(dir.join("PainterProgress.json"))
            && let Ok(value) = serde_json::from_slice::<Value>(&bytes)
            && let Some(message) = value["message"].as_str()
        {
            *progress.lock().unwrap() = message.into();
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("Send to Painter cancelled. Painter was left open; a step already running there may still finish.".into());
        }
        if let Some(status) = bridge.0.try_wait().map_err(|e| e.to_string())? {
            let result = fs::read(dir.join("PainterResult.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
            return match result.as_ref().and_then(|v| v["message"].as_str()) {
                Some(message) if status.success() => Ok(message.into()),
                _ => Err(crate::usd::painter_failure(
                    "Send to Painter failed",
                    "Painter did not confirm the mesh",
                    dir,
                    status,
                )),
            };
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{models, send::mesh::model_meshes};
    use serde_json::json;

    fn scene() -> Document {
        let mut doc = Document::obj(
            "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nvn 0 0 1\n\
             f 1/1/1 2/2/1 3/3/1 4/4/1\n",
            "Body".into(),
        )
        .unwrap();
        doc.materials[0]["beaverPainterTextureSet"] = json!("body mat");
        doc.materials[0]["beaverPainterSource"] = json!("/art/Hero.spp");
        doc.append_model(
            Document::obj("v 3 0 0\nv 4 0 0\nv 4 1 0\nf 1 2 3\n", "Prop".into()).unwrap(),
        )
        .unwrap();
        doc
    }

    #[test]
    fn obj_keeps_texture_set_names_quads_and_offsets() {
        let mut doc = scene();
        doc.materials[1]["name"] = json!("body mat");
        let ids: Vec<u64> = models::all(&doc).iter().map(|m| m.id).collect();
        let meshes = model_meshes(&doc, &ids);
        let names = texture_set_names(&doc, &meshes);
        assert_eq!(
            names,
            vec![vec!["body mat".to_owned()], vec!["body_mat".to_owned()]]
        );
        assert_eq!(
            projects(&doc, meshes.iter().flat_map(|m| m.slots.clone())),
            vec![PathBuf::from("/art/Hero.spp")]
        );
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Hero.obj");
        write_obj(&path, &meshes, &names).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("usemtl body mat\nf 1/1/1 2/2/1 3/3/1 4/4/1\n"),
            "{text}"
        );
        // The prop has no UVs: positions and normals only, indexed after the body.
        assert!(
            text.contains("usemtl body_mat\nf 5//2 6//2 7//2\n"),
            "{text}"
        );
        let mtl = fs::read_to_string(temp.path().join("Hero.mtl")).unwrap();
        assert!(mtl.contains("newmtl body mat") && mtl.contains("newmtl body_mat"));
        let back = Document::obj(&text, "Back".into()).unwrap();
        assert_eq!(back.triangles.len(), 3);
        assert_eq!(back.triangles[0].uv, doc.triangles[0].uv);
        assert!(!uses_udims(&meshes));
    }

    #[test]
    fn unlinked_surfaces_never_take_a_texture_set_left_out_of_the_send() {
        let mut doc = scene();
        doc.materials[1]["name"] = json!("body mat");
        let prop = models::all(&doc)[1].id;
        let meshes = model_meshes(&doc, &[prop]);
        assert_eq!(
            texture_set_names(&doc, &meshes),
            vec![vec!["body_mat".to_owned()]]
        );
        doc.materials[1]["name"] = json!("body_mat");
        doc.materials[0]["beaverPainterTextureSet"] = json!("body_mat");
        assert_eq!(
            texture_set_names(&doc, &meshes),
            vec![vec!["body_mat_2".to_owned()]]
        );
    }

    #[test]
    fn udim_layouts_are_detected() {
        let mut doc = scene();
        for triangle in &mut doc.triangles {
            triangle.uv = triangle.uv.map(|[u, v]| [u + 1., v]);
        }
        let ids: Vec<u64> = models::all(&doc).iter().map(|m| m.id).collect();
        assert!(uses_udims(&model_meshes(&doc, &ids)));
    }

    #[test]
    fn painter_export_snaps_tile_edge_drift_without_changing_scene_uvs() {
        let mut doc = scene();
        // Reproduce the OpenPBR playground's iceCube edge, one f32 ULP past 1.
        for triangle in &mut doc.triangles[..2] {
            triangle.uv = triangle.uv.map(|[u, v]| {
                [
                    if u == 1. {
                        1. + f32::EPSILON
                    } else {
                        -f32::EPSILON
                    },
                    v,
                ]
            });
        }
        let original: Vec<_> = doc.triangles.iter().map(|t| t.uv).collect();
        let id = models::all(&doc)[0].id;
        let meshes = model_meshes(&doc, &[id]);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Edges.obj");
        write_obj(&path, &meshes, &texture_set_names(&doc, &meshes)).unwrap();
        let text = fs::read_to_string(path).unwrap();
        let back = Document::obj(&text, "Back".into()).unwrap();
        for triangle in &back.triangles {
            assert!(triangle.uv.iter().flatten().all(|v| *v == 0. || *v == 1.));
        }
        assert_eq!(
            doc.triangles.iter().map(|t| t.uv).collect::<Vec<_>>(),
            original
        );
        assert_eq!(meshes[0].mesh.polygons.len(), 1);
        assert_eq!(back.triangles.len(), 2);
        assert!(!uses_udims(&meshes));
    }

    #[test]
    fn painter_uv_keeps_udim_tiles_and_real_crossings() {
        assert_eq!(painter_uv([2. - f32::EPSILON, 3.0000002]), [2., 3.]);
        assert_eq!(painter_uv([-1.0000001, 0.0000001]), [-1., 0.]);
        assert_eq!(painter_uv([1.00002, 0.99998]), [1.00002, 0.99998]);
        assert_eq!(painter_uv([3.25, -0.25]), [3.25, -0.25]);
    }
}
