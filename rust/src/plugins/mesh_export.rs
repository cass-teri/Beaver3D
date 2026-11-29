//! Save a rebuilt model (see [`crate::rebuilt`]) with its quads and UVs, as
//! Auto Retopology and Auto UV leave it.
//!
//! USD is written as text by Beaver3D itself: one Mesh with face-varying
//! normals and UVs (`st`, and `st1` for a second set), vertex colours as
//! `displayColor`, and a GeomSubset per material, each bound to a Material
//! with an OpenPBR shader (and a UsdPreviewSurface for other applications)
//! carrying the material's constant values in linear Rec.709. `.usdc` is
//! converted from that text by the bundled OpenUSD runtime. Points are in
//! scene space, Y up, in metres, so Beaver3D imports the file where the model
//! is now. Texture maps are not written. OBJ keeps the polygons, UVs and
//! normals, grouped by material name.

use crate::{
    document::*,
    models::Model,
    rebuilt::{self, Mesh},
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    io::Write as _,
    path::{Path, PathBuf},
};

/// OpenPBR inputs written to USD, with whether each is a colour. Normals and
/// tangents only make sense connected to maps, so they are left out.
const INPUTS: [(&str, bool); 37] = [
    ("base_weight", false),
    ("base_color", true),
    ("base_diffuse_roughness", false),
    ("base_metalness", false),
    ("specular_weight", false),
    ("specular_color", true),
    ("specular_roughness", false),
    ("specular_roughness_anisotropy", false),
    ("specular_ior", false),
    ("transmission_weight", false),
    ("transmission_color", true),
    ("transmission_depth", false),
    ("transmission_scatter", true),
    ("transmission_scatter_anisotropy", false),
    ("transmission_dispersion_scale", false),
    ("transmission_dispersion_abbe_number", false),
    ("subsurface_weight", false),
    ("subsurface_color", true),
    ("subsurface_radius", false),
    ("subsurface_radius_scale", true),
    ("subsurface_scatter_anisotropy", false),
    ("fuzz_weight", false),
    ("fuzz_color", true),
    ("fuzz_roughness", false),
    ("coat_weight", false),
    ("coat_color", true),
    ("coat_roughness", false),
    ("coat_roughness_anisotropy", false),
    ("coat_ior", false),
    ("coat_darkening", false),
    ("thin_film_weight", false),
    ("thin_film_thickness", false),
    ("thin_film_ior", false),
    ("emission_luminance", false),
    ("emission_color", true),
    ("geometry_opacity", false),
    ("geometry_thin_walled", false),
];

/// UsdPreviewSurface inputs and the OpenPBR inputs they take.
const PREVIEW: [(&str, &str, bool); 5] = [
    ("diffuseColor", "base_color", true),
    ("metallic", "base_metalness", false),
    ("roughness", "specular_roughness", false),
    ("ior", "specular_ior", false),
    ("opacity", "geometry_opacity", false),
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Format {
    /// USD as text, in a `.usda` or `.usd` file.
    UsdText,
    /// Binary USD (crate), converted by the OpenUSD runtime.
    UsdBinary,
    Obj,
}

impl Format {
    pub(crate) fn of(path: &Path) -> Result<Self, String> {
        match path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("usda" | "usd") => Ok(Self::UsdText),
            Some("usdc") => Ok(Self::UsdBinary),
            Some("obj") => Ok(Self::Obj),
            _ => Err("Use a .usda, .usd, .usdc or .obj output path.".into()),
        }
    }
}

/// What to write: the rebuilt mesh at the model's current place.
pub(crate) struct Export<'a> {
    pub(crate) name: &'a str,
    /// The mesh, with material slots relative to the model.
    pub(crate) mesh: &'a Mesh,
    /// Current world position of each mesh vertex.
    pub(crate) positions: &'a [V3],
    /// The model's materials, in its own slot order.
    pub(crate) materials: Vec<&'a Value>,
    /// The tool and version that made it, for the file's notes.
    pub(crate) tool: &'a str,
}

impl<'a> Export<'a> {
    /// The rebuilt mesh of model `now` in `doc`, or `None` when it has none.
    pub(crate) fn of(
        doc: &'a Document,
        record: &'a rebuilt::Rebuilt,
        now: &'a Model,
        positions: &'a [V3],
        tool: &'a str,
    ) -> Self {
        Self {
            name: &now.name,
            mesh: &record.mesh,
            positions,
            materials: rebuilt::model_slots(doc, now.id)
                .into_iter()
                .map(|slot| &doc.materials[slot])
                .collect(),
            tool,
        }
    }

    fn material_name(&self, slot: usize) -> &str {
        self.materials
            .get(slot)
            .and_then(|m| m["name"].as_str())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or("Surface")
    }
}

/// Write `export` to `path` in the format its extension names, replacing an
/// existing file only when `replace` is set. Returns notes for the status
/// line, such as texture maps that were not written.
pub(crate) fn save(export: &Export<'_>, path: &Path, replace: bool) -> Result<String, String> {
    let format = Format::of(path)?;
    if !replace && path.exists() {
        return Err(format!("{} already exists.", path.display()));
    }
    let folder = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let error = |e: std::io::Error| e.to_string();
    // Closed temporary files beside the target, removed unless kept: OpenUSD
    // cannot replace a file that is still open on Windows.
    let temporary = |suffix: &str| {
        tempfile::Builder::new()
            .prefix(".beaver-export-")
            .suffix(suffix)
            .tempfile_in(folder)
            .map(tempfile::NamedTempFile::into_temp_path)
            .map_err(error)
    };
    let (temp, notes) = match format {
        Format::Obj => {
            let temp = temporary(".obj")?;
            write_obj(&temp, export).map_err(error)?;
            (temp, String::new())
        }
        Format::UsdText | Format::UsdBinary => {
            let (text, notes) = usda(export);
            let text_file = temporary(".usda")?;
            std::fs::write(&text_file, text).map_err(error)?;
            if format == Format::UsdText {
                (text_file, notes)
            } else {
                let binary = temporary(".usdc")?;
                to_binary(&text_file, &binary)?;
                (binary, notes)
            }
        }
    };
    if replace {
        temp.persist(path).map_err(|e| e.error.to_string())?;
    } else {
        temp.persist_noclobber(path)
            .map_err(|e| e.error.to_string())?;
    }
    Ok(notes)
}

/// Convert a `.usda` file to binary `.usdc` with the bundled OpenUSD runtime.
fn to_binary(source: &Path, target: &Path) -> Result<(), String> {
    const SCRIPT: &str = "import sys\nfrom pxr import Sdf\nlayer = Sdf.Layer.FindOrOpen(sys.argv[1])\nsys.exit(0 if layer and layer.Export(sys.argv[2]) else 1)\n";
    let output = crate::process::background_command(crate::usd::python()?)
        .arg("-c")
        .arg(SCRIPT)
        .arg(source)
        .arg(target)
        .output()
        .map_err(|e| format!("Could not start OpenUSD: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let detail = String::from_utf8_lossy(&output.stderr);
        Err(format!(
            "OpenUSD could not write the .usdc file. {}",
            detail.lines().last().unwrap_or("")
        ))
    }
}

/// A file dialog for exporting `name`, USD first.
pub(crate) fn dialog(name: &str, suffix: &str) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter("USD", &["usda", "usd", "usdc"])
        .add_filter("Wavefront OBJ", &["obj"])
        .set_file_name(format!("{name} {suffix}.usda"))
        .save_file()
}

/// A USD identifier for `name`: letters, digits and underscores, not
/// starting with a digit, and not already in `taken`.
fn identifier(name: &str, taken: &mut HashSet<String>) -> String {
    let mut base: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if base.trim_matches('_').is_empty() {
        base = "Surface".into();
    }
    if base.starts_with(|c: char| c.is_ascii_digit()) {
        base.insert(0, '_');
    }
    let mut candidate = base.clone();
    let mut n = 2;
    while !taken.insert(candidate.clone()) {
        candidate = format!("{base}_{n}");
        n += 1;
    }
    candidate
}

/// A USD string literal.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Append a USD array of `items`, each written by `item`.
fn array<T>(
    out: &mut String,
    items: impl IntoIterator<Item = T>,
    mut item: impl FnMut(&mut String, T),
) {
    out.push('[');
    for (i, value) in items.into_iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        item(out, value);
    }
    out.push(']');
}

fn tuple(out: &mut String, values: &[f32]) {
    out.push('(');
    for (i, v) in values.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "{v}");
    }
    out.push(')');
}

/// Corner values with an index for each corner, sharing equal values.
fn indexed<const N: usize>(values: impl Iterator<Item = [f32; N]>) -> (Vec<[f32; N]>, Vec<u32>) {
    let mut unique = Vec::new();
    let mut index: HashMap<[u32; N], u32> = HashMap::new();
    let indices = values
        .map(|v| {
            *index.entry(v.map(f32::to_bits)).or_insert_with(|| {
                unique.push(v);
                unique.len() as u32 - 1
            })
        })
        .collect();
    (unique, indices)
}

/// The USD text for `export`, and notes about what it leaves out.
pub(crate) fn usda(export: &Export<'_>) -> (String, String) {
    let mesh = export.mesh;
    let corners = || {
        mesh.polygons
            .iter()
            .flat_map(|p| p.corners[..p.sides as usize].iter())
    };
    let mut taken = HashSet::new();
    let root = identifier(export.name, &mut taken);
    let mut out = String::with_capacity(mesh.polygons.len() * 160 + 4096);
    let _ = write!(
        out,
        "#usda 1.0\n(\n    defaultPrim = {}\n    doc = {}\n    metersPerUnit = 1\n    upAxis = \"Y\"\n)\n\n",
        quoted(&root),
        quoted(&format!("{} from Beaver3D {}", export.name, export.tool)),
    );
    let _ = write!(
        out,
        "def Xform {} (\n    kind = \"component\"\n    displayName = {}\n)\n{{\n",
        quoted(&root),
        quoted(export.name)
    );
    // Materials used by the mesh, in slot order, with their prim names.
    let mut used: Vec<usize> = mesh.polygons.iter().map(|p| p.material).collect();
    used.sort_unstable();
    used.dedup();
    let mut material_names = HashSet::new();
    let names: HashMap<usize, String> = used
        .iter()
        .map(|&slot| {
            (
                slot,
                identifier(export.material_name(slot), &mut material_names),
            )
        })
        .collect();
    let binding = |slot: usize| format!("</{root}/Materials/{}>", names[&slot]);

    let (mut min, mut max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for p in export.positions {
        for i in 0..3 {
            min[i] = min[i].min(p[i]);
            max[i] = max[i].max(p[i]);
        }
    }
    out.push_str("    def Mesh \"Mesh\" (\n        prepend apiSchemas = [\"MaterialBindingAPI\"]\n    )\n    {\n");
    out.push_str("        float3[] extent = ");
    array(&mut out, [min, max], |o, p| tuple(o, &p));
    out.push_str("\n        int[] faceVertexCounts = ");
    array(&mut out, mesh.polygons.iter(), |o, p| {
        let _ = write!(o, "{}", p.sides);
    });
    out.push_str("\n        int[] faceVertexIndices = ");
    array(
        &mut out,
        mesh.polygons.iter().flat_map(|p| p.vertices()),
        |o, v| {
            let _ = write!(o, "{v}");
        },
    );
    if used.len() == 1 {
        let _ = write!(out, "\n        rel material:binding = {}", binding(used[0]));
    }
    out.push_str("\n        normal3f[] normals = ");
    array(&mut out, corners(), |o, c| tuple(o, &c.normal));
    out.push_str(
        " (\n            interpolation = \"faceVarying\"\n        )\n        point3f[] points = ",
    );
    array(&mut out, export.positions, |o, p| tuple(o, p));
    if corners().all(|c| c.color.is_some()) {
        let linear = |c: u32| {
            [16, 8, 0]
                .map(|shift| crate::assets::srgb_to_linear(((c >> shift) & 255) as f32 / 255.))
        };
        out.push_str("\n        color3f[] primvars:displayColor = ");
        array(&mut out, corners(), |o, c| {
            tuple(o, &linear(c.color.unwrap_or_default()))
        });
        out.push_str(" (\n            interpolation = \"faceVarying\"\n        )");
    }
    let mut sets = vec![("st", indexed(corners().map(|c| c.uv)))];
    if corners().all(|c| c.uv1.is_some()) {
        sets.push(("st1", indexed(corners().map(|c| c.uv1.unwrap_or_default()))));
    }
    for (name, (values, indices)) in &sets {
        let _ = write!(out, "\n        texCoord2f[] primvars:{name} = ");
        array(&mut out, values, |o, uv| tuple(o, uv));
        let _ = write!(
            out,
            " (\n            interpolation = \"faceVarying\"\n        )\n        int[] primvars:{name}:indices = "
        );
        array(&mut out, indices, |o, i| {
            let _ = write!(o, "{i}");
        });
    }
    out.push_str("\n        uniform token subdivisionScheme = \"none\"\n");
    if used.len() > 1 {
        out.push_str(
            "        uniform token subsetFamily:materialBind:familyType = \"partition\"\n",
        );
        for &slot in &used {
            let _ = write!(
                out,
                "\n        def GeomSubset {} (\n            prepend apiSchemas = [\"MaterialBindingAPI\"]\n            displayName = {}\n        )\n        {{\n            uniform token elementType = \"face\"\n            uniform token familyName = \"materialBind\"\n            int[] indices = ",
                quoted(&names[&slot]),
                quoted(export.material_name(slot)),
            );
            array(
                &mut out,
                mesh.polygons
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.material == slot),
                |o, (i, _)| {
                    let _ = write!(o, "{i}");
                },
            );
            let _ = write!(
                out,
                "\n            rel material:binding = {}\n        }}\n",
                binding(slot)
            );
        }
    }
    out.push_str("    }\n\n    def Scope \"Materials\"\n    {\n");
    let mut textured = 0;
    for &slot in &used {
        let name = &names[&slot];
        let inputs = &export.materials.get(slot).copied().unwrap_or(&Value::Null)["inputs"];
        let value = |key: &str| -> Option<[f32; 3]> {
            let input = &inputs[key];
            if input.get("texture").is_some() {
                return None;
            }
            let v = input["value"].as_array()?;
            let mut out = [0.; 3];
            for (o, c) in out.iter_mut().zip(v) {
                *o = c.as_f64().filter(|c| c.is_finite())? as f32;
            }
            Some(out)
        };
        textured += INPUTS
            .iter()
            .filter(|(key, _)| inputs[*key].get("texture").is_some())
            .count();
        let path = format!("/{root}/Materials/{name}");
        let _ = write!(
            out,
            "        def Material {} (\n            displayName = {}\n        )\n        {{\n            token outputs:mtlx:surface.connect = <{path}/OpenPBR.outputs:surface>\n            token outputs:surface.connect = <{path}/Preview.outputs:surface>\n\n            def Shader \"OpenPBR\"\n            {{\n                uniform token info:id = \"ND_open_pbr_surface_surfaceshader\"\n",
            quoted(name),
            quoted(export.material_name(slot)),
        );
        for (key, color) in INPUTS {
            let Some(v) = value(key) else {
                continue;
            };
            if key == "geometry_thin_walled" {
                let _ = writeln!(
                    out,
                    "                bool inputs:{key} = {}",
                    u8::from(v[0] > 0.5)
                );
            } else if color {
                let _ = write!(out, "                color3f inputs:{key} = ");
                tuple(&mut out, &v);
                out.push_str(
                    " (\n                    colorSpace = \"lin_rec709\"\n                )\n",
                );
            } else {
                let _ = writeln!(out, "                float inputs:{key} = {}", v[0]);
            }
        }
        out.push_str("                token outputs:surface\n            }\n\n            def Shader \"Preview\"\n            {\n                uniform token info:id = \"UsdPreviewSurface\"\n");
        for (key, source, color) in PREVIEW {
            let Some(v) = value(source) else {
                continue;
            };
            if color {
                let _ = write!(out, "                color3f inputs:{key} = ");
                tuple(&mut out, &v);
                out.push('\n');
            } else {
                let _ = writeln!(out, "                float inputs:{key} = {}", v[0]);
            }
        }
        out.push_str("                token outputs:surface\n            }\n        }\n");
    }
    out.push_str("    }\n}\n");
    let notes = match textured {
        0 => String::new(),
        1 => "1 texture map was not written; its input keeps the default.".into(),
        n => format!("{n} texture maps were not written; their inputs keep the defaults."),
    };
    (out, notes)
}

/// Polygonal OBJ with per-corner UVs and normals, grouped by material.
pub(crate) fn write_obj(path: &Path, export: &Export<'_>) -> std::io::Result<()> {
    let clean = |s: &str| -> String {
        let s: String = s
            .chars()
            .map(|c| if c.is_whitespace() { '_' } else { c })
            .collect();
        if s.is_empty() { "Surface".into() } else { s }
    };
    let mesh = export.mesh;
    let mut out = std::io::BufWriter::new(std::fs::File::create(path)?);
    writeln!(out, "# Beaver3D {}", export.tool)?;
    writeln!(out, "o {}", clean(export.name))?;
    for p in export.positions {
        writeln!(out, "v {} {} {}", p[0], p[1], p[2])?;
    }
    let mut uvs: HashMap<[u32; 2], usize> = HashMap::new();
    let mut normals: HashMap<[u32; 3], usize> = HashMap::new();
    let mut corners: Vec<(usize, usize)> = Vec::new();
    for polygon in &mesh.polygons {
        for corner in &polygon.corners[..polygon.sides as usize] {
            let next = uvs.len() + 1;
            let uv = *uvs.entry(corner.uv.map(f32::to_bits)).or_insert_with(|| {
                let _ = writeln!(out, "vt {} {}", corner.uv[0], corner.uv[1]);
                next
            });
            let next = normals.len() + 1;
            let normal = *normals
                .entry(corner.normal.map(f32::to_bits))
                .or_insert_with(|| {
                    let n = corner.normal;
                    let _ = writeln!(out, "vn {} {} {}", n[0], n[1], n[2]);
                    next
                });
            corners.push((uv, normal));
        }
    }
    let mut order: Vec<usize> = (0..mesh.polygons.len()).collect();
    order.sort_by_key(|&i| mesh.polygons[i].material);
    let mut offsets = Vec::with_capacity(mesh.polygons.len());
    let mut offset = 0;
    for polygon in &mesh.polygons {
        offsets.push(offset);
        offset += polygon.sides as usize;
    }
    let mut current = None;
    for i in order {
        let polygon = &mesh.polygons[i];
        if current != Some(polygon.material) {
            current = Some(polygon.material);
            writeln!(
                out,
                "usemtl {}",
                clean(export.material_name(polygon.material))
            )?;
        }
        write!(out, "f")?;
        for (c, &v) in polygon.vertices().iter().enumerate() {
            let (uv, normal) = corners[offsets[i] + c];
            write!(out, " {}/{uv}/{normal}", v + 1)?;
        }
        writeln!(out)?;
    }
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rebuilt::{Corner, Polygon};
    use serde_json::json;

    /// Two quads side by side, one per material.
    fn strip() -> (Mesh, Vec<Value>) {
        let corner = |u: f32, v: f32| Corner {
            normal: [0., 0., 1.],
            uv: [u, v],
            uv1: Some([v, u]),
            color: Some(0xff8000),
        };
        let mesh = Mesh {
            positions: vec![
                [0., 0., 0.],
                [1., 0., 0.],
                [1., 1., 0.],
                [0., 1., 0.],
                [2., 0., 0.],
                [2., 1., 0.],
            ],
            polygons: vec![
                Polygon {
                    vertices: [0, 1, 2, 3],
                    sides: 4,
                    corners: [
                        corner(0., 0.),
                        corner(0.5, 0.),
                        corner(0.5, 1.),
                        corner(0., 1.),
                    ],
                    material: 0,
                },
                Polygon {
                    vertices: [1, 4, 5, 2],
                    sides: 4,
                    corners: [
                        corner(0.5, 0.),
                        corner(1., 0.),
                        corner(1., 1.),
                        corner(0.5, 1.),
                    ],
                    material: 1,
                },
            ],
        };
        let mut copper = material("Burnished copper", [0.55, 0.19, 0.075], 0.85, 0.3);
        copper["inputs"]["geometry_thin_walled"] = json!({"value": [1., 1., 1.]});
        let mut painted = material("Painted \"steel\"", [0.2, 0.3, 0.4], 0., 0.5);
        painted["inputs"]["base_color"]["texture"] = json!({"data": ""});
        (mesh, vec![copper, painted])
    }

    #[test]
    fn usd_text_has_polygons_uvs_subsets_and_materials() {
        let (mesh, materials) = strip();
        let export = Export {
            name: "2 Cards",
            mesh: &mesh,
            positions: &mesh.positions,
            materials: materials.iter().collect(),
            tool: "Auto UV 1.0.0",
        };
        let (text, notes) = usda(&export);
        assert!(text.starts_with("#usda 1.0\n"));
        assert!(text.contains("defaultPrim = \"_2_Cards\""), "{text}");
        assert!(text.contains("int[] faceVertexCounts = [4, 4]"));
        assert!(text.contains("int[] faceVertexIndices = [0, 1, 2, 3, 1, 4, 5, 2]"));
        // Shared corner UVs are stored once.
        assert!(text.contains(
            "texCoord2f[] primvars:st = [(0, 0), (0.5, 0), (0.5, 1), (0, 1), (1, 0), (1, 1)]"
        ));
        assert!(text.contains("int[] primvars:st:indices = [0, 1, 2, 3, 1, 4, 5, 2]"));
        assert!(text.contains("primvars:st1"));
        assert!(text.contains("primvars:displayColor"));
        assert!(text.contains("def GeomSubset \"Burnished_copper\""));
        assert!(text.contains("def GeomSubset \"Painted__steel_\""));
        assert!(text.contains("displayName = \"Painted \\\"steel\\\"\""));
        assert!(text.contains(
            "color3f inputs:base_color = (0.55, 0.19, 0.075) (\n                    colorSpace = \"lin_rec709\""
        ));
        assert!(text.contains("bool inputs:geometry_thin_walled = 1"));
        // The textured input is left at its default, and said so.
        assert_eq!(text.matches("inputs:base_color =").count(), 1);
        assert!(notes.contains("1 texture map"), "{notes}");
        assert_eq!(text.matches('{').count(), text.matches('}').count());
    }

    /// Through OpenUSD and Beaver3D's own importer, as text and as binary.
    #[test]
    fn usd_files_import_back_with_uvs_and_materials() {
        let (mesh, materials) = strip();
        let export = Export {
            name: "Cards",
            mesh: &mesh,
            positions: &mesh.positions,
            materials: materials.iter().collect(),
            tool: "Auto UV 1.0.0",
        };
        let folder = tempfile::tempdir().unwrap();
        for name in ["cards.usda", "cards.usdc"] {
            let path = folder.path().join(name);
            save(&export, &path, false).unwrap();
            let scene = crate::usd::import_request(
                &path,
                None,
                &json!({}),
                &std::sync::atomic::AtomicBool::new(false),
                &std::sync::Mutex::new(String::new()),
            )
            .unwrap_or_else(|e| panic!("{name}: {e}"));
            let doc = scene.doc;
            assert_eq!(doc.triangles.len(), 4, "{name}");
            let named = |n: &str| {
                doc.materials
                    .iter()
                    .position(|m| m["name"] == n)
                    .unwrap_or_else(|| panic!("{name}: no material {n}"))
            };
            let (copper, steel) = (named("Burnished_copper"), named("Painted__steel_"));
            // Colours come back exactly: they were marked linear Rec.709.
            let color = input(&doc.materials[copper], "base_color", [0.; 3]);
            for (got, want) in color.iter().zip([0.55, 0.19, 0.075]) {
                assert!((got - want).abs() < 1e-5, "{name}: {color:?}");
            }
            assert_eq!(
                input(&doc.materials[copper], "geometry_thin_walled", [0.; 3])[0],
                1.
            );
            assert_eq!(
                input(&doc.materials[copper], "base_metalness", [0.; 3])[0],
                0.85
            );
            for t in &doc.triangles {
                // Every corner keeps its UV: on the left card u is half of x.
                let left = t.material == copper;
                assert!(left || t.material == steel, "{name}");
                for (p, uv) in t.positions.iter().zip(t.uv) {
                    assert!((uv[0] - p[0] * 0.5).abs() < 1e-6 && (uv[1] - p[1]).abs() < 1e-6);
                    assert!(if left { p[0] <= 1. } else { p[0] >= 1. }, "{name}");
                }
            }
        }
    }

    #[test]
    fn saving_respects_the_extension_and_existing_files() {
        let (mesh, materials) = strip();
        let export = Export {
            name: "Cards",
            mesh: &mesh,
            positions: &mesh.positions,
            materials: materials.iter().collect(),
            tool: "Auto UV 1.0.0",
        };
        let folder = tempfile::tempdir().unwrap();
        let usd = folder.path().join("cards.usda");
        save(&export, &usd, false).unwrap();
        assert!(
            std::fs::read_to_string(&usd)
                .unwrap()
                .starts_with("#usda 1.0")
        );
        assert!(save(&export, &usd, false).is_err());
        save(&export, &usd, true).unwrap();
        let obj = folder.path().join("cards.obj");
        save(&export, &obj, false).unwrap();
        let text = std::fs::read_to_string(&obj).unwrap();
        assert!(
            text.contains("usemtl Burnished_copper") && text.contains("usemtl Painted_\"steel\"")
        );
        assert!(save(&export, &folder.path().join("cards.fbx"), false).is_err());
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 2);
    }
}
