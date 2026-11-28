//! Incoming ZBrush SubTools and shared GoZ object lists.
use super::*;
use base64::Engine;
use std::collections::{BTreeMap, HashMap, HashSet};

pub(crate) fn is_mesh(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("goz"))
}

#[cfg(target_os = "macos")]
const OBJECT_LIST: &str = "/Users/Shared/Pixologic/GoZBrush/GoZ_ObjectList.txt";

#[derive(Clone, Copy)]
struct Block<'a> {
    count: usize,
    data: &'a [u8],
}

fn uint(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn float(bytes: &[u8], offset: usize) -> f32 {
    f32::from_bits(uint(bytes, offset))
}

fn string(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.split(|byte| *byte == 0).next().unwrap_or_default()).into()
}

fn blocks(data: &[u8]) -> Result<HashMap<u32, Block<'_>>, String> {
    if !data.starts_with(b"GoZb") {
        return Err("Expected a binary GoZ mesh".into());
    }
    let mut blocks = HashMap::new();
    let mut offset = 32;
    while offset + 16 <= data.len() {
        let tag = uint(data, offset);
        if tag == 0 {
            return Ok(blocks);
        }
        let size = uint(data, offset + 4) as usize;
        if size < 16 || size > data.len() - offset {
            return Err("Invalid or truncated GoZ block".into());
        }
        let block = Block {
            count: uint(data, offset + 8) as usize,
            data: &data[offset + 16..offset + size],
        };
        if blocks.insert(tag, block).is_some() {
            return Err(format!("Duplicate GoZ block {tag}"));
        }
        offset += size;
    }
    Err("Missing GoZ end block".into())
}

fn texture(path: &Path, block: Block<'_>, flip: bool, linear: bool) -> Result<Value, String> {
    let name = string(block.data);
    let target = path.with_file_name("").join(&name);
    let bytes = fs::read(&target).map_err(|error| format!("Could not read {name}: {error}"))?;
    let image = image::load_from_memory(&bytes).map_err(|error| format!("{name}: {error}"))?;
    let data = if flip {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image
            .flipv()
            .write_to(&mut bytes, image::ImageFormat::Png)
            .map_err(|error| error.to_string())?;
        bytes.into_inner()
    } else {
        bytes
    };
    let filename = if flip {
        "Flipped GoZ map.png".into()
    } else {
        target
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    Ok(json!({"value":[1.,1.,1.],"texture":{
        "data":base64::engine::general_purpose::STANDARD.encode(data),
        "filename":filename, "channel":4, "colorSpace":if linear {"linear"} else {"sRGB"},
        "scale":[1.,1.], "offset":[0.,0.], "texcoord":0
    }}))
}

fn read(path: &Path) -> Result<(Document, Vec<String>), String> {
    let source = path
        .to_str()
        .ok_or("GoZ requires paths representable as UTF-8")?;
    let data = fs::read(path).map_err(|error| error.to_string())?;
    let blocks = blocks(&data)?;
    let points = blocks
        .get(&10001)
        .filter(|b| (1..=5_000_000).contains(&b.count) && b.data.len() == b.count * 12)
        .ok_or("Missing or invalid GoZ vertices")?;
    let (faces, width) = [(20001, 4), (20002, 4), (20003, 3)]
        .into_iter()
        .find_map(|(tag, width)| blocks.get(&tag).map(|block| (block, width)))
        .filter(|(b, width)| {
            (1..=2_000_000).contains(&b.count) && b.data.len() == b.count * width * 4
        })
        .ok_or("Missing or invalid GoZ faces")?;
    let flags = blocks
        .get(&5001)
        .filter(|b| b.data.len() == 4)
        .map_or(0, |b| uint(b.data, 0));
    let uv = blocks
        .get(&25001)
        .map(|b| (b, 4))
        .or_else(|| blocks.get(&25002).map(|b| (b, 3)));
    if uv.is_some_and(|(b, width)| b.count != faces.count || b.data.len() != b.count * width * 8) {
        return Err("GoZ UV block does not match faces".into());
    }
    let colors = blocks.get(&35001);
    if colors.is_some_and(|b| b.count != points.count || b.data.len() != b.count * 4) {
        return Err("GoZ PolyPaint block does not match vertices".into());
    }
    let groups = blocks.get(&40001);
    if groups.is_some_and(|b| b.count != faces.count || b.data.len() != b.count * 2) {
        return Err("GoZ PolyGroup block does not match faces".into());
    }
    let points: Vec<V3> = (0..points.count)
        .map(|index| {
            let mut point = std::array::from_fn(|axis| {
                float(points.data, index * 12 + axis * 4)
                    * if flags & (1 << axis) == 0 { 1. } else { -1. }
            });
            if flags & 8 != 0 {
                point.swap(1, 2);
            }
            point
        })
        .collect();
    if !points.iter().flatten().all(|value| value.is_finite()) {
        return Err("Non-finite GoZ vertex coordinates".into());
    }
    let raw_name = blocks
        .get(&1)
        .map(|block| string(block.data))
        .unwrap_or_else(|| {
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into()
        });
    let name = raw_name
        .strip_prefix("GoZMesh_")
        .unwrap_or(&raw_name)
        .to_owned();
    let mut warnings = Vec::new();
    for (tags, warning) in [
        (&[55001][..], "Displacement map omitted"),
        (
            &[2, 60001][..],
            "MatCaps are approximated with a neutral material",
        ),
        (&[5002][..], "Subdivision history was flattened"),
        (
            &[30001, 30002, 40002][..],
            "Sculpt masks and crease weights were omitted",
        ),
    ] {
        if tags.iter().any(|tag| blocks.contains_key(tag)) {
            warnings.push(warning.to_owned());
        }
    }
    let mut maps = Vec::new();
    for (tag, key, linear) in [
        (45001, "base_color", false),
        (50001, "geometry_normal", true),
    ] {
        if let Some(block) = blocks.get(&tag) {
            if uv.is_none() {
                warnings.push("Texture maps require UVs".into());
            } else {
                match texture(path, *block, flags & 2048 != 0, linear) {
                    Ok(map) => maps.push((key, map)),
                    Err(error) => warnings.push(error),
                }
            }
        }
    }
    let mut normals = vec![[0.; 3]; points.len()];
    let mut triangles = Vec::with_capacity(faces.count);
    let mut material_indices = BTreeMap::new();
    let mut materials = Vec::new();
    for face in 0..faces.count {
        let offset = face * width * 4;
        let indices: [usize; 4] = std::array::from_fn(|i| {
            if i < width {
                uint(faces.data, offset + i * 4) as usize
            } else {
                u32::MAX as usize
            }
        });
        let count = if indices[3] == u32::MAX as usize || indices[3] == indices[2] {
            3
        } else {
            4
        };
        if indices[..count].iter().any(|&i| i >= points.len()) {
            return Err("GoZ face index outside vertex array".into());
        }
        if uv.is_some_and(|(_, width)| width < count) {
            return Err("GoZ triangle UV block cannot describe quads".into());
        }
        let group = groups.map_or(0, |b| {
            u16::from_le_bytes(b.data[face * 2..face * 2 + 2].try_into().unwrap())
        });
        let material = *material_indices.entry(group).or_insert_with(|| {
            let base = if colors.is_some() || maps.iter().any(|(key, _)| *key == "base_color") {
                1.
            } else {
                0.65
            };
            let mut value = material(&format!("{name} / PolyGroup {group}"), [base; 3], 0., 0.5);
            value["beaverGoZSource"] = json!(source);
            for (key, map) in &maps {
                value["inputs"][*key] = map.clone();
            }
            materials.push(value);
            materials.len() - 1
        });
        for mut corners in [[0, 1, 2], [0, 2, 3]].into_iter().take(count - 2) {
            if flags & 256 != 0 {
                corners.reverse();
            }
            let indices = corners.map(|i| indices[i]);
            let p = indices.map(|i| points[i]);
            let normal = cross(sub(p[1], p[0]), sub(p[2], p[0]));
            for i in indices {
                normals[i] = add(normals[i], normal);
            }
            let uv = corners.map(|corner| {
                uv.map_or([0.; 2], |(b, width)| {
                    let offset = (face * width + corner) * 8;
                    let u = float(b.data, offset);
                    let v = float(b.data, offset + 4);
                    [
                        if flags & 512 != 0 { 1. - u } else { u },
                        if flags & 1024 != 0 { 1. - v } else { v },
                    ]
                })
            });
            let colors = colors.map(|b| indices.map(|i| uint(b.data, i * 4) & 0xffffff));
            triangles.push((
                indices,
                Triangle {
                    positions: p,
                    normals: [[0.; 3]; 3],
                    uv,
                    uv1: None,
                    colors,
                    material,
                },
            ));
        }
    }
    let triangles = triangles
        .into_iter()
        .map(|(indices, mut triangle)| {
            triangle.normals = indices.map(|i| {
                if dot(normals[i], normals[i]) > 0. {
                    unit(normals[i])
                } else {
                    [0., 1., 0.]
                }
            });
            triangle
        })
        .collect();
    let document = Document {
        format_version: 1,
        name,
        materials,
        triangles,
        framing_bounds: None,
        appended_models: vec![],
        environment: None,
        usd: None,
        animations: Vec::new(),
        usd_source: None,
        rebuilt: Vec::new(),
    };
    document.validate()?;
    Ok((document, warnings))
}

pub(crate) fn object_paths(path: &Path) -> Result<Vec<PathBuf>, String> {
    let list = fs::read_to_string(path).map_err(|error| error.to_string())?;
    let paths: Vec<_> = list
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if paths.is_empty() || paths.len() > 1024 {
        return Err("Expected 1–1024 SubTools in the object list".into());
    }
    paths
        .into_iter()
        .map(|entry| {
            let path = PathBuf::from(entry);
            if !path.is_absolute() {
                return Err("GoZ object list requires absolute paths".into());
            }
            Ok(
                if path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("goz"))
                {
                    path
                } else {
                    PathBuf::from(format!("{entry}.GoZ"))
                },
            )
        })
        .collect()
}

pub(crate) struct Transfer {
    sources: Vec<Document>,
    seen: HashSet<PathBuf>,
    warnings: Vec<String>,
}

pub(crate) fn read_transfer(paths: Vec<PathBuf>) -> Result<Transfer, String> {
    let mut transfer = Transfer {
        sources: vec![],
        seen: HashSet::new(),
        warnings: vec![],
    };
    for path in paths {
        let path =
            fs::canonicalize(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        if transfer.seen.insert(path.clone()) {
            let (doc, warnings) =
                read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
            transfer.sources.push(doc);
            transfer.warnings.extend(warnings);
        }
    }
    Ok(transfer)
}

impl BeaverApp {
    #[cfg(target_os = "macos")]
    pub(crate) fn receive_latest_goz(&mut self, append: bool) {
        self.start_local_import(append, move || {
            let paths = object_paths(Path::new(OBJECT_LIST))?;
            read_transfer(paths).map(append::LocalScene::GoZ)
        });
    }

    pub(crate) fn install_goz(&mut self, transfer: Transfer, append: bool) {
        let Transfer {
            sources,
            seen,
            mut warnings,
        } = transfer;
        let result = (|| {
            let existing = self
                .doc
                .materials
                .iter()
                .any(|m| m["beaverGoZSource"].is_string());
            let mut combined = self.doc.clone();
            if append || existing {
                combined.framing_bounds = Some(combined.bounds());
                models::ensure(&mut combined);
            }
            let mut remap = vec![None; combined.materials.len()];
            let mut index = 0;
            combined.materials.retain(|material| {
                let retain = if append {
                    true
                } else if existing {
                    material["beaverGoZSource"]
                        .as_str()
                        .is_none_or(|source| !seen.contains(Path::new(source)))
                } else {
                    material["beaverAnalyticLight"] == true
                };
                remap[index] = retain.then_some(0);
                index += 1;
                retain
            });
            for (index, slot) in remap.iter_mut().flatten().enumerate() {
                *slot = index;
            }
            combined.triangles.retain_mut(|triangle| {
                if let Some(material) = remap[triangle.material] {
                    triangle.material = material;
                    true
                } else {
                    false
                }
            });
            for animation in &mut combined.animations {
                animation.slots.retain_mut(|(_, slot)| {
                    if let Some(new_slot) = remap[*slot] {
                        *slot = new_slot;
                        true
                    } else {
                        false
                    }
                });
            }
            combined
                .animations
                .retain(|animation| !animation.slots.is_empty());
            if !append && !existing {
                combined.usd = None;
                combined.usd_source = None;
                combined.appended_models.clear();
                combined.framing_bounds = None;
            }
            for source in sources {
                let id = models::all(&combined)
                    .iter()
                    .map(|model| model.id)
                    .max()
                    .map_or(Some(0), |max| max.checked_add(1))
                    .ok_or("Too many model groups")?;
                let mut source = source;
                if append {
                    for material in &mut source.materials {
                        if let Some(fields) = material.as_object_mut() {
                            fields.remove("beaverGoZSource");
                        }
                    }
                }
                if append || existing {
                    combined.appended_models.push(source.name.clone());
                }
                let name = source.name.clone();
                models::assign(&mut source, id, name);
                let offset = combined.materials.len();
                combined.materials.extend(source.materials);
                combined
                    .triangles
                    .extend(source.triangles.into_iter().map(|mut triangle| {
                        triangle.material += offset;
                        triangle
                    }));
            }
            let count = combined
                .materials
                .iter()
                .filter_map(|m| m["beaverGoZSource"].as_str())
                .collect::<HashSet<_>>()
                .len();
            if !append {
                combined.name = format!("ZBrush · {count} SubTools");
            }
            combined.validate()?;
            warnings.sort();
            warnings.dedup();
            Ok::<_, String>((combined, warnings, existing))
        })();
        match result {
            Ok((doc, warnings, existing)) => {
                self.doc = doc;
                if !append && !existing {
                    self.usd_request = json!({"name":self.doc.name});
                }
                self.assets = SceneAssets::new(&self.doc);
                self.assets.warnings.extend(warnings);
                self.selected_model = models::all(&self.doc).last().map(|model| model.id);
                self.selected = self
                    .doc
                    .triangles
                    .last()
                    .map_or(0, |triangle| triangle.material);
                self.selected_light = None;
                self.light_drag = None;
                self.model_drag = None;
                if !append && !existing {
                    self.project_path = None;
                    self.frame_asset();
                }
                self.dirty = true;
                self.unsaved = true;
                self.status = format!(
                    "{}. {} asset warnings.",
                    if append {
                        "Appended GoZ SubTools"
                    } else {
                        "GoZ transfer received"
                    },
                    self.assets.warnings.len()
                );
            }
            Err(error) => self.status = format!("GoZ: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(result: &mut Vec<u8>, tag: u32, count: u32, payload: &[u8]) {
        for value in [tag, payload.len() as u32 + 16, count, 0] {
            result.extend(value.to_le_bytes());
        }
        result.extend(payload);
    }

    fn quad() -> Vec<u8> {
        let mut data = vec![0; 32];
        data[..4].copy_from_slice(b"GoZb");
        let points = [0f32, 0., 0., 1., 0., 0., 1., 1., 0., 0., 1., 0.];
        let uv = [0f32, 0., 1., 0., 1., 1., 0., 1.];
        block(&mut data, 1, 1, b"GoZMesh_Quad\0");
        block(
            &mut data,
            10001,
            4,
            &points
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        block(
            &mut data,
            20001,
            1,
            &[0u32, 1, 2, 3]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        block(
            &mut data,
            25001,
            1,
            &uv.into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        block(
            &mut data,
            35001,
            4,
            &[0xff0000u32, 0x00ff00, 0x0000ff, 0xffffff]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        block(&mut data, 40001, 1, &12u16.to_le_bytes());
        block(&mut data, 5001, 1, &(1024u32).to_le_bytes());
        block(&mut data, 0, 0, &[]);
        data
    }

    #[test]
    fn quad_preserves_subtool_paint_uvs_normals_and_polygroups_after_save() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("Quad.GoZ");
        fs::write(&source, quad()).unwrap();
        let (doc, warnings) = read(&source).unwrap();
        assert!(warnings.is_empty());
        assert_eq!(doc.name, "Quad");
        assert_eq!(doc.materials[0]["name"], "Quad / PolyGroup 12");
        assert_eq!(doc.triangles.len(), 2);
        assert_eq!(doc.triangles[0].uv, [[0., 1.], [1., 1.], [1., 0.]]);
        assert_eq!(doc.triangles[0].normals, [[0., 0., 1.]; 3]);
        let path = temp.path().join("Paint.beaver");
        doc.save(&path, &settings()).unwrap();
        let (reopened, _) = Document::load(&path).unwrap();
        assert_eq!(
            reopened.triangles[0].paint([0.25, 0.5, 0.25]),
            [0.25, 0.5, 0.25]
        );
        assert_eq!(reopened.materials[0]["beaverGoZSource"], json!(source));
    }

    #[test]
    fn linked_import_and_append_both_accept_goz_files_and_transfer_lists() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("Quad.GoZ");
        let list = temp.path().join("Transfer.beavergoz");
        fs::write(&source, quad()).unwrap();
        fs::write(&list, format!("{}\n", source.display())).unwrap();
        let mut app = crate::model_editor::tests::app();

        app.open_scene(source.clone(), false);
        app.finish_local_import();
        assert_eq!(app.doc.triangles.len(), 2);
        app.open_scene(list.clone(), true);
        app.finish_local_import();
        assert_eq!(app.doc.triangles.len(), 4);
        app.open_scene(source.clone(), true);
        app.finish_local_import();
        assert_eq!(app.doc.triangles.len(), 6);
        assert_eq!(models::all(&app.doc).len(), 3);

        app.open_scene(list, false);
        app.finish_local_import();
        assert_eq!(app.doc.triangles.len(), 6);
        assert_eq!(
            app.doc
                .materials
                .iter()
                .filter(|m| m["beaverGoZSource"].is_string())
                .count(),
            1
        );
    }

    #[test]
    fn rejects_truncated_blocks_and_relative_object_paths() {
        let data = quad();
        assert!(blocks(&data[..data.len() - 1]).is_err());
        let temp = tempfile::tempdir().unwrap();
        let list = temp.path().join("Incoming.beavergoz");
        fs::write(&list, "relative/path\n").unwrap();
        assert!(object_paths(&list).is_err());
        let path = temp.path().join("Quad");
        fs::write(&list, format!("{}\n", path.display())).unwrap();
        assert_eq!(object_paths(&list).unwrap(), [path.with_extension("GoZ")]);
    }
}
