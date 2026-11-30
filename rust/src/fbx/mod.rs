//! Autodesk FBX 7.x scenes, binary or ASCII: meshes, retained animation,
//! Phong/Lambert and common PBR material values, and embedded or
//! external textures. Geometry is converted to meters, Y up.
pub(crate) mod animation;
mod tree;

use crate::{document::*, mesh_import::*};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
    sync::Arc,
};
use tree::{Node, Prop, Tree};

pub(crate) fn load(path: &Path) -> Result<(Document, Vec<String>), String> {
    let data = std::fs::read(path).map_err(|error| error.to_string())?;
    let tree = tree::parse(&data)?;
    let name = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let directory = path.parent().unwrap_or(Path::new("."));
    // The FBX SDK extracts embedded media to "<name>.fbm" beside the file.
    let textures = TextureLibrary::new(vec![
        directory.to_owned(),
        directory.join(format!("{name}.fbm")),
    ]);
    let (mut doc, mut warnings) = convert(&tree, name, textures)?;
    animation::attach(data, &tree, &mut doc, &mut warnings)?;
    Ok((doc, warnings))
}

type M4 = [[f64; 4]; 4];
type D3 = [f64; 3];

fn identity() -> M4 {
    std::array::from_fn(|i| std::array::from_fn(|j| (i == j) as u8 as f64))
}
fn multiply(a: &M4, b: &M4) -> M4 {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..4).map(|k| a[i][k] * b[k][j]).sum()))
}
fn product(matrices: &[M4]) -> M4 {
    matrices.iter().fold(identity(), |acc, m| multiply(&acc, m))
}
fn translate(v: D3) -> M4 {
    let mut m = identity();
    for i in 0..3 {
        m[i][3] = v[i];
    }
    m
}
fn scale(v: D3) -> M4 {
    let mut m = identity();
    for i in 0..3 {
        m[i][i] = v[i];
    }
    m
}
fn transpose(m: &M4) -> M4 {
    std::array::from_fn(|i| std::array::from_fn(|j| m[j][i]))
}
fn negate(v: D3) -> D3 {
    v.map(|x| -x)
}
/// Euler rotation in degrees; FBX orders name the first axis applied first.
fn rotation(degrees: D3, order: i64) -> M4 {
    let axis = |axis: usize| {
        let (s, c) = degrees[axis].to_radians().sin_cos();
        let mut m = identity();
        let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
        m[a][a] = c;
        m[a][b] = -s;
        m[b][a] = s;
        m[b][b] = c;
        m
    };
    let [x, y, z] = [axis(0), axis(1), axis(2)];
    match order {
        1 => product(&[y, z, x]),
        2 => product(&[x, z, y]),
        3 => product(&[z, x, y]),
        4 => product(&[y, x, z]),
        5 => product(&[x, y, z]),
        _ => product(&[z, y, x]),
    }
}
fn point(m: &M4, p: D3) -> V3 {
    std::array::from_fn(|i| (m[i][0] * p[0] + m[i][1] * p[1] + m[i][2] * p[2] + m[i][3]) as f32)
}
fn determinant(m: &M4) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}
/// Inverse transpose of the linear part, up to a positive scale.
fn normal_matrix(m: &M4) -> [D3; 3] {
    let sign = determinant(m).signum();
    let c = |r: usize, k: usize| {
        let (r1, r2, k1, k2) = ((r + 1) % 3, (r + 2) % 3, (k + 1) % 3, (k + 2) % 3);
        (m[r1][k1] * m[r2][k2] - m[r1][k2] * m[r2][k1]) * sign
    };
    std::array::from_fn(|r| std::array::from_fn(|k| c(r, k)))
}

fn vector(values: &[Prop]) -> Option<D3> {
    Some([
        values.first()?.as_f64()?,
        values.get(1)?.as_f64()?,
        values.get(2)?.as_f64()?,
    ])
}

fn properties(node: &Node) -> HashMap<&str, &[Prop]> {
    node.child("Properties70")
        .map(|list| {
            list.children_named("P")
                .filter_map(|p| Some((p.props.first()?.as_str()?, p.props.get(4..).unwrap_or(&[]))))
                .collect()
        })
        .unwrap_or_default()
}

/// "Cube\0\x01Model" (binary) or "Model::Cube" (ASCII) to "Cube".
fn object_name(text: &str) -> String {
    if let Some((name, _)) = text.split_once("\0\u{1}") {
        name.into()
    } else if let Some((_, name)) = text.split_once("::") {
        name.into()
    } else {
        text.into()
    }
}

fn basename(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_lowercase()
}

struct Object<'a> {
    node: &'a Node,
    class: &'a str,
    kind: &'a str,
    name: String,
    props: HashMap<&'a str, &'a [Prop]>,
}

struct Scene<'a> {
    objects: HashMap<i64, Object<'a>>,
    /// Object IDs in file order.
    order: Vec<i64>,
    children: HashMap<i64, Vec<(i64, Option<&'a str>)>>,
    parents: HashMap<i64, Vec<i64>>,
    templates: HashMap<&'a str, HashMap<&'a str, &'a [Prop]>>,
    blender: bool,
}

impl<'a> Scene<'a> {
    fn new(tree: &'a Tree) -> Result<Self, String> {
        let objects_node = tree
            .node("Objects")
            .ok_or("The FBX file has no Objects section")?;
        let mut objects = HashMap::new();
        let mut order = Vec::new();
        for node in &objects_node.children {
            let Some(id) = node.prop(0).and_then(Prop::as_i64) else {
                if node.prop(0).is_some_and(|p| p.as_str().is_some()) {
                    return Err(Self::old_version());
                }
                continue;
            };
            order.push(id);
            objects.insert(
                id,
                Object {
                    node,
                    class: &node.name,
                    kind: node.prop(2).and_then(Prop::as_str).unwrap_or(""),
                    name: object_name(node.prop(1).and_then(Prop::as_str).unwrap_or("")),
                    props: properties(node),
                },
            );
        }
        let mut children: HashMap<i64, Vec<(i64, Option<&str>)>> = HashMap::new();
        let mut parents: HashMap<i64, Vec<i64>> = HashMap::new();
        for c in tree
            .node("Connections")
            .into_iter()
            .flat_map(|n| n.children_named("C"))
        {
            let (Some(child), Some(parent)) = (
                c.prop(1).and_then(Prop::as_i64),
                c.prop(2).and_then(Prop::as_i64),
            ) else {
                continue;
            };
            let property = c.prop(3).and_then(Prop::as_str);
            children.entry(parent).or_default().push((child, property));
            parents.entry(child).or_default().push(parent);
        }
        let mut templates = HashMap::new();
        for object_type in tree
            .node("Definitions")
            .into_iter()
            .flat_map(|d| d.children_named("ObjectType"))
        {
            if let (Some(class), Some(template)) = (
                object_type.prop(0).and_then(Prop::as_str),
                object_type.child("PropertyTemplate"),
            ) {
                templates.insert(class, properties(template));
            }
        }
        let creator = tree
            .node("Creator")
            .and_then(|n| n.prop(0))
            .and_then(Prop::as_str)
            .or_else(|| tree.node("FBXHeaderExtension")?.text("Creator"))
            .unwrap_or("");
        Ok(Self {
            objects,
            order,
            children,
            parents,
            templates,
            blender: creator.contains("Blender"),
        })
    }

    fn old_version() -> String {
        "FBX 6 and older files are not supported; re-export as FBX 2011 (7.1) or newer.".into()
    }

    fn class(&self, id: i64) -> &str {
        self.objects.get(&id).map_or("", |o| o.class)
    }
    fn own(&self, id: i64, key: &str) -> Option<&'a [Prop]> {
        self.objects.get(&id)?.props.get(key).copied()
    }
    fn get(&self, id: i64, key: &str) -> Option<&'a [Prop]> {
        self.own(id, key)
            .or_else(|| self.templates.get(self.class(id))?.get(key).copied())
    }
    fn number(&self, id: i64, key: &str) -> Option<f64> {
        self.get(id, key)?.first()?.as_f64()
    }
    fn vector(&self, id: i64, key: &str, default: D3) -> D3 {
        self.get(id, key).and_then(vector).unwrap_or(default)
    }
    fn linked(
        &self,
        parent: i64,
        class: &'a str,
    ) -> impl Iterator<Item = (i64, Option<&'a str>)> + '_ {
        self.children
            .get(&parent)
            .into_iter()
            .flatten()
            .copied()
            .filter(move |(child, _)| self.class(*child) == class)
    }
    fn parent_model(&self, id: i64) -> Option<i64> {
        self.parents
            .get(&id)?
            .iter()
            .copied()
            .find(|&p| self.class(p) == "Model")
    }

    fn local(&self, id: i64) -> M4 {
        let v = |key, default| self.vector(id, key, default);
        let order = self.number(id, "RotationOrder").unwrap_or(0.) as i64;
        let (rotation_pivot, scaling_pivot) =
            (v("RotationPivot", [0.; 3]), v("ScalingPivot", [0.; 3]));
        product(&[
            translate(v("Lcl Translation", [0.; 3])),
            translate(v("RotationOffset", [0.; 3])),
            translate(rotation_pivot),
            rotation(v("PreRotation", [0.; 3]), 0),
            rotation(v("Lcl Rotation", [0.; 3]), order),
            transpose(&rotation(v("PostRotation", [0.; 3]), 0)),
            translate(negate(rotation_pivot)),
            translate(v("ScalingOffset", [0.; 3])),
            translate(scaling_pivot),
            scale(v("Lcl Scaling", [1.; 3])),
            translate(negate(scaling_pivot)),
        ])
    }

    fn world(&self, id: i64, cache: &mut HashMap<i64, M4>, depth: usize) -> M4 {
        if let Some(m) = cache.get(&id) {
            return *m;
        }
        let local = self.local(id);
        let world = match self.parent_model(id) {
            Some(parent) if depth < 256 => multiply(&self.world(parent, cache, depth + 1), &local),
            _ => local,
        };
        cache.insert(id, world);
        world
    }

    fn hidden(&self, id: i64, depth: usize) -> bool {
        if self.own(id, "Visibility").and_then(|v| v.first()?.as_f64()) == Some(0.)
            || self.own(id, "Show").and_then(|v| v.first()?.as_f64()) == Some(0.)
        {
            return true;
        }
        let inherits = self.number(id, "Visibility Inheritance").unwrap_or(1.) != 0.;
        inherits
            && depth < 256
            && self
                .parent_model(id)
                .is_some_and(|p| self.hidden(p, depth + 1))
    }

    fn geometric(&self, id: i64) -> M4 {
        product(&[
            translate(self.vector(id, "GeometricTranslation", [0.; 3])),
            rotation(self.vector(id, "GeometricRotation", [0.; 3]), 0),
            scale(self.vector(id, "GeometricScaling", [1.; 3])),
        ])
    }
}

/// File axes and units to Beaver3D's meters, Y up, +Z toward the viewer.
fn conversion(tree: &Tree, warnings: &mut Warnings) -> M4 {
    let settings = tree
        .node("GlobalSettings")
        .map(properties)
        .unwrap_or_default();
    let int = |key: &str, default: i64| {
        settings
            .get(key)
            .and_then(|v| v.first()?.as_i64())
            .unwrap_or(default)
    };
    let axes = [
        (int("CoordAxis", 0), int("CoordAxisSign", 1)),
        (int("UpAxis", 1), int("UpAxisSign", 1)),
        (int("FrontAxis", 2), int("FrontAxisSign", 1)),
    ];
    let meters = settings
        .get("UnitScaleFactor")
        .and_then(|v| v.first()?.as_f64())
        .filter(|v| v.is_finite() && *v > 0.)
        .unwrap_or(1.)
        * 0.01;
    let used: BTreeSet<_> = axes.iter().map(|(axis, _)| *axis).collect();
    let mut m = identity();
    if used == BTreeSet::from([0, 1, 2]) {
        m = [[0.; 4]; 4];
        m[3][3] = 1.;
        for (row, (axis, sign)) in axes.iter().enumerate() {
            m[row][*axis as usize] = if *sign < 0 { -1. } else { 1. };
        }
    } else {
        warnings.add("The FBX axis settings are invalid; the file was read as Y up");
    }
    multiply(&scale([meters; 3]), &m)
}

/// Mesh topology with per-corner attributes resolved from FBX layer elements.
struct Mesh {
    positions: Vec<D3>,
    polygons: Vec<(usize, usize)>,
    vertex: Vec<usize>,
    normals: Option<Vec<f64>>,
    uv: [Option<Vec<f64>>; 2],
    materials: Option<Vec<i32>>,
    smoothing: Option<Vec<i32>>,
    colors: Option<Vec<f64>>,
}

fn layer<'n>(geometry: &'n Node, element: &str, index: i64) -> Option<&'n Node> {
    geometry
        .children
        .iter()
        .filter(|n| n.name == element)
        .find(|n| n.prop(0).and_then(Prop::as_i64) == Some(index))
        .or_else(|| {
            if index == 0 {
                geometry.child(element)
            } else {
                None
            }
        })
}

impl Mesh {
    fn read(geometry: &Node, warnings: &mut Warnings) -> Option<Self> {
        let flat = geometry.field("Vertices")?.f64s()?;
        let positions: Vec<D3> = flat.as_chunks::<3>().0.to_vec();
        let indices = geometry.field("PolygonVertexIndex")?.i32s()?;
        let mut polygons = Vec::new();
        let mut vertex = Vec::with_capacity(indices.len());
        let mut start = 0;
        for &index in indices.iter() {
            let (point, last) = if index < 0 {
                (!index, true)
            } else {
                (index, false)
            };
            if point as usize >= positions.len() {
                warnings.add("Some FBX polygons refer to missing vertices and were skipped");
                return None;
            }
            vertex.push(point as usize);
            if last {
                polygons.push((start, vertex.len()));
                start = vertex.len();
            }
        }
        let mut mesh = Self {
            positions,
            polygons,
            vertex,
            normals: None,
            uv: [None, None],
            materials: None,
            smoothing: None,
            colors: None,
        };
        mesh.normals = layer(geometry, "LayerElementNormal", 0)
            .and_then(|l| mesh.corner_values(l, "Normals", "NormalsIndex", 3, warnings));
        mesh.colors = layer(geometry, "LayerElementColor", 0)
            .and_then(|l| mesh.corner_values(l, "Colors", "ColorIndex", 4, warnings));
        for set in 0..2 {
            mesh.uv[set] = layer(geometry, "LayerElementUV", set as i64)
                .and_then(|l| mesh.corner_values(l, "UV", "UVIndex", 2, warnings));
        }
        mesh.materials = layer(geometry, "LayerElementMaterial", 0)
            .and_then(|l| mesh.per_polygon(l, "Materials"));
        mesh.smoothing = layer(geometry, "LayerElementSmoothing", 0)
            .filter(|l| l.text("MappingInformationType") == Some("ByPolygon"))
            .and_then(|l| mesh.per_polygon(l, "Smoothing"));
        Some(mesh)
    }

    fn corner_values(
        &self,
        layer: &Node,
        data: &str,
        index: &str,
        stride: usize,
        warnings: &mut Warnings,
    ) -> Option<Vec<f64>> {
        let values = layer.field(data)?.f64s()?;
        let mapping = layer
            .text("MappingInformationType")
            .unwrap_or("ByPolygonVertex");
        let indices = layer
            .field(index)
            .and_then(Prop::i32s)
            .filter(|_| layer.text("ReferenceInformationType") != Some("Direct"));
        let mut out = Vec::with_capacity(self.vertex.len() * stride);
        for (polygon, &(start, end)) in self.polygons.iter().enumerate() {
            for (corner, &vertex) in (start..end).zip(&self.vertex[start..end]) {
                let i = match mapping {
                    "ByPolygonVertex" => corner,
                    "ByVertice" | "ByVertex" | "ByControlPoint" => vertex,
                    "ByPolygon" => polygon,
                    "AllSame" => 0,
                    other => {
                        warnings.add(format!("FBX {data} mapped {other} are not supported"));
                        return None;
                    }
                };
                let i = match &indices {
                    Some(indices) => match indices.get(i) {
                        Some(&k) if k >= 0 => k as usize,
                        Some(_) => {
                            out.extend(std::iter::repeat_n(0., stride));
                            continue;
                        }
                        None => usize::MAX,
                    },
                    None => i,
                };
                match values
                    .get(i.saturating_mul(stride)..i.saturating_mul(stride).saturating_add(stride))
                {
                    Some(v) => out.extend_from_slice(v),
                    None => {
                        warnings.add(format!("Some FBX {data} are incomplete and were ignored"));
                        return None;
                    }
                }
            }
        }
        Some(out)
    }

    fn per_polygon(&self, layer: &Node, data: &str) -> Option<Vec<i32>> {
        let values = layer.field(data)?.i32s()?;
        let count = self.polygons.len();
        Some(if layer.text("MappingInformationType") == Some("AllSame") {
            vec![*values.first()?; count]
        } else {
            (0..count)
                .map(|i| values.get(i).copied().unwrap_or(0))
                .collect()
        })
    }
}

fn convert(
    tree: &Tree,
    name: String,
    mut textures: TextureLibrary,
) -> Result<(Document, Vec<String>), String> {
    if tree.version != 0 && tree.version < 7000 {
        return Err(Scene::old_version());
    }
    let scene = Scene::new(tree)?;
    let mut warnings = Warnings::default();
    let axes = conversion(tree, &mut warnings);
    let mut meshes: HashMap<i64, Option<Mesh>> = HashMap::new();
    let mut slots: HashMap<Option<i64>, usize> = HashMap::new();
    let mut materials: Vec<Value> = Vec::new();
    // Reserve all authored slots, including materials on hidden meshes that
    // animation may reveal later. IDs remain stable when reevaluating a frame.
    for &id in &scene.order {
        if scene.class(id) == "Material" {
            let slot = materials.len();
            let mut material = scene.material(id, &mut textures, &mut warnings);
            material["beaverFbxMaterial"] = serde_json::json!(id);
            materials.push(material);
            slots.insert(Some(id), slot);
        }
    }
    let mut builder = MeshBuilder::default();
    let mut worlds = HashMap::new();
    let (mut hidden, mut skipped, mut vertex_base) = (0, 0, 0);
    let models: Vec<i64> = scene
        .order
        .iter()
        .copied()
        .filter(|id| scene.class(*id) == "Model")
        .collect();
    for model in models {
        let geometries: Vec<i64> = scene.linked(model, "Geometry").map(|(id, _)| id).collect();
        if geometries.is_empty() {
            continue;
        }
        if scene.hidden(model, 0) {
            hidden += 1;
            continue;
        }
        let matrix = product(&[
            axes,
            scene.world(model, &mut worlds, 0),
            scene.geometric(model),
        ]);
        let normals = normal_matrix(&matrix);
        let flip = determinant(&matrix) < 0.;
        let model_materials: Vec<i64> = scene.linked(model, "Material").map(|(id, _)| id).collect();
        for geometry in geometries {
            if scene.objects[&geometry].kind != "Mesh" {
                skipped += 1;
                continue;
            }
            // A few exporters attach materials to the mesh rather than the model.
            let mesh_materials: Vec<i64>;
            let model_materials = if model_materials.is_empty() {
                mesh_materials = scene
                    .linked(geometry, "Material")
                    .map(|(id, _)| id)
                    .collect();
                &mesh_materials
            } else {
                &model_materials
            };
            let mesh = meshes
                .entry(geometry)
                .or_insert_with(|| Mesh::read(scene.objects[&geometry].node, &mut warnings));
            let Some(mesh) = mesh else {
                continue;
            };
            let mut corners = Vec::new();
            for (polygon, &(start, end)) in mesh.polygons.iter().enumerate() {
                corners.clear();
                corners.extend((start..end).map(|c| {
                    let p = mesh.vertex[c];
                    let normal = mesh.normals.as_ref().map(|n| {
                        let n = [n[c * 3], n[c * 3 + 1], n[c * 3 + 2]];
                        std::array::from_fn(|i| {
                            (normals[i][0] * n[0] + normals[i][1] * n[1] + normals[i][2] * n[2])
                                as f32
                        })
                    });
                    let uv = |set: usize| {
                        mesh.uv[set]
                            .as_ref()
                            .map(|uv| [uv[c * 2] as f32, uv[c * 2 + 1] as f32])
                    };
                    Corner {
                        position: point(&matrix, mesh.positions[p]),
                        normal,
                        uv: uv(0).unwrap_or_default(),
                        uv1: uv(1),
                        color: mesh.colors.as_ref().map(|colors| {
                            pack_fbx_color(
                                [
                                    colors[c * 4] as f32,
                                    colors[c * 4 + 1] as f32,
                                    colors[c * 4 + 2] as f32,
                                ],
                                layer(scene.objects[&geometry].node, "LayerElementColor", 0)
                                    .and_then(|l| l.text("ColorSpace")),
                                scene.blender,
                            )
                        }),
                        vertex: vertex_base + p,
                    }
                }));
                if corners.len() < 3 {
                    continue;
                }
                if flip {
                    corners.reverse();
                }
                let material = mesh
                    .materials
                    .as_ref()
                    .map_or(Some(0), |m| usize::try_from(m[polygon]).ok())
                    .and_then(|i| model_materials.get(i).copied());
                let slot = *slots.entry(material).or_insert_with(|| {
                    materials.push(match material {
                        Some(id) => scene.material(id, &mut textures, &mut warnings),
                        None => crate::document::material("Imported surface", [0.5; 3], 0., 0.4),
                    });
                    materials.len() - 1
                });
                let smoothing = mesh
                    .smoothing
                    .as_ref()
                    .map_or(1, |s| s[polygon].max(0) as u32);
                builder.polygon(&corners, slot, smoothing);
            }
            vertex_base += mesh.positions.len();
        }
    }
    report(&scene, &mut warnings, hidden, skipped);
    textures.report(&mut warnings);
    let (triangles, degenerate) = builder.finish();
    if degenerate > 0 {
        warnings.add(format!("{degenerate} zero-area triangles were skipped"));
    }
    let document =
        if triangles.is_empty() && scene.objects.values().any(|o| o.class == "AnimationStack") {
            // Visibility at the stored pose can hide every mesh. The animation
            // evaluator supplies the initial take pose before final validation.
            Document {
                format_version: 1,
                name,
                materials,
                triangles,
                animations: Vec::new(),
                turntable: None,
                environment: None,
                usd: None,
                usd_source: None,
                framing_bounds: None,
                appended_models: Vec::new(),
                rebuilt: Vec::new(),
            }
        } else {
            document(name, materials, triangles, "FBX")?
        };
    Ok((document, warnings.into_vec()))
}

fn report(scene: &Scene, warnings: &mut Warnings, hidden: usize, skipped: usize) {
    if hidden > 0 {
        warnings.add(format!("{hidden} hidden FBX models were skipped"));
    }
    if skipped > 0 {
        warnings.add(format!("{skipped} FBX curves, surfaces or shapes were skipped; only polygon meshes are imported"));
    }
    let count = |kind: &str| {
        scene
            .objects
            .values()
            .filter(|o| o.class == "NodeAttribute" && o.kind == kind)
            .count()
    };
    let skipped: Vec<String> = [(count("Camera"), "camera"), (count("Light"), "light")]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, kind)| format!("{n} {kind}{}", if n == 1 { "" } else { "s" }))
        .collect();
    if !skipped.is_empty() {
        warnings.add(format!(
            "Skipped FBX {}; Beaver3D uses its own camera and studio lights",
            skipped.join(" and ")
        ));
    }
}

/// Which material input a texture connection drives. Blender writes metalness,
/// roughness and alpha maps to Phong slots, so those apply to Blender files only.
fn texture_target(property: &str, blender: bool) -> Option<&'static str> {
    let property = property.to_ascii_lowercase();
    let leaf = property.rsplit('|').next().unwrap_or(&property);
    Some(match leaf {
        "diffusecolor" | "diffuse" | "basecolor" | "base_color" | "base_color_map"
        | "basecolor_map" | "tex_color_map" => "base_color",
        "normalmap" | "bump" | "normal_map" | "norm_map" | "bump_map" | "tex_normal_map"
        | "normalcamera" => "geometry_normal",
        "roughness" | "roughness_map" | "specularroughness" | "tex_roughness_map" => {
            "specular_roughness"
        }
        "metalness" | "metallic" | "metalness_map" | "tex_metallic_map" => "base_metalness",
        "opacity" | "cutout_map" | "opacity_map" | "transparentcolor" | "transparencyfactor" => {
            "geometry_opacity"
        }
        "emissivecolor" | "emissive" | "emissivefactor" | "emission" | "emissioncolor"
        | "emit_color_map" | "emission_map" | "tex_emissive_map" => "emission_color",
        "shininessexponent" | "shininess" if blender => "specular_roughness",
        "reflectionfactor" if blender => "base_metalness",
        _ => return None,
    })
}

impl<'a> Scene<'a> {
    /// 3ds Max and Maya PBR material parameters by lowercase leaf name, such
    /// as "basecolor" from "3dsMax|main|basecolor".
    fn pbr(&self, id: i64) -> HashMap<String, &'a [Prop]> {
        self.objects[&id]
            .props
            .iter()
            .filter(|(key, _)| key.starts_with("3dsMax|") || key.starts_with("Maya|"))
            .map(|(key, values)| {
                (
                    key.rsplit('|').next().unwrap_or(key).to_ascii_lowercase(),
                    *values,
                )
            })
            .collect()
    }

    fn material(&self, id: i64, textures: &mut TextureLibrary, warnings: &mut Warnings) -> Value {
        let name = &self.objects[&id].name;
        let pbr = self.pbr(id);
        let number = |keys: &[&str]| keys.iter().find_map(|k| pbr.get(*k)?.first()?.as_f64());
        let color = |keys: &[&str]| keys.iter().find_map(|k| vector(pbr.get(*k)?));
        let base = color(&["basecolor", "base_color"])
            .map(|c| c.map(|v| v * number(&["base", "base_weight"]).unwrap_or(1.)))
            .unwrap_or_else(|| {
                let factor = self.number(id, "DiffuseFactor").unwrap_or(1.);
                self.get(id, "DiffuseColor")
                    .or_else(|| self.get(id, "Diffuse"))
                    .and_then(vector)
                    .unwrap_or([0.8; 3])
                    .map(|v| v * factor)
            });
        let metal = number(&["metalness", "metallic"])
            // Blender omits values equal to its template, so the template applies.
            .or_else(|| {
                self.blender
                    .then(|| self.number(id, "ReflectionFactor"))
                    .flatten()
            })
            .unwrap_or(0.);
        let glossiness = number(&["useglossiness"]) == Some(1.);
        if glossiness {
            warnings.add(format!(
                "{name}: specular/glossiness material approximated as metal/roughness"
            ));
        }
        let rough = if glossiness {
            number(&["glossiness"]).map(|g| 1. - g)
        } else {
            number(&["roughness", "specularroughness"]).map(|r| {
                if number(&["roughness_inv"]).is_some_and(|v| v != 0.) {
                    1. - r
                } else {
                    r
                }
            })
        };
        let rough = rough.unwrap_or_else(|| {
            self.get(id, "ShininessExponent")
                .or_else(|| self.get(id, "Shininess"))
                .and_then(|v| v.first()?.as_f64())
                .map_or(0.5, |s| {
                    if self.blender {
                        // Inverse of Blender's FBX writer, so its round trips agree.
                        1. - s.max(0.).sqrt() / 10.
                    } else {
                        phong_roughness(s)
                    }
                })
        });
        let clamp = |v: f64| v.clamp(0., 1.) as f32;
        let mut value = material(name, base.map(clamp), clamp(metal), clamp(rough));
        let specular = match (
            self.own(id, "SpecularColor").and_then(vector),
            self.own(id, "SpecularFactor"),
        ) {
            (Some(color), factor) => Some(
                color.iter().sum::<f64>() / 3.
                    * factor.and_then(|f| f.first()?.as_f64()).unwrap_or(1.),
            ),
            (None, Some(factor)) => factor.first().and_then(Prop::as_f64),
            (None, None) => None,
        };
        if specular.is_some_and(|s| s.abs() < 1e-4) {
            value["inputs"]["specular_weight"] = constant(0.);
        }
        let opacity = match self.own(id, "Opacity").and_then(|v| v.first()?.as_f64()) {
            Some(opacity) => opacity,
            None => {
                let color = self.own(id, "TransparentColor").and_then(vector);
                let factor = self
                    .own(id, "TransparencyFactor")
                    .and_then(|v| v.first()?.as_f64());
                if color.is_none() && factor.is_none() {
                    1.
                } else {
                    1. - color.map_or(1., |c| c.iter().sum::<f64>() / 3.) * factor.unwrap_or(1.)
                }
            }
        };
        if opacity < 0.999 {
            value["inputs"]["geometry_opacity"] = constant(clamp(opacity));
        }
        let (emission, emissive_factor) = match color(&["emit_color", "emissioncolor", "emissive"])
        {
            Some(c) => (
                c,
                number(&["emission", "emission_weight", "emissive_intensity"]).unwrap_or(1.),
            ),
            None => (
                self.vector(id, "EmissiveColor", [0.; 3]),
                self.number(id, "EmissiveFactor").unwrap_or(1.),
            ),
        };
        let emissive_factor = emissive_factor.max(0.);
        let emission = emission.map(|v| (v * emissive_factor) as f32);
        if emission.iter().any(|&v| v > 0.) {
            value["inputs"]["emission_color"] = serde_json::json!({"value": emission});
            value["inputs"]["emission_luminance"] = constant(1.);
        }
        let mut unmapped = BTreeSet::new();
        let mut bound = BTreeSet::new();
        let mut surface_maps = Vec::new();
        let connected: Vec<_> = self
            .linked(id, "Texture")
            .chain(self.linked(id, "LayeredTexture"))
            .collect();
        for (texture, property) in connected {
            let property = property.unwrap_or("");
            let Some(key) = texture_target(property, self.blender) else {
                unmapped.insert(property.rsplit('|').next().unwrap_or(property).to_owned());
                continue;
            };
            let texture = if self.class(texture) == "LayeredTexture" {
                warnings.add("Layered FBX textures were flattened to their first layer");
                match self.linked(texture, "Texture").next() {
                    Some((first, _)) => first,
                    None => continue,
                }
            } else {
                texture
            };
            let binding =
                if key == "geometry_normal" && property.to_ascii_lowercase().contains("bump") {
                    "geometry_bump"
                } else {
                    key
                };
            if !bound.insert(binding) {
                continue;
            }
            let image = match self.image(texture, textures) {
                Some(Ok(image)) => image,
                Some(Err(error)) => {
                    warnings.add(format!("{name}: {error}"));
                    continue;
                }
                None => continue,
            };
            let placement = self.placement(texture);
            match key {
                "geometry_normal" => {
                    let height = image.is_grayscale()
                        || (property.to_ascii_lowercase().contains("bump")
                            && !image.looks_like_normal_map());
                    let strength = if height {
                        self.number(id, "BumpFactor")
                            .or_else(|| number(&["bump_amount", "bump_strength"]))
                    } else {
                        self.number(id, "NormalMapFactor")
                            .or_else(|| {
                                number(&[
                                    "normal_strength",
                                    "normal_map_strength",
                                    "normal_camera_strength",
                                ])
                            })
                            .or_else(|| self.number(id, "BumpFactor"))
                    }
                    .unwrap_or(1.) as f32;
                    match image.surface_input(height, strength, &placement) {
                        Ok(input) => surface_maps.push((height, placement, input)),
                        Err(error) => warnings.add(format!("{name}: {property}: {error}")),
                    }
                }
                "geometry_opacity" => {
                    let channel = if image.has_alpha() { 3 } else { 0 };
                    value["inputs"][key] = image.input(key, [1.; 3], channel, &placement);
                }
                "emission_color" => {
                    value["inputs"]["emission_luminance"] = constant(1.);
                    value["inputs"][key] =
                        image.input(key, [emissive_factor as f32; 3], 4, &placement);
                }
                "base_color" => value["inputs"][key] = image.input(key, [1.; 3], 4, &placement),
                _ => value["inputs"][key] = image.input(key, [1.; 3], 0, &placement),
            }
        }
        surface_maps.sort_by_key(|(height, _, _)| *height);
        if let Some((_, placement, mut input)) = surface_maps.first().cloned() {
            if let Some((height, second_placement, second)) = surface_maps.get(1) {
                if *height && placement == *second_placement {
                    match combine_surface_inputs(input.clone(), second.clone()) {
                        Ok(combined) => input = combined,
                        Err(error) => warnings.add(format!(
                            "{name}: could not combine normal and bump maps: {error}"
                        )),
                    }
                } else {
                    warnings.add(format!("{name}: the normal map was imported; an additional surface map with different UV placement was skipped"));
                }
            }
            value["inputs"]["geometry_normal"] = input;
        }
        if !unmapped.is_empty() {
            warnings.add(format!(
                "{name}: textures on {} are not imported",
                unmapped.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
        value
    }

    fn placement(&self, texture: i64) -> MapPlacement {
        let node = self.objects[&texture].node;
        let pair = |key: &str, child: &str, default: f32| -> [f32; 2] {
            self.own(texture, key)
                .and_then(vector)
                .map(|v| [v[0] as f32, v[1] as f32])
                .or_else(|| {
                    let p = &node.child(child)?.props;
                    Some([p.first()?.as_f64()? as f32, p.get(1)?.as_f64()? as f32])
                })
                .unwrap_or([default; 2])
        };
        let uv_set = self
            .own(texture, "UVSet")
            .and_then(|v| v.first()?.as_str())
            .unwrap_or("");
        let secondary = !uv_set.is_empty()
            && self.objects.values().any(|o| {
                o.class == "Geometry"
                    && layer(o.node, "LayerElementUV", 1).and_then(|l| l.text("Name"))
                        == Some(uv_set)
                    && layer(o.node, "LayerElementUV", 0).and_then(|l| l.text("Name"))
                        != Some(uv_set)
            });
        MapPlacement {
            scale: pair("Scaling", "ModelUVScaling", 1.),
            offset: pair("Translation", "ModelUVTranslation", 0.),
            texcoord: secondary as usize,
        }
    }

    /// `None` when the texture's file is missing; the library reports those together.
    fn image(
        &self,
        texture: i64,
        textures: &mut TextureLibrary,
    ) -> Option<Result<Arc<Image>, String>> {
        let node = self.objects[&texture].node;
        let references: Vec<&str> = [
            node.text("RelativeFilename"),
            node.text("FileName"),
            node.text("Filename"),
        ]
        .into_iter()
        .flatten()
        .filter(|r| !r.is_empty())
        .collect();
        let wanted: Vec<String> = references.iter().map(|r| basename(r)).collect();
        let videos =
            self.linked(texture, "Video")
                .map(|(id, _)| id)
                .chain(self.objects.iter().filter_map(|(id, o)| {
                    let file = [o.node.text("RelativeFilename"), o.node.text("Filename")];
                    (o.class == "Video"
                        && file
                            .into_iter()
                            .flatten()
                            .any(|f| wanted.contains(&basename(f))))
                    .then_some(*id)
                }));
        for video in videos {
            if let Some(bytes) = embedded(self.objects[&video].node) {
                let filename = references.first().map_or_else(
                    || self.objects[&video].name.clone(),
                    |r| r.rsplit(['/', '\\']).next().unwrap_or(r).to_owned(),
                );
                return Some(textures.embedded(&video.to_string(), &filename, bytes));
            }
        }
        if let Some(found) = references.iter().find(|r| textures.find(r).is_some()) {
            return textures.load(found);
        }
        match references.first() {
            Some(reference) => textures.load(reference),
            None => Some(Err("a texture has no file name".into())),
        }
    }
}

/// Image bytes stored in a Video node: raw in binary files, base64 in ASCII.
fn embedded(video: &Node) -> Option<Vec<u8>> {
    let content = video.child("Content")?;
    let mut text = String::new();
    for prop in &content.props {
        match prop {
            Prop::Raw(bytes) if !bytes.is_empty() => return Some(bytes.clone()),
            Prop::Str(s) => text.push_str(s),
            _ => {}
        }
    }
    (!text.is_empty())
        .then(|| STANDARD.decode(text.trim()).ok())
        .flatten()
}

#[cfg(test)]
pub(crate) mod tests;
