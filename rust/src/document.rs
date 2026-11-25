use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, path::Path};

pub type V3 = [f32; 3];
pub fn add(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] + b[i])
}
pub fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}
pub fn mul(a: V3, s: f32) -> V3 {
    a.map(|v| v * s)
}
pub fn dot(a: V3, b: V3) -> f32 {
    (0..3).map(|i| a[i] * b[i]).sum()
}
pub fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub fn unit(a: V3) -> V3 {
    mul(a, 1.0 / dot(a, a).sqrt().max(1e-12))
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Triangle {
    pub positions: [V3; 3],
    pub normals: [V3; 3],
    pub uv: [[f32; 2]; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uv1: Option<[[f32; 2]; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colors: Option<[u32; 3]>,
    pub material: usize,
}
impl Triangle {
    pub fn paint(&self, barycentric: V3) -> V3 {
        self.colors.map_or([1.; 3], |colors| {
            std::array::from_fn(|channel| {
                let shift = (2 - channel) * 8;
                (0..3)
                    .map(|corner| {
                        let encoded = ((colors[corner] >> shift) & 255) as f32 / 255.;
                        crate::assets::srgb_to_linear(encoded) * barycentric[corner]
                    })
                    .sum()
            })
        })
    }

    pub fn uv_tangent(&self) -> V3 {
        let [a, b, c] = self.uv;
        let dv1 = b[1] - a[1];
        let dv2 = c[1] - a[1];
        let det = (b[0] - a[0]) * dv2 - (c[0] - a[0]) * dv1;
        if det.abs() <= 1e-8 {
            return [0.; 3];
        }
        let [p0, p1, p2] = self.positions;
        mul(sub(mul(sub(p1, p0), dv2), mul(sub(p2, p0), dv1)), 1. / det)
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    pub format_version: u32,
    pub name: String,
    pub materials: Vec<Value>,
    pub triangles: Vec<Triangle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framing_bounds: Option<(V3, f32)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub appended_models: Vec<String>,
    #[serde(skip)]
    pub environment: Option<EnvironmentFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usd: Option<Value>,
    #[serde(skip)]
    pub usd_source: Option<std::sync::Arc<Vec<u8>>>,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct EnvironmentFile {
    pub filename: String,
    #[serde(with = "environment_data")]
    pub data: Vec<u8>,
}

mod environment_data {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&base64::display::Base64Display::new(bytes, &STANDARD))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let encoded = <&str>::deserialize(deserializer)?;
        STANDARD.decode(encoded).map_err(D::Error::custom)
    }
}

impl EnvironmentFile {
    pub fn load(path: &Path) -> Result<Option<Self>, String> {
        let mut files = vec![];
        for entry in fs::read_dir(path).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            if entry.file_type().map_err(|e| e.to_string())?.is_file()
                && entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("Environment.")
            {
                files.push(entry.path());
            }
        }
        if files.len() > 1 {
            return Err("Project has multiple environment images; keep one Environment.* file in the project directory.".into());
        }
        files
            .first()
            .map(|file| {
                Ok(Self {
                    filename: file.file_name().unwrap().to_string_lossy().into(),
                    data: fs::read(file).map_err(|e| e.to_string())?,
                })
            })
            .transpose()
    }
    pub fn valid_name(&self) -> bool {
        self.filename.starts_with("Environment.")
            && self.filename.len() > 12
            && !self.filename.contains(['/', '\\'])
            && self.filename != "Environment.."
    }
}
pub fn material(name: &str, color: V3, metal: f32, rough: f32) -> Value {
    json!({"version":"1.1.2","name":name,"inputs":{"base_color":{"value":color},"base_metalness":{"value":[metal,metal,metal]},"specular_roughness":{"value":[rough,rough,rough]}}})
}
pub fn input(m: &Value, key: &str, default: V3) -> V3 {
    let v = &m["inputs"][key]["value"];
    std::array::from_fn(|i| v[i].as_f64().unwrap_or(default[i] as f64) as f32)
}
pub fn set_input(m: &mut Value, key: &str, v: V3) {
    m["inputs"][key]["value"] = json!(v);
}
impl Document {
    pub(crate) fn remove_material_geometry(&mut self, index: usize) {
        self.triangles.retain(|t| t.material != index);
        for triangle in &mut self.triangles {
            if triangle.material > index {
                triangle.material -= 1;
            }
        }
        self.materials.remove(index);
    }

    pub fn glass_frosting(&self, material: &Value) -> f32 {
        if let Some(value) = material["beaverGlassFrosting"].as_f64() {
            return value.clamp(0., 1.) as f32;
        }
        0.
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.framing_bounds.is_some_and(|(center, extent)| {
            !extent.is_finite() || extent <= 0. || center.iter().any(|v| !v.is_finite())
        }) {
            return Err("Invalid scene framing bounds".into());
        }
        if self.format_version != 1 {
            return Err("Unsupported portable mesh version".into());
        }
        if self.triangles.is_empty() || self.materials.is_empty() {
            return Err("Project contains no mesh or materials".into());
        }
        if self.environment.as_ref().is_some_and(|e| !e.valid_name()) {
            return Err("Invalid environment asset filename".into());
        }
        for t in &self.triangles {
            if t.material >= self.materials.len()
                || !t
                    .positions
                    .iter()
                    .flatten()
                    .chain(t.normals.iter().flatten())
                    .chain(t.uv.iter().flatten())
                    .chain(t.uv1.iter().flatten().flatten())
                    .all(|v| v.is_finite())
            {
                return Err("Invalid triangle data".into());
            }
        }
        Ok(())
    }
    pub fn bounds(&self) -> (V3, f32) {
        self.framing_bounds
            .unwrap_or_else(|| self.geometry_bounds())
    }
    pub fn geometry_bounds(&self) -> (V3, f32) {
        let mut low = [f32::INFINITY; 3];
        let mut high = [f32::NEG_INFINITY; 3];
        for t in &self.triangles {
            if self.materials[t.material]["beaverAnalyticLight"]
                .as_bool()
                .unwrap_or(false)
                || crate::plates::is_plate(&self.materials[t.material])
            {
                continue;
            }
            for p in t.positions {
                for i in 0..3 {
                    low[i] = low[i].min(p[i]);
                    high[i] = high[i].max(p[i]);
                }
            }
        }
        if !low[0].is_finite() {
            return ([0.; 3], 2.);
        }
        (
            mul(add(low, high), 0.5),
            (0..3).map(|i| high[i] - low[i]).fold(0.01, f32::max),
        )
    }
    pub fn sphere() -> Self {
        let mut triangles = Vec::new();
        let rings = 40;
        let slices = 64;
        let point = |y: usize, x: usize| {
            let a = y as f32 / rings as f32 * std::f32::consts::PI;
            let b = x as f32 / slices as f32 * std::f32::consts::TAU;
            [a.sin() * b.cos(), a.cos(), a.sin() * b.sin()]
        };
        for y in 0..rings {
            for x in 0..slices {
                for corners in [
                    [(y, x), (y + 1, x), (y + 1, x + 1)],
                    [(y, x), (y + 1, x + 1), (y, x + 1)],
                ] {
                    // Sphere normals point outward; keep triangle winding consistent.
                    let corners = [corners[0], corners[2], corners[1]];
                    let positions = corners.map(|(y, x)| point(y, x));
                    triangles.push(Triangle {
                        positions,
                        normals: positions,
                        uv: corners
                            .map(|(y, x)| [x as f32 / slices as f32, y as f32 / rings as f32]),
                        colors: None,
                        uv1: None,
                        material: 0,
                    });
                }
            }
        }
        Self {
            format_version: 1,
            name: "Material study".into(),
            materials: vec![material("Burnished copper", [0.55, 0.19, 0.075], 0.85, 0.3)],
            triangles,
            environment: None,
            usd: None,
            usd_source: None,
            framing_bounds: None,
            appended_models: Vec::new(),
        }
    }
    pub fn load(path: &Path) -> Result<(Self, Value), String> {
        let mesh = path.join("Asset.mesh.json");
        let mut doc: Self = if mesh.is_file() {
            let bytes = fs::read(mesh).map_err(|e| e.to_string())?;
            serde_json::from_slice(&bytes).map_err(|e| e.to_string())?
        } else {
            #[cfg(target_os = "macos")]
            if path.join("Asset.scn").is_file() {
                return Self::load_legacy(path);
            }
            return Err("This project is missing Asset.mesh.json. SceneKit archives require the packaged macOS app.".into());
        };
        Self::load_project_assets(path, &mut doc, None).map(|settings| (doc, settings))
    }

    #[cfg(target_os = "macos")]
    fn load_legacy(path: &Path) -> Result<(Self, Value), String> {
        let (mut document, camera) = crate::legacy_archive::convert(path)?;
        let settings = Self::load_project_assets(path, &mut document, camera)?;
        Ok((document, settings))
    }

    fn load_project_assets(
        path: &Path,
        doc: &mut Self,
        camera: Option<Value>,
    ) -> Result<Value, String> {
        doc.environment = EnvironmentFile::load(path)?;
        if path.join("Source.usdz").exists() {
            doc.usd_source = Some(std::sync::Arc::new(
                fs::read(path.join("Source.usdz")).map_err(|e| e.to_string())?,
            ));
        }
        let mut settings: Value =
            serde_json::from_slice(&fs::read(path.join("Studio.json")).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        let camera = camera.or_else(|| {
            if path.join("Camera.scn").is_file() && settings["rustCamera"].is_null() {
                crate::legacy_archive::read_project_camera(path)
                    .ok()
                    .flatten()
            } else {
                None
            }
        });
        if let Some(Value::Object(camera)) = camera
            && let Some(settings) = settings.as_object_mut()
        {
            settings.extend(camera);
        }
        crate::editor_lights::restore_legacy_lights(doc, &settings);
        doc.validate()?;
        Ok(settings)
    }
    pub fn save(&self, path: &Path, settings: &Value) -> Result<(), String> {
        self.write_project(path, settings, false)
    }

    pub fn save_over(&self, path: &Path, settings: &Value) -> Result<(), String> {
        self.write_project(path, settings, true)
    }

    fn write_project(&self, path: &Path, settings: &Value, replace: bool) -> Result<(), String> {
        self.validate()?;
        let parent = path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let staging = tempfile::Builder::new()
            .prefix(".beaver-save-")
            .tempdir_in(parent)
            .map_err(|error| error.to_string())?;
        let next = staging.path().join("Project.beaver");
        fs::create_dir(&next).map_err(|error| error.to_string())?;
        let write =
            |name: &str, bytes: &[u8]| fs::write(next.join(name), bytes).map_err(|e| e.to_string());
        write(
            "Asset.mesh.json",
            &serde_json::to_vec(self).map_err(|e| e.to_string())?,
        )?;
        write(
            "Studio.json",
            &serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?,
        )?;
        if let Some(source) = &self.usd_source {
            write("Source.usdz", source)?;
        }
        if let Some(environment) = &self.environment {
            write(&environment.filename, &environment.data)?;
        }
        if path.try_exists().map_err(|error| error.to_string())? {
            if !replace
                || !path.join("Asset.mesh.json").is_file()
                || !path.join("Studio.json").is_file()
            {
                return Err("Choose a new name or an existing portable Beaver3D project.".into());
            }
            #[cfg(target_os = "macos")]
            if swap_project_directories(&next, path).is_ok() {
                return Ok(());
            }
            let previous = staging.path().join("Previous.beaver");
            fs::rename(path, &previous).map_err(|error| error.to_string())?;
            if let Err(error) = fs::rename(&next, path) {
                if let Err(restore) = fs::rename(&previous, path) {
                    let recovery = staging.keep().join("Previous.beaver");
                    return Err(format!(
                        "Save failed: {error}. Restore failed: {restore}. Previous project: {}",
                        recovery.display()
                    ));
                }
                return Err(error.to_string());
            }
        } else {
            fs::rename(&next, path).map_err(|error| error.to_string())?;
        }
        Ok(())
    }
    pub fn obj(text: &str, name: String) -> Result<Self, String> {
        let mut p: Vec<V3> = vec![];
        let mut n: Vec<V3> = vec![];
        let mut uv: Vec<[f32; 2]> = vec![];
        let mut triangles = vec![];
        fn idx(s: &str, len: usize) -> Result<usize, String> {
            let v = s.parse::<isize>().map_err(|_| "Invalid OBJ index")?;
            let i = if v < 0 { len as isize + v } else { v - 1 };
            if i < 0 || i as usize >= len {
                Err("OBJ index out of bounds".into())
            } else {
                Ok(i as usize)
            }
        }
        for (line_no, line) in text.lines().enumerate() {
            let words: Vec<_> = line
                .split('#')
                .next()
                .unwrap_or("")
                .split_whitespace()
                .collect();
            if words.is_empty() {
                continue;
            }
            let floats = |count: usize| -> Result<Vec<f32>, String> {
                if words.len() <= count {
                    return Err(format!("Incomplete OBJ vertex at line {}", line_no + 1));
                }
                words[1..=count]
                    .iter()
                    .map(|v| v.parse::<f32>().map_err(|_| "Invalid OBJ number".into()))
                    .collect()
            };
            match words[0] {
                "v" => {
                    let v = floats(3)?;
                    p.push([v[0], v[1], v[2]]);
                }
                "vn" => {
                    let v = floats(3)?;
                    n.push(unit([v[0], v[1], v[2]]));
                }
                "vt" => {
                    let v = floats(2)?;
                    uv.push([v[0], v[1]]);
                }
                "f" => {
                    if words.len() < 4 {
                        return Err("OBJ face has fewer than three vertices".into());
                    }
                    let corners: Vec<_> = words[1..]
                        .iter()
                        .map(|s| s.split('/').collect::<Vec<_>>())
                        .collect();
                    for i in 1..corners.len() - 1 {
                        let c = [&corners[0], &corners[i], &corners[i + 1]];
                        let mut positions = [[0.; 3]; 3];
                        let mut normals = [[0.; 3]; 3];
                        let mut tex = [[0.; 2]; 3];
                        for j in 0..3 {
                            positions[j] = p[idx(c[j][0], p.len())?];
                            if let Some(s) = c[j].get(1).filter(|s| !s.is_empty()) {
                                tex[j] = uv[idx(s, uv.len())?];
                            }
                            if let Some(s) = c[j].get(2).filter(|s| !s.is_empty()) {
                                normals[j] = n[idx(s, n.len())?];
                            }
                        }
                        let face = unit(cross(
                            sub(positions[1], positions[0]),
                            sub(positions[2], positions[0]),
                        ));
                        for normal in &mut normals {
                            if dot(*normal, *normal) < 0.01 {
                                *normal = face;
                            }
                        }
                        triangles.push(Triangle {
                            positions,
                            normals,
                            uv: tex,
                            colors: None,
                            uv1: None,
                            material: 0,
                        });
                    }
                }
                _ => {}
            }
        }
        let doc = Self {
            format_version: 1,
            name,
            materials: vec![material("Imported surface", [0.5; 3], 0., 0.4)],
            triangles,
            environment: None,
            usd: None,
            usd_source: None,
            framing_bounds: None,
            appended_models: Vec::new(),
        };
        doc.validate()?;
        Ok(doc)
    }
}
#[cfg(target_os = "macos")]
fn swap_project_directories(a: &Path, b: &Path) -> std::io::Result<()> {
    use std::{
        ffi::{CString, c_char, c_int, c_uint},
        os::unix::ffi::OsStrExt,
    };
    unsafe extern "C" {
        fn renamex_np(a: *const c_char, b: *const c_char, flags: c_uint) -> c_int;
    }
    const RENAME_SWAP: c_uint = 2;
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    if unsafe { renamex_np(a.as_ptr(), b.as_ptr(), RENAME_SWAP) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

pub fn settings() -> Value {
    json!({"orthographic":false,"focalLength":50.0,"keyIntensity":1300.0,"fillIntensity":450.0,"environmentIntensity":1.0,"transparent":false,"groundShadows":false,"resolution":2048,"background":[0.055,0.065,0.08],"pathTraceSamples":64,"pathTraceBounces":4})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn obj_negative_indices_and_uvs() {
        let d = Document::obj(
            "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0.2 0.3\nf -4/1 -3/1 -2/1 -1/1",
            "quad".into(),
        )
        .unwrap();
        assert_eq!(d.triangles.len(), 2);
        assert_eq!(d.triangles[0].uv[0], [0.2, 0.3]);
    }
    #[test]
    fn rejects_bad_geometry() {
        assert!(Document::obj("v 0 0 0\nf 1 2 3", "bad".into()).is_err());
        let mut d = Document::sphere();
        d.triangles[0].material = 9;
        assert!(d.validate().is_err());
    }
    #[test]
    fn portable_round_trip_preserves_unknown_inputs() {
        let mut d = Document::sphere();
        d.materials[0]["inputs"]["coat_weight"] = json!({"value":[0.7,0.7,0.7]});
        let copy: Document = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        copy.validate().unwrap();
        assert_eq!(copy.materials, d.materials);
    }
}

#[cfg(test)]
mod compatibility_tests {
    use super::*;
    #[test]
    fn replacing_a_portable_project_keeps_the_new_settings_and_removes_old_environment() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Scene.beaver");
        let mut document = Document::sphere();
        document.environment = Some(crate::assets::studio_environment().unwrap());
        document.save(&path, &settings()).unwrap();
        document.environment = None;
        assert!(document.save(&path, &settings()).is_err());
        let updated = json!({"orthographic": true});
        document.save_over(&path, &updated).unwrap();
        let (reopened, settings) = Document::load(&path).unwrap();
        assert_eq!(settings, updated);
        assert!(reopened.environment.is_none());
    }

    #[test]
    fn portable_fixture_and_disk_round_trip() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/Triangle.beaver");
        let (doc, settings) = Document::load(&fixture).unwrap();
        assert_eq!(doc.triangles.len(), 1);
        assert_eq!(doc.triangles[0].uv[2], [0.5, 1.0]);
        let target =
            std::env::temp_dir().join(format!("beaver-rust-test-{}.beaver", std::process::id()));
        doc.save(&target, &settings).unwrap();
        let (loaded, loaded_settings) = Document::load(&target).unwrap();
        assert_eq!(loaded.materials, doc.materials);
        assert_eq!(loaded_settings["futureSetting"]["preserve"], true);
        assert!(doc.save(&target, &settings).is_err());
        fs::remove_dir_all(target).unwrap();
    }
}

#[cfg(test)]
mod texture_project_tests {
    use super::*;
    use crate::assets::SceneAssets;
    #[test]
    fn textured_project_save_as_carries_environment_and_uv1() {
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/TexturedTriangle.beaver");
        let (doc, settings) = Document::load(&source).unwrap();
        let assets = SceneAssets::new(&doc);
        assert!(
            assets.warnings.is_empty(),
            "coat is now rendered: {:?}",
            assets.warnings
        );
        let value = assets.materials[0].resolve(
            &doc.materials[0],
            "base_color",
            [0.; 3],
            [0.; 2],
            [0.25, 0.75],
        );
        assert!((value[0] - 0.8 * crate::assets::srgb_to_linear(128. / 255.)).abs() < 1e-6);
        let rough = assets.materials[0].resolve(
            &doc.materials[0],
            "specular_roughness",
            [0.; 3],
            [0.; 2],
            [0.25, 0.75],
        );
        assert!((rough[0] - 0.7 * 64. / 255.).abs() < 1e-6);
        let target = std::env::temp_dir().join(format!(
            "beaver-textured-test-{}.beaver",
            std::process::id()
        ));
        doc.save(&target, &settings).unwrap();
        let (loaded, loaded_settings) = Document::load(&target).unwrap();
        assert_eq!(loaded.triangles[0].uv1, doc.triangles[0].uv1);
        assert_eq!(loaded.materials, doc.materials);
        assert_eq!(
            loaded.environment.as_ref().unwrap().data,
            doc.environment.as_ref().unwrap().data
        );
        assert_eq!(loaded_settings["lighting"]["environmentRotation"], 30);
        fs::remove_dir_all(target).unwrap();
    }
    #[test]
    fn rejects_environment_path_escape_and_invalid_uv1() {
        let mut doc = Document::sphere();
        doc.environment = Some(EnvironmentFile {
            filename: "Environment.../escape".into(),
            data: vec![],
        });
        assert!(doc.validate().is_err());
        doc.environment = None;
        doc.triangles[0].uv1 = Some([[f32::NAN; 2]; 3]);
        assert!(doc.validate().is_err());
    }
    #[test]
    fn unsupported_environment_is_retained_and_reported() {
        let mut doc = Document::sphere();
        doc.environment = Some(EnvironmentFile {
            filename: "Environment.exr".into(),
            data: b"unsupported test payload".to_vec(),
        });
        let assets = SceneAssets::new(&doc);
        assert!(assets.environment.is_none());
        assert_eq!(assets.warnings.len(), 1);
        assert_eq!(doc.environment.unwrap().data, b"unsupported test payload");
    }
}

/// Base dielectric F0 for the renderer's Schlick approximation. OpenPBR specular
/// weight scales normal-incidence reflectivity, as in the vendored reference.
pub fn dielectric_f0(ior: f32, weight: f32) -> f32 {
    let ior = ior.max(0.0001);
    (((ior - 1.) / (ior + 1.)).powi(2) * weight.max(0.)).clamp(0., 0.9999)
}

/// Approximate normal-map specular anti-aliasing: the length lost while
/// bilinearly averaging unit normals becomes extra microfacet variance.
pub fn filtered_roughness(rough: f32, normal_length: f32) -> f32 {
    let variance = (1. - normal_length).max(0.) / normal_length.max(0.05);
    (rough.powi(4) + variance).min(1.).sqrt().sqrt()
}
