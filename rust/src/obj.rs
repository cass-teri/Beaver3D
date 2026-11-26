//! Wavefront OBJ meshes and their MTL material libraries.
use crate::{document::*, mesh_import::*};
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path};

pub(crate) fn load(path: &Path) -> Result<(Document, Vec<String>), String> {
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let name = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    parse(&decode_text(&bytes), name, path.parent())
}

/// Parses OBJ text. Material libraries and maps are read relative to
/// `directory`; without one, every face uses a neutral surface.
pub(crate) fn parse(
    text: &str,
    name: String,
    directory: Option<&Path>,
) -> Result<(Document, Vec<String>), String> {
    let mut warnings = Warnings::default();
    let mut positions: Vec<V3> = Vec::new();
    let mut colors: Option<Vec<u32>> = None;
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut normals: Vec<V3> = Vec::new();
    let mut libraries: Vec<String> = Vec::new();
    let mut slots: Vec<Option<String>> = Vec::new();
    let mut slot_index: HashMap<Option<String>, usize> = HashMap::new();
    let mut current: Option<String> = None;
    let mut smoothing = 0u32;
    let mut builder = MeshBuilder::default();
    let mut corners = Vec::new();
    let mut skipped = (0usize, 0usize);
    let mut continued = String::new();
    for (line_no, raw) in text.lines().enumerate() {
        if let Some(head) = raw.trim_end().strip_suffix('\\') {
            continued.push_str(head);
            continued.push(' ');
            continue;
        }
        let joined;
        let line = if continued.is_empty() {
            raw
        } else {
            continued.push_str(raw);
            joined = std::mem::take(&mut continued);
            &joined
        };
        let line = line.split('#').next().unwrap_or("");
        let mut words = line.split_whitespace();
        let Some(keyword) = words.next() else {
            continue;
        };
        let rest = || line.trim_start()[keyword.len()..].trim();
        let numbers = |minimum: usize| -> Result<Vec<f32>, String> {
            let values = line
                .split_whitespace()
                .skip(1)
                .map(number)
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| format!("Invalid OBJ number at line {}", line_no + 1))?;
            if values.len() < minimum {
                return Err(format!("Incomplete OBJ vertex at line {}", line_no + 1));
            }
            Ok(values)
        };
        match keyword {
            "v" => {
                let v = numbers(3)?;
                positions.push([v[0], v[1], v[2]]);
                let rgb = match v.len() {
                    6 => Some([v[3], v[4], v[5]]),
                    7 => Some([v[4], v[5], v[6]]),
                    _ => None,
                };
                if let Some(mut rgb) = rgb {
                    if rgb.iter().any(|&c| c > 1.) {
                        rgb = rgb.map(|c| c / 255.);
                    }
                    let colors = colors.get_or_insert_with(|| vec![0xffffff; positions.len() - 1]);
                    colors.push(pack_color(rgb));
                } else if let Some(colors) = &mut colors {
                    colors.push(0xffffff);
                }
            }
            "vt" => {
                let v = numbers(1)?;
                uvs.push([v[0], v.get(1).copied().unwrap_or(0.)]);
            }
            "vn" => {
                let v = numbers(3)?;
                normals.push([v[0], v[1], v[2]]);
            }
            "f" | "fo" => {
                corners.clear();
                for token in words {
                    let mut parts = token.split('/');
                    let position = resolve(parts.next().unwrap_or(""), positions.len())
                        .ok_or("OBJ index out of bounds")?;
                    let mut optional = |part: Option<&str>, len: usize, what: &str| {
                        let part = part.filter(|s| !s.is_empty())?;
                        let index = resolve(part, len);
                        if index.is_none() {
                            warnings.add(format!(
                                "Some faces refer to missing texture coordinates or normals ({what}); those values were ignored"
                            ));
                        }
                        index
                    };
                    let uv = optional(parts.next(), uvs.len(), "vt");
                    let normal = optional(parts.next(), normals.len(), "vn");
                    corners.push(Corner {
                        position: positions[position],
                        normal: normal.map(|i| normals[i]),
                        uv: uv.map_or([0.; 2], |i| uvs[i]),
                        uv1: None,
                        color: colors.as_ref().map(|c| c[position]),
                        vertex: position,
                    });
                }
                if corners.len() < 3 {
                    warnings.add("Faces with fewer than three vertices were skipped");
                    continue;
                }
                let slot = *slot_index.entry(current.clone()).or_insert_with(|| {
                    slots.push(current.clone());
                    slots.len() - 1
                });
                builder.polygon(&corners, slot, smoothing);
            }
            "s" => {
                smoothing = match words.next() {
                    Some("off") | None => 0,
                    Some(group) => group.parse().unwrap_or(1),
                };
            }
            "usemtl" => current = Some(rest().to_owned()).filter(|s| !s.is_empty()),
            "mtllib" => libraries.push(rest().to_owned()),
            "l" => skipped.0 += 1,
            "p" => skipped.1 += 1,
            "vp" | "cstype" | "curv" | "curv2" | "surf" => {
                warnings.add("Free-form curves and surfaces are not supported and were skipped")
            }
            _ => {}
        }
    }
    if skipped != (0, 0) {
        warnings.add(format!(
            "{} line and {} point elements were skipped; only faces are imported",
            skipped.0, skipped.1
        ));
    }
    let (triangles, degenerate) = builder.finish();
    if degenerate > 0 {
        warnings.add(format!("{degenerate} zero-area triangles were skipped"));
    }
    let mut library = MaterialLibrary::default();
    let mut textures = TextureLibrary::new(directory.into_iter().map(Path::to_owned).collect());
    if let Some(directory) = directory {
        for reference in &libraries {
            library.load(directory, reference, &mut warnings);
        }
    } else if !libraries.is_empty() {
        warnings.add("Material libraries are only read when importing an OBJ file");
    }
    let colored = colors.is_some();
    let materials = slots
        .iter()
        .map(|slot| match slot {
            None => material(
                "Imported surface",
                [if colored { 1. } else { 0.5 }; 3],
                0.,
                0.4,
            ),
            Some(name) => match library.get(name) {
                Some(mtl) => mtl.build(&mut textures, &mut warnings),
                None => {
                    if directory.is_some() && !libraries.is_empty() {
                        warnings.add(format!(
                            "Material {name} is not defined in a material library"
                        ));
                    }
                    material(name, [0.5; 3], 0., 0.4)
                }
            },
        })
        .collect();
    textures.report(&mut warnings);
    if triangles.is_empty() && skipped != (0, 0) {
        return Err(
            "The OBJ file contains only lines or points; Beaver3D renders polygon faces.".into(),
        );
    }
    let document = document(name, materials, triangles, "OBJ")?;
    Ok((document, warnings.into_vec()))
}

/// A number, or its longest numeric prefix as other readers accept ("3.1+e2").
fn number(word: &str) -> Option<f32> {
    word.parse().ok().or_else(|| {
        (1..word.len())
            .rev()
            .filter(|&end| word.is_char_boundary(end))
            .find_map(|end| word[..end].parse().ok())
    })
}

/// 1-based or negative (relative) OBJ index to a 0-based one.
fn resolve(token: &str, len: usize) -> Option<usize> {
    let value = token.parse::<isize>().ok()?;
    let index = if value < 0 {
        len as isize + value
    } else {
        value - 1
    };
    (0..len as isize).contains(&index).then_some(index as usize)
}

#[derive(Default)]
struct MaterialLibrary {
    materials: Vec<Mtl>,
    by_name: HashMap<String, usize>,
}

impl MaterialLibrary {
    fn get(&self, name: &str) -> Option<&Mtl> {
        self.by_name
            .get(name)
            .or_else(|| self.by_name.get(&name.to_lowercase()))
            .map(|&i| &self.materials[i])
    }

    fn load(&mut self, directory: &Path, reference: &str, warnings: &mut Warnings) {
        // Names may contain spaces, or several libraries may share one line.
        let reference = reference.trim_matches('"');
        let mut lookup = TextureLibrary::new(vec![directory.to_owned()]);
        let candidates: Vec<&str> = if lookup.find(reference).is_some() {
            vec![reference]
        } else {
            reference.split_whitespace().collect()
        };
        for candidate in candidates {
            match lookup.find(candidate).map(std::fs::read) {
                Some(Ok(bytes)) => self.parse(&decode_text(&bytes)),
                Some(Err(error)) => warnings.add(format!("{candidate}: {error}")),
                None => warnings.add(format!("Missing material library {candidate}")),
            }
        }
    }

    fn parse(&mut self, text: &str) {
        let blender = text
            .lines()
            .take(3)
            .any(|line| line.starts_with('#') && line.contains("Blender"));
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            let mut words = line.split_whitespace();
            let Some(keyword) = words.next() else {
                continue;
            };
            let keyword = keyword.to_ascii_lowercase();
            let rest = line[keyword.len()..].trim();
            if keyword == "newmtl" {
                let name = rest.to_owned();
                let index = self.materials.len();
                self.by_name.entry(name.to_lowercase()).or_insert(index);
                self.by_name.insert(name.clone(), index);
                self.materials.push(Mtl {
                    name,
                    blender,
                    ..Default::default()
                });
                continue;
            }
            let Some(m) = self.materials.last_mut() else {
                continue;
            };
            let numbers: Vec<f32> = words.map_while(|w| w.parse().ok()).collect();
            let scalar = numbers.first().copied();
            let color = match numbers.len() {
                0 => None,
                1 | 2 => Some([numbers[0]; 3]),
                _ => Some([numbers[0], numbers[1], numbers[2]]),
            };
            match keyword.as_str() {
                "ka" => m.ka = color,
                "kd" => m.kd = color,
                "ks" => m.ks = color,
                "ke" => m.ke = color,
                "tf" => m.tf = color,
                "ns" => m.ns = scalar,
                "ni" => m.ni = scalar,
                "d" => m.d = scalar,
                "tr" => m.tr = scalar,
                "illum" => m.illum = scalar.map(|v| v as i32),
                "pr" => m.pr = scalar,
                "pm" => m.pm = scalar,
                "ps" => m.ps = scalar,
                "pc" => m.pc = scalar,
                "pcr" => m.pcr = scalar,
                "aniso" => m.aniso = scalar,
                k if k.starts_with("map_")
                    || matches!(k, "bump" | "norm" | "disp" | "decal" | "refl") =>
                {
                    if let Some(map) = MapRef::parse(rest) {
                        m.maps.push((keyword, map));
                    }
                }
                _ => {}
            }
        }
    }
}

#[derive(Default)]
struct Mtl {
    name: String,
    /// Written by Blender, whose MTL conventions differ slightly.
    blender: bool,
    ka: Option<V3>,
    kd: Option<V3>,
    ks: Option<V3>,
    ke: Option<V3>,
    tf: Option<V3>,
    ns: Option<f32>,
    ni: Option<f32>,
    d: Option<f32>,
    tr: Option<f32>,
    illum: Option<i32>,
    pr: Option<f32>,
    pm: Option<f32>,
    ps: Option<f32>,
    pc: Option<f32>,
    pcr: Option<f32>,
    aniso: Option<f32>,
    maps: Vec<(String, MapRef)>,
}

struct MapRef {
    file: String,
    placement: MapPlacement,
    channel: Option<usize>,
    bump: f32,
}

impl MapRef {
    /// `map_Kd -o 0.5 0.5 -s 2 2 textures/wood grain.png`: options first, then the file.
    fn parse(arguments: &str) -> Option<Self> {
        let words: Vec<&str> = arguments.split_whitespace().collect();
        let mut map = Self {
            file: String::new(),
            placement: MapPlacement::default(),
            channel: None,
            bump: 1.,
        };
        let mut i = 0;
        while i < words.len() && words[i].starts_with('-') && words[i].len() > 1 {
            let option = words[i].to_ascii_lowercase();
            i += 1;
            let numbers: Vec<f32> = words[i..]
                .iter()
                .take(3)
                .map_while(|w| w.parse().ok())
                .collect();
            match option.as_str() {
                "-o" | "-s" | "-t" => {
                    let count = numbers.len().min(3);
                    if count > 0 {
                        let uv = [
                            numbers[0],
                            numbers.get(1).copied().unwrap_or(if option == "-s" {
                                numbers[0]
                            } else {
                                0.
                            }),
                        ];
                        match option.as_str() {
                            "-o" => map.placement.offset = uv,
                            "-s" => map.placement.scale = uv,
                            _ => {}
                        }
                    }
                    i += count;
                }
                "-mm" => i += numbers.len().min(2),
                "-bm" => {
                    map.bump = numbers.first().copied().unwrap_or(1.);
                    i += numbers.len().min(1);
                }
                "-imfchan" => {
                    map.channel = words.get(i).and_then(|c| match *c {
                        "r" | "l" | "z" => Some(0),
                        "g" => Some(1),
                        "b" => Some(2),
                        "m" => Some(3),
                        _ => None,
                    });
                    i += 1;
                }
                // Options with one word argument: -blendu on, -clamp on, -type sphere, …
                _ => i += 1,
            }
        }
        map.file = words.get(i..)?.join(" ");
        (!map.file.is_empty()).then_some(map)
    }
}

const GLASS_ILLUMINATION: [i32; 4] = [4, 6, 7, 9];

impl Mtl {
    fn build(&self, textures: &mut TextureLibrary, warnings: &mut Warnings) -> Value {
        let roughness = self.pr.unwrap_or_else(|| {
            self.ns.map_or(0.5, |ns| {
                if self.blender {
                    // Inverse of Blender's MTL writer, so its round trips agree.
                    1. - (ns.clamp(0., 1000.) / 1000.).sqrt()
                } else {
                    phong_roughness(ns as f64) as f32
                }
            })
        });
        let has_map = |key: &str| self.maps.iter().any(|(k, _)| k == key);
        // Without Pm, Blender writes metals as illum 3 and reads Ka as metalness.
        let metalness = self.pm.or_else(|| {
            self.illum
                .filter(|i| matches!(i, 3 | 5 | 8))
                .and(self.ka)
                .map(|ka| ka.iter().sum::<f32>() / 3.)
        });
        let mut value = material(
            &self.name,
            self.kd.unwrap_or([0.8; 3]).map(|v| v.clamp(0., 1.)),
            metalness.unwrap_or(0.).clamp(0., 1.),
            roughness.clamp(0., 1.),
        );
        if self.ks.is_some_and(|ks| ks.iter().all(|&v| v <= 1e-4)) && !has_map("map_ks") {
            value["inputs"]["specular_weight"] = constant(0.);
        }
        if let Some(ior) = self.ni.filter(|ior| *ior > 1. && *ior <= 3.) {
            value["inputs"]["specular_ior"] = constant(ior);
        }
        let opacity = match (self.d, self.tr) {
            (Some(d), _) => d,
            (None, Some(tr)) if tr < 0.999 => 1. - tr,
            (None, Some(_)) => {
                warnings.add(format!(
                    "{}: Tr 1 (fully transparent) was read as opaque",
                    self.name
                ));
                1.
            }
            _ => 1.,
        }
        .clamp(0., 1.);
        if opacity < 1. {
            if self.illum.is_some_and(|i| GLASS_ILLUMINATION.contains(&i)) {
                value["inputs"]["transmission_weight"] = constant(1. - opacity);
                if let Some(tf) = self.tf {
                    value["inputs"]["transmission_color"] =
                        json!({"value": tf.map(|v| v.clamp(0., 1.))});
                }
            } else {
                value["inputs"]["geometry_opacity"] = constant(opacity);
            }
        }
        let emission = self.ke.filter(|ke| ke.iter().any(|&v| v > 0.));
        if let Some(ke) = emission {
            value["inputs"]["emission_color"] = json!({"value": ke});
            value["inputs"]["emission_luminance"] = constant(1.);
        }
        // Blender writes every PBR extension value; keep only those in use.
        let coat = self.pc.filter(|&v| v > 0.);
        for (key, scalar) in [
            ("coat_weight", coat),
            ("coat_roughness", self.pcr.filter(|_| coat.is_some())),
            ("fuzz_weight", self.ps.filter(|&v| v > 0.)),
            (
                "specular_roughness_anisotropy",
                self.aniso.filter(|&v| v > 0.),
            ),
        ] {
            if let Some(v) = scalar {
                value["inputs"][key] = constant(v.clamp(0., 1.));
            }
        }
        for (keyword, map) in &self.maps {
            let target = match keyword.as_str() {
                "map_kd" => Some(("base_color", 4)),
                "map_ke" => Some(("emission_color", 4)),
                "map_pr" => Some(("specular_roughness", 0)),
                "map_pm" => Some(("base_metalness", 0)),
                "map_d" => Some(("geometry_opacity", 0)),
                "norm" | "map_norm" | "map_bump" | "bump" => Some(("geometry_normal", 4)),
                "map_ka" | "refl" | "map_refl" => None,
                other => {
                    let label = match other {
                        "map_ks" => "Specular color maps (map_Ks)",
                        "map_ns" => "Specular exponent maps (map_Ns)",
                        "disp" | "map_disp" => "Displacement maps (disp)",
                        "decal" => "Decal maps",
                        _ => "Some MTL maps",
                    };
                    warnings.add(format!("{label} are not imported"));
                    None
                }
            };
            let Some((key, default_channel)) = target else {
                continue;
            };
            let image = match textures.load(&map.file) {
                Some(Ok(image)) => image,
                Some(Err(error)) => {
                    warnings.add(format!("{}: {error}", self.name));
                    continue;
                }
                None => continue,
            };
            let channel =
                map.channel
                    .unwrap_or(if key == "geometry_opacity" && image.has_alpha() {
                        3
                    } else {
                        default_channel
                    });
            match key {
                "geometry_normal" => {
                    if (map.bump - 1.).abs() > 1e-3 {
                        warnings.add(format!(
                            "{}: normal map strength (-bm {}) is not applied",
                            self.name, map.bump
                        ));
                    }
                    if keyword == "norm" || keyword == "map_norm" {
                        value["inputs"]["geometry_normal"] =
                            image.input("geometry_normal", [1.; 3], 4, &map.placement);
                    } else {
                        let source = format!("{} {keyword}", self.name);
                        attach_normal_map(&mut value, &image, &map.placement, &source, warnings);
                    }
                    continue;
                }
                "emission_color" => {
                    value["inputs"]["emission_luminance"] = constant(1.);
                    let tint = emission.unwrap_or([1.; 3]);
                    value["inputs"][key] = image.input(key, tint, channel, &map.placement);
                }
                _ => value["inputs"][key] = image.input(key, [1.; 3], channel, &map.placement),
            }
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn materials_maps_and_concave_faces() {
        let temp = tempfile::tempdir().unwrap();
        let textures = temp.path().join("Textures");
        std::fs::create_dir(&textures).unwrap();
        let png = |path: &Path, rgba: [u8; 4]| {
            image::RgbaImage::from_pixel(4, 4, image::Rgba(rgba))
                .save(path)
                .unwrap();
        };
        png(&textures.join("Wood Color.png"), [200, 120, 60, 255]);
        png(&textures.join("normal.png"), [128, 128, 255, 255]);
        png(&textures.join("height.png"), [90, 90, 90, 255]);
        std::fs::write(
            temp.path().join("Shop Props.mtl"),
            "newmtl Wood\nKd 0.2 0.2 0.2\nNs 250\nKs 0 0 0\n\
             map_Kd -s 2 2 -o 0.5 0 C:\\Work\\Textures\\Wood Color.png\n\
             map_Bump -bm 1.0 textures/normal.png\n\
             newmtl Glass\nKd 1 1 1\nd 0.2\nillum 4\nNi 1.45\nTf 0.9 1 0.9\n\
             newmtl Decal\nmap_Kd missing.png\nbump height.png\nd 0.5\nKe 2 1 0\n",
        )
        .unwrap();
        let obj = "mtllib Shop Props.mtl\n\
            v 0 0 0\nv 2 0 0\nv 2 1 0\nv 1 1 0\nv 1 2 0\nv 0 2 0\n\
            vt 0 0\nvt 1 0\nvt 1 1\n\
            usemtl Wood\nf 1/1 2/2 3/3 4/3 5/3 6/3\n\
            usemtl Glass\nf 1 2 3\n\
            usemtl Decal\nf 1 3 \\\n 4\n\
            usemtl Unknown\nf -1 -2 -3\n";
        let path = temp.path().join("Shop.obj");
        std::fs::write(&path, obj).unwrap();
        let (doc, warnings) = load(&path).unwrap();
        assert_eq!(doc.name, "Shop");
        assert_eq!(doc.materials.len(), 4);
        assert_eq!(doc.triangles.len(), 4 + 1 + 1 + 1);
        let wood = &doc.materials[0];
        assert_eq!(wood["name"], "Wood");
        let base = &wood["inputs"]["base_color"];
        assert_eq!(base["value"], json!([1., 1., 1.]));
        assert_eq!(base["texture"]["filename"], "Wood Color.png");
        assert_eq!(base["texture"]["colorSpace"], "sRGB");
        assert_eq!(base["texture"]["scale"], json!([2., 2.]));
        assert_eq!(base["texture"]["offset"], json!([0.5, 0.]));
        assert_eq!(wood["inputs"]["geometry_normal"]["texture"]["channel"], 4);
        assert_eq!(wood["inputs"]["specular_weight"]["value"][0], 0.);
        let rough = input(wood, "specular_roughness", [0.; 3])[0];
        assert!((rough - phong_roughness(250.) as f32).abs() < 1e-6);
        let glass = &doc.materials[1];
        assert!((input(glass, "transmission_weight", [0.; 3])[0] - 0.8).abs() < 1e-6);
        assert!((input(glass, "specular_ior", [0.; 3])[0] - 1.45).abs() < 1e-6);
        assert!(glass["inputs"]["geometry_opacity"].is_null());
        let decal = &doc.materials[2];
        assert!((input(decal, "geometry_opacity", [1.; 3])[0] - 0.5).abs() < 1e-6);
        assert_eq!(input(decal, "emission_color", [0.; 3]), [2., 1., 0.]);
        assert!(decal["inputs"]["base_color"]["texture"].is_null());
        assert!(decal["inputs"]["geometry_normal"].is_null());
        assert!(
            warnings
                .iter()
                .any(|w| w.starts_with("Missing texture files") && w.contains("missing.png"))
        );
        assert!(warnings.iter().any(|w| w.contains("height (bump) map")));
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("Unknown is not defined"))
        );
        // The L-shaped face is ear-clipped: every triangle faces +Z.
        assert!(doc.triangles[..4].iter().all(|t| t.normals[0][2] > 0.99));
        let assets = crate::assets::SceneAssets::new(&doc);
        assert!(assets.warnings.is_empty(), "{:?}", assets.warnings);
    }

    #[test]
    fn vertex_colors_smoothing_and_lenient_indices() {
        let obj = "v 0 0 0 1 0 0\nv 1 0 0 0 1 0\nv 1 0 -1 0 0 1\nv 0 0 -1 1 1 1\n\
            v 0 1 0\nv 1 1 0\n\
            s 1\nf 1 2 3 4\nf 1 2 6 5\n\
            s off\nf 1/9 2/9 3/9\n";
        let (doc, warnings) = parse(obj, "Colored".into(), None).unwrap();
        assert_eq!(doc.triangles.len(), 5);
        assert_eq!(doc.triangles[0].colors.unwrap()[0], 0xff0000);
        assert_eq!(doc.triangles[2].colors.unwrap()[2], 0xffffff);
        assert_eq!(input(&doc.materials[0], "base_color", [0.; 3]), [1.; 3]);
        let shared = doc.triangles[0].normals[0];
        assert!(shared[1] > 0.6 && shared[2] > 0.6, "{shared:?}");
        assert_eq!(doc.triangles[4].normals[0], [0., 1., 0.]);
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("missing texture coordinates"))
        );
    }
}
