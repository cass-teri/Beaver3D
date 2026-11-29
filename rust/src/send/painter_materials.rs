//! Bake Beaver's evaluated texture bindings into Painter's UV tiles. This
//! carries packed channels, linear colour transforms, multipliers, atlases and
//! secondary UVs without depending on original source image paths.
use super::mesh::ModelMesh;
use crate::{
    assets::{MaterialMaps, SURFACE_MAPS, SceneAssets},
    document::*,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

pub(crate) struct Material {
    slot: usize,
    name: String,
    value: Value,
    maps: MaterialMaps,
}

/// Authoring provenance is separate from the evaluated OpenPBR transfer.
pub(crate) fn contexts(materials: &[Material]) -> Vec<Value> {
    materials
        .iter()
        .filter_map(|material| material.value.get("beaverPainterContext").cloned())
        .collect()
}

pub(crate) fn collect(
    doc: &Document,
    assets: &SceneAssets,
    meshes: &[ModelMesh],
    names: &[Vec<String>],
) -> Vec<Material> {
    let mut seen = HashSet::new();
    let mut materials = Vec::new();
    for (mesh, names) in meshes.iter().zip(names) {
        for polygon in &mesh.mesh.polygons {
            let slot = mesh.slots[polygon.material];
            if seen.insert(slot) {
                materials.push(Material {
                    slot,
                    name: names[polygon.material].clone(),
                    value: doc.materials[slot].clone(),
                    maps: assets.materials.get(slot).cloned().unwrap_or_default(),
                });
            }
        }
    }
    materials
}

fn vector(key: &str) -> bool {
    key.ends_with("_color")
        || matches!(
            key,
            "subsurface_radius_scale"
                | "transmission_scatter"
                | "geometry_normal"
                | "geometry_coat_normal"
                | "geometry_tangent"
                | "geometry_coat_tangent"
        )
}

fn direction(key: &str) -> bool {
    matches!(
        key,
        "geometry_normal" | "geometry_coat_normal" | "geometry_tangent" | "geometry_coat_tangent"
    )
}

fn cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Send to Painter cancelled while preparing materials.".into())
    } else {
        Ok(())
    }
}

fn tiles(
    material: &Material,
    meshes: &[ModelMesh],
    udim: bool,
) -> Result<BTreeSet<[i32; 2]>, String> {
    if !udim {
        return Ok(BTreeSet::from([[0, 0]]));
    }
    let mut tiles = BTreeSet::new();
    for mesh in meshes {
        for polygon in &mesh.mesh.polygons {
            if mesh.slots[polygon.material] != material.slot {
                continue;
            }
            let corners = &polygon.corners[..polygon.sides as usize];
            let bounds: [[i32; 2]; 2] = std::array::from_fn(|axis| {
                let low = corners
                    .iter()
                    .map(|c| c.uv[axis])
                    .fold(f32::INFINITY, f32::min);
                let high = corners
                    .iter()
                    .map(|c| c.uv[axis])
                    .fold(f32::NEG_INFINITY, f32::max);
                let snap = |v: f32| {
                    if (v - v.round()).abs() <= 1e-6 {
                        v.round()
                    } else {
                        v
                    }
                };
                let first = snap(low).floor() as i32;
                [first, (snap(high).ceil() as i32 - 1).max(first)]
            });
            if bounds[0][0] < 0 || bounds[0][1] > 9 || bounds[1][0] < 0 || bounds[1][1] > 99 {
                return Err(format!(
                    "{} has UVs outside Painter's supported UDIM range.",
                    material.name
                ));
            }
            for u in bounds[0][0]..=bounds[0][1] {
                for v in bounds[1][0]..=bounds[1][1] {
                    tiles.insert([u, v]);
                }
            }
        }
    }
    Ok(tiles)
}

/// Rasterize secondary coordinates into the exported UV layout. Allocation is
/// one tile at a time; polygons outside this tile cost no per-pixel work.
fn secondary_uvs(
    material: &Material,
    meshes: &[ModelMesh],
    tile: [i32; 2],
    size: [usize; 2],
    rotate: bool,
    cancel: &AtomicBool,
    mut paint: impl FnMut(usize, usize, [f32; 2], Option<[V3; 3]>),
) -> Result<(), String> {
    let [width, height] = size;
    for mesh in meshes {
        for polygon in &mesh.mesh.polygons {
            cancelled(cancel)?;
            if mesh.slots[polygon.material] != material.slot {
                continue;
            }
            for i in 1..polygon.sides as usize - 1 {
                let c = [
                    polygon.corners[0],
                    polygon.corners[i],
                    polygon.corners[i + 1],
                ];
                let positions = [
                    polygon.vertices[0],
                    polygon.vertices[i],
                    polygon.vertices[i + 1],
                ]
                .map(|v| mesh.mesh.positions[v as usize]);
                let basis = |uv: [[f32; 2]; 3]| {
                    let a = sub(positions[1], positions[0]);
                    let b = sub(positions[2], positions[0]);
                    let du = [uv[1][0] - uv[0][0], uv[2][0] - uv[0][0]];
                    let dv = [uv[1][1] - uv[0][1], uv[2][1] - uv[0][1]];
                    let det = du[0] * dv[1] - du[1] * dv[0];
                    if det.abs() < 1e-10 {
                        return ([1., 0., 0.], [0., 1., 0.]);
                    }
                    (
                        mul(sub(mul(a, dv[1]), mul(b, dv[0])), 1. / det),
                        mul(sub(mul(b, du[0]), mul(a, du[1])), 1. / det),
                    )
                };
                let frames = rotate.then(|| {
                    (
                        basis(c.map(|c| c.uv)),
                        basis(c.map(|c| c.uv1.unwrap_or(c.uv))),
                    )
                });
                let p = c.map(|c| {
                    [
                        (c.uv[0] - tile[0] as f32) * width as f32,
                        (1. - c.uv[1] + tile[1] as f32) * height as f32,
                    ]
                });
                let edge = |a: [f32; 2], b: [f32; 2], p: [f32; 2]| {
                    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
                };
                let area = edge(p[0], p[1], p[2]);
                if area.abs() < 1e-10 {
                    continue;
                }
                let low: [usize; 2] = std::array::from_fn(|a| {
                    p.iter()
                        .map(|p| p[a])
                        .fold(f32::INFINITY, f32::min)
                        .floor()
                        .max(0.) as usize
                });
                let high: [usize; 2] = std::array::from_fn(|a| {
                    (p.iter()
                        .map(|p| p[a])
                        .fold(f32::NEG_INFINITY, f32::max)
                        .ceil()
                        .max(0.) as usize)
                        .min(size[a])
                });
                for y in low[1]..high[1] {
                    for x in low[0]..high[0] {
                        let at = [x as f32 + 0.5, y as f32 + 0.5];
                        let weights = [
                            edge(p[1], p[2], at) / area,
                            edge(p[2], p[0], at) / area,
                            edge(p[0], p[1], at) / area,
                        ];
                        if weights.iter().all(|w| *w >= -1e-5) {
                            let uv = std::array::from_fn(|a| {
                                (0..3)
                                    .map(|i| weights[i] * c[i].uv1.unwrap_or(c[i].uv)[a])
                                    .sum()
                            });
                            let rotation = frames.map(|(first, second)| {
                                let normal = unit(std::array::from_fn(|a| {
                                    (0..3).map(|i| weights[i] * c[i].normal[a]).sum()
                                }));
                                let frame = |(t, b): (V3, V3)| {
                                    let t = unit(sub(t, mul(normal, dot(t, normal))));
                                    let cross = crate::document::cross(normal, t);
                                    [
                                        t,
                                        mul(cross, if dot(cross, b) < 0. { -1. } else { 1. }),
                                        normal,
                                    ]
                                };
                                let first = frame(first);
                                let second = frame(second);
                                std::array::from_fn(|a| {
                                    std::array::from_fn(|b| dot(first[a], second[b]))
                                })
                            });
                            paint(x, y, uv, rotation);
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn evaluated(key: &str, value: V3, texture: V3, rotation: Option<[V3; 3]>) -> V3 {
    let resolved = if direction(key) {
        let normal = std::array::from_fn(|i| (texture[i] * 2. - 1.) * value[i]);
        let normal = rotation.map_or(normal, |matrix| matrix.map(|row| dot(row, normal)));
        unit(normal).map(|v| v * 0.5 + 0.5)
    } else {
        std::array::from_fn(|i| texture[i] * value[i])
    };
    let resolved = if vector(key) {
        resolved
    } else {
        [resolved[0]; 3]
    };
    if key.ends_with("_color") {
        resolved.map(|v| {
            if v <= 0.0031308 {
                12.92 * v
            } else {
                1.055 * v.powf(1. / 2.4) - 0.055
            }
        })
    } else {
        resolved
    }
}

pub(crate) fn write(
    folder: &Path,
    materials: &[Material],
    meshes: &[ModelMesh],
    udim: bool,
    progress: &Mutex<String>,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    let mut output = Vec::new();
    for (index, material) in materials.iter().enumerate() {
        cancelled(cancel)?;
        *progress.lock().unwrap() = format!(
            "Preparing Painter material {}/{}: {}…",
            index + 1,
            materials.len(),
            material.name
        );
        let tiles = tiles(material, meshes, udim)?;
        let mut inputs = serde_json::Map::new();
        for (key, _, default) in SURFACE_MAPS
            .into_iter()
            .filter(|(key, _, _)| !key.starts_with("beaver_"))
            .chain(std::iter::once((
                "geometry_thin_walled",
                "Thin walled",
                [0.; 3],
            )))
        {
            let map = material.maps.get(key);
            if material.value["inputs"][key]["texture"].is_object() && map.is_none() {
                return Err(format!(
                    "{} / {key}: texture could not be decoded; sending would lose the map.",
                    material.name
                ));
            }
            let default = if direction(key) && map.is_some() {
                [1.; 3]
            } else {
                default
            };
            let value = input(&material.value, key, default);
            let value = if vector(key) { value } else { [value[0]; 3] };
            let mut entry = json!({"value":value,"vector":vector(key),"direction":direction(key),"color":key.ends_with("_color")});
            if let Some(map) = map {
                let (image, _, transform) = map.gpu_binding();
                let source = &material.value["inputs"][key]["texture"];
                let channel = source["channel"].as_u64().unwrap_or(4) as usize;
                // Preserve ordinary authored maps losslessly. Only bake when
                // placement, packing, colour transforms or values require it.
                let direct = !udim
                    && map.texcoord == 0
                    && transform == [1., 1., 0., 0.]
                    && value == [1.; 3]
                    && source["colorMatrix"].is_null()
                    && (!key.ends_with("_color") || source["colorSpace"] == "sRGB")
                    && ((channel == 4 && vector(key))
                        || (channel != 3
                            && (0..image.texel_count()).all(|i| {
                                let p = image.texel(i);
                                p[0] == p[1] && p[0] == p[2]
                            })));
                if direct {
                    let bytes = STANDARD
                        .decode(source["data"].as_str().ok_or("Missing texture data")?)
                        .map_err(|e| e.to_string())?;
                    let format = image::guess_format(&bytes).map_err(|e| e.to_string())?;
                    let extension = format
                        .extensions_str()
                        .first()
                        .copied()
                        .ok_or("Unknown texture format")?;
                    let path = folder.join(format!("set{index}_{key}.{extension}"));
                    fs::write(&path, bytes).map_err(|e| e.to_string())?;
                    entry["textures"] = json!([path]);
                    inputs.insert(key.into(), entry);
                    continue;
                }
                let size = if map.texcoord == 1 {
                    [image.width.min(4096), image.height.min(4096)]
                } else {
                    [
                        (image.width as f32 * transform[0].abs())
                            .ceil()
                            .clamp(1., 16384.) as usize,
                        (image.height as f32 * transform[1].abs())
                            .ceil()
                            .clamp(1., 16384.) as usize,
                    ]
                };
                let mut paths = Vec::new();
                for &tile in &tiles {
                    cancelled(cancel)?;
                    let [width, height] = size;
                    let mut pixels = image::Rgb32FImage::new(width as u32, height as u32);
                    for y in 0..height {
                        if y % 64 == 0 {
                            cancelled(cancel)?;
                        }
                        for x in 0..width {
                            let uv = [
                                tile[0] as f32 + (x as f32 + 0.5) / width as f32,
                                tile[1] as f32 + 1. - (y as f32 + 0.5) / height as f32,
                            ];
                            let resolved = evaluated(key, value, map.sample(uv, uv), None);
                            pixels.put_pixel(x as u32, y as u32, image::Rgb(resolved));
                        }
                    }
                    if map.texcoord == 1 {
                        secondary_uvs(
                            material,
                            meshes,
                            tile,
                            size,
                            direction(key),
                            cancel,
                            |x, y, uv1, rotation| {
                                let resolved =
                                    evaluated(key, value, map.sample([0.; 2], uv1), rotation);
                                pixels.put_pixel(x as u32, y as u32, image::Rgb(resolved));
                            },
                        )?;
                    }
                    let number = 1001 + tile[0] + tile[1] * 10;
                    let path = folder.join(if udim {
                        format!("set{index}_{key}.{number}.exr")
                    } else {
                        format!("set{index}_{key}.exr")
                    });
                    pixels
                        .save(&path)
                        .map_err(|e| format!("{}: {e}", path.display()))?;
                    paths.push(path);
                }
                entry["textures"] = json!(paths);
            }
            inputs.insert(key.into(), entry);
        }
        output.push(json!({"name":material.name,"inputs":inputs}));
    }
    // Retain the authoritative OpenPBR values and embedded sources alongside the
    // baked maps; shader-only inputs remain recoverable even in older Painter.
    fs::write(
        folder.join("OpenPBR-source.json"),
        serde_json::to_vec(
            &materials
                .iter()
                .map(|m| json!({"name":m.name,"material":m.value}))
                .collect::<Vec<_>>(),
        )
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let path = folder.join("PainterMaterials.json");
    fs::write(
        &path,
        serde_json::to_vec(&json!({"version":1,"udim":udim,"materials":output}))
            .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        assets, models,
        send::{mesh::model_meshes, painter::texture_set_names},
    };

    fn scene() -> Document {
        let mut doc = Document::obj("v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nf 1/1 2/2 3/3 4/4\n", "Card".into()).unwrap();
        models::ensure(&mut doc);
        doc
    }
    fn bake(doc: &Document, meshes: &[ModelMesh], folder: &Path, udim: bool) -> Value {
        let materials = collect(
            doc,
            &SceneAssets::new(doc),
            meshes,
            &texture_set_names(doc, meshes),
        );
        let path = write(
            folder,
            &materials,
            meshes,
            udim,
            &Mutex::new(String::new()),
            &AtomicBool::new(false),
        )
        .unwrap();
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }
    fn meshes(doc: &Document) -> Vec<ModelMesh> {
        model_meshes(
            doc,
            &models::all(doc).iter().map(|m| m.id).collect::<Vec<_>>(),
        )
    }
    fn image(entry: &Value, tile: usize) -> image::Rgb32FImage {
        image::open(entry["textures"][tile].as_str().unwrap())
            .unwrap()
            .into_rgb32f()
    }
    fn near(actual: [f32; 3], expected: [f32; 3]) {
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(a, b)| (*a - b).abs() < 1e-6),
            "{actual:?} != {expected:?}"
        );
    }

    #[test]
    fn painter_authoring_context_survives_material_collection() {
        let mut doc = scene();
        doc.materials[0]["beaverPainterContext"] = json!({
            "version": 1,
            "projectId": "hero",
            "textureSets": [{"originalName": "Body", "stacks": [{"layers": [{"name": "Dirt"}]}]}]
        });
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("Hero.beaver");
        doc.save(&project, &json!({})).unwrap();
        let (restored, _) = Document::load(&project).unwrap();
        assert_eq!(
            restored.materials[0]["beaverPainterContext"],
            doc.materials[0]["beaverPainterContext"]
        );
        let meshes = meshes(&doc);
        let materials = collect(
            &doc,
            &SceneAssets::new(&doc),
            &meshes,
            &texture_set_names(&doc, &meshes),
        );
        assert_eq!(
            contexts(&materials),
            vec![doc.materials[0]["beaverPainterContext"].clone()]
        );
    }

    #[test]
    fn bakes_packed_channels_multipliers_and_managed_colour() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("Packed.png");
        image::RgbImage::from_pixel(2, 2, image::Rgb([128, 64, 32]))
            .save(&source)
            .unwrap();
        let mut doc = scene();
        assets::attach_texture(&mut doc.materials[0], "base_color", &source).unwrap();
        assets::attach_texture(&mut doc.materials[0], "specular_roughness", &source).unwrap();
        set_input(&mut doc.materials[0], "base_color", [0.5; 3]);
        set_input(&mut doc.materials[0], "specular_roughness", [2.; 3]);
        doc.materials[0]["inputs"]["specular_roughness"]["texture"]["channel"] = json!(2);
        let result = bake(&doc, &meshes(&doc), temp.path(), false);
        let inputs = &result["materials"][0]["inputs"];
        let colour = image(&inputs["base_color"], 0).get_pixel(0, 0).0;
        assert!(
            (assets::srgb_to_linear(colour[0]) - assets::srgb_to_linear(128. / 255.) * 0.5).abs()
                < 1e-5
        );
        let rough = image(&inputs["specular_roughness"], 0).get_pixel(0, 0).0;
        assert!(rough.iter().all(|v| (*v - 64. / 255.).abs() < 1e-5));
        assert!((inputs["coat_ior"]["value"][0].as_f64().unwrap() - 1.6).abs() < 1e-6);
        assert!(temp.path().join("OpenPBR-source.json").is_file());
    }

    #[test]
    fn splits_transformed_atlas_into_the_occupied_udim_tiles() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("Atlas.png");
        image::RgbImage::from_fn(4, 2, |x, _| {
            image::Rgb(if x < 2 { [255, 0, 0] } else { [0, 255, 0] })
        })
        .save(&source)
        .unwrap();
        let mut doc = scene();
        // A second face in the second UV tile, same material.
        let extra: Vec<_> = doc
            .triangles
            .iter()
            .cloned()
            .map(|mut t| {
                t.uv = t.uv.map(|[u, v]| [u + 1., v]);
                t
            })
            .collect();
        doc.triangles.extend(extra);
        assets::attach_texture(&mut doc.materials[0], "base_color", &source).unwrap();
        doc.materials[0]["inputs"]["base_color"]["texture"]["scale"] = json!([0.5, 1.]);
        let result = bake(&doc, &meshes(&doc), temp.path(), true);
        let entry = &result["materials"][0]["inputs"]["base_color"];
        assert_eq!(entry["textures"].as_array().unwrap().len(), 2);
        assert_eq!(image(entry, 0).dimensions(), (2, 2));
        near(image(entry, 0).get_pixel(0, 0).0, [1., 0., 0.]);
        near(image(entry, 1).get_pixel(0, 0).0, [0., 1., 0.]);
        assert!(
            entry["textures"][1]
                .as_str()
                .unwrap()
                .ends_with(".1002.exr")
        );
    }

    #[test]
    fn rebakes_secondary_uvs_into_the_mesh_uv_layout() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("Secondary.png");
        image::RgbImage::from_fn(2, 2, |x, _| {
            image::Rgb(if x == 0 { [255, 0, 0] } else { [0, 255, 0] })
        })
        .save(&source)
        .unwrap();
        let mut doc = scene();
        for t in &mut doc.triangles {
            t.uv1 = Some(t.uv.map(|[u, v]| [1. - u, v]));
        }
        assets::attach_texture(&mut doc.materials[0], "base_color", &source).unwrap();
        doc.materials[0]["inputs"]["base_color"]["texture"]["texcoord"] = json!(1);
        let result = bake(&doc, &meshes(&doc), temp.path(), false);
        let baked = image(&result["materials"][0]["inputs"]["base_color"], 0);
        near(baked.get_pixel(0, 0).0, [0., 1., 0.]);
        near(baked.get_pixel(1, 0).0, [1., 0., 0.]);
    }

    #[test]
    fn refuses_missing_maps_and_cancellation() {
        let mut doc = scene();
        doc.materials[0]["inputs"]["base_color"]["texture"] = json!({"data":"broken"});
        let meshes = meshes(&doc);
        let materials = collect(
            &doc,
            &SceneAssets::new(&doc),
            &meshes,
            &texture_set_names(&doc, &meshes),
        );
        let temp = tempfile::tempdir().unwrap();
        let progress = Mutex::new(String::new());
        assert!(
            write(
                temp.path(),
                &materials,
                &meshes,
                false,
                &progress,
                &AtomicBool::new(false)
            )
            .unwrap_err()
            .contains("could not be decoded")
        );
        assert!(
            write(
                temp.path(),
                &materials,
                &meshes,
                false,
                &progress,
                &AtomicBool::new(true)
            )
            .unwrap_err()
            .contains("cancelled")
        );
    }

    #[test]
    fn ordinary_maps_keep_their_original_image_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("Original.png");
        image::RgbImage::from_pixel(3, 2, image::Rgb([128, 64, 32]))
            .save(&source)
            .unwrap();
        let mut doc = scene();
        assets::attach_texture(&mut doc.materials[0], "base_color", &source).unwrap();
        let result = bake(&doc, &meshes(&doc), temp.path(), false);
        let path = result["materials"][0]["inputs"]["base_color"]["textures"][0]
            .as_str()
            .unwrap();
        assert!(path.ends_with(".png"));
        assert_eq!(fs::read(path).unwrap(), fs::read(source).unwrap());
    }

    #[test]
    fn colour_space_matrix_is_baked_into_the_transferred_map() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("Colour.png");
        image::RgbImage::from_pixel(2, 2, image::Rgb([255, 0, 0]))
            .save(&source)
            .unwrap();
        let mut doc = scene();
        assets::attach_texture(&mut doc.materials[0], "base_color", &source).unwrap();
        doc.materials[0]["inputs"]["base_color"]["texture"]["colorMatrix"] =
            json!([[0., 1., 0.], [1., 0., 0.], [0., 0., 1.]]);
        let result = bake(&doc, &meshes(&doc), temp.path(), false);
        let baked = image(&result["materials"][0]["inputs"]["base_color"], 0);
        near(baked.get_pixel(0, 0).0, [0., 1., 0.]);
    }

    #[test]
    fn secondary_normal_maps_are_reoriented_for_mirrored_uvs() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("Normal.png");
        image::RgbImage::from_pixel(2, 2, image::Rgb([204, 128, 230]))
            .save(&source)
            .unwrap();
        let mut doc = scene();
        for t in &mut doc.triangles {
            t.uv1 = Some(t.uv.map(|[u, v]| [1. - u, v]));
        }
        assets::attach_texture(&mut doc.materials[0], "geometry_normal", &source).unwrap();
        doc.materials[0]["inputs"]["geometry_normal"]["texture"]["texcoord"] = json!(1);
        let result = bake(&doc, &meshes(&doc), temp.path(), false);
        let baked = image(&result["materials"][0]["inputs"]["geometry_normal"], 0);
        assert!(baked.get_pixel(0, 0).0[0] < 0.5);
        assert!(baked.get_pixel(0, 0).0[2] > 0.5);
    }

    #[test]
    #[ignore = "Set BEAVER_PAINTER_QA_PROJECT and BEAVER_PAINTER_QA_OUTPUT to bake a saved real project"]
    fn bake_saved_project_for_painter_validation() {
        let source = std::env::var_os("BEAVER_PAINTER_QA_PROJECT").unwrap();
        let folder = PathBuf::from(std::env::var_os("BEAVER_PAINTER_QA_OUTPUT").unwrap());
        fs::create_dir_all(&folder).unwrap();
        let (doc, _) = Document::load(Path::new(&source)).unwrap();
        let meshes = meshes(&doc);
        let udim = crate::send::painter::uses_udims(&meshes);
        let result = bake(&doc, &meshes, &folder, udim);
        println!(
            "Prepared {} materials at {}",
            result["materials"].as_array().unwrap().len(),
            folder.display()
        );
    }
}
