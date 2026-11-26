//! Retained FBX sources and evaluated geometry. Native scenes are immutable and
//! shared by playback/render workers; evaluated scenes never outlive the source.
use super::*;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

pub(crate) struct Source {
    data: Vec<u8>,
    loaded: OnceLock<Result<Loaded, String>>,
}

struct Loaded {
    scene: ufbx::SceneRoot,
    axes: M4,
    materials: HashMap<u32, i64>,
    faces: HashMap<u32, Vec<(usize, Vec<u32>)>>,
    blender: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Take {
    pub name: String,
    /// Frame numbers in the file's frame rate, including nonzero/negative starts.
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Animation {
    pub name: String,
    #[serde(with = "source_data")]
    pub source: Arc<Source>,
    pub takes: Vec<Take>,
    pub fps: f64,
    pub take: usize,
    pub frame: f64,
    /// FBX material ID -> document slot. `None` is the fallback material.
    pub slots: Vec<(Option<i64>, usize)>,
}

mod source_data {
    use super::*;
    pub fn serialize<S: serde::Serializer>(source: &Arc<Source>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(&source.data))
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Arc<Source>, D::Error> {
        let text = String::deserialize(d)?;
        let data = STANDARD.decode(text).map_err(serde::de::Error::custom)?;
        Ok(Arc::new(Source {
            data,
            loaded: OnceLock::new(),
        }))
    }
}

fn source_id(element: &ufbx::Element) -> Option<i64> {
    Some(element.dom_node.as_ref()?.values.first()?.value_int)
}

fn matrix(m: &ufbx::Matrix) -> M4 {
    [
        [m.m00, m.m01, m.m02, m.m03],
        [m.m10, m.m11, m.m12, m.m13],
        [m.m20, m.m21, m.m22, m.m23],
        [0., 0., 0., 1.],
    ]
}

impl Source {
    fn loaded(&self) -> Result<&Loaded, String> {
        self.loaded
            .get_or_init(|| {
                let tree = tree::parse(&self.data)?;
                if tree.version != 0 && tree.version < 7000 {
                    return Err(Scene::old_version());
                }
                let scene = ufbx::load_memory(
                    &self.data,
                    ufbx::LoadOpts {
                        retain_dom: true,
                        ignore_embedded: true,
                        generate_missing_normals: true,
                        evaluate_skinning: true,
                        // Media is resolved by our texture library. Never open caches
                        // or other external files from an animation evaluator.
                        load_external_files: false,
                        ..Default::default()
                    },
                )
                .map_err(|error| format!("Could not evaluate FBX: {error:?}"))?;
                let mut faces = HashMap::new();
                for mesh in &scene.meshes {
                    let mut polygons = Vec::new();
                    for (face_index, &face) in mesh.faces.iter().enumerate() {
                        let mut indices = Vec::new();
                        ufbx::triangulate_face_vec(&mut indices, mesh, face);
                        polygons.push((face_index, indices));
                    }
                    faces.insert(mesh.element.typed_id, polygons);
                }
                let materials = scene
                    .materials
                    .iter()
                    .filter_map(|m| Some((m.element.typed_id, source_id(&m.element)?)))
                    .collect();
                Ok(Loaded {
                    scene,
                    axes: conversion(&tree, &mut Warnings::default()),
                    materials,
                    faces,
                    blender: Scene::new(&tree)?.blender,
                })
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}

impl Animation {
    pub fn valid(&self, material_count: usize) -> bool {
        self.fps.is_finite()
            && self.fps > 0.
            && self.fps <= 10000.
            && self.frame.is_finite()
            && self.take < self.takes.len()
            && self.takes.iter().all(|t| {
                t.start.is_finite()
                    && t.end.is_finite()
                    && t.end >= t.start
                    && t.start.abs() <= 1e12
                    && t.end.abs() <= 1e12
            })
            && !self.slots.is_empty()
            && self.slots.iter().all(|(_, slot)| *slot < material_count)
    }

    pub fn range(&self, take: usize) -> Result<(f64, f64), String> {
        self.takes
            .get(take)
            .map(|t| (t.start, t.end))
            .ok_or("Missing FBX animation take".into())
    }

    pub fn evaluate(&self, take: usize, frame: f64) -> Result<Vec<Triangle>, String> {
        let (start, end) = self.range(take)?;
        if !frame.is_finite() {
            return Err("Use a finite animation frame".into());
        }
        let loaded = self.source.loaded()?;
        let anim = loaded
            .scene
            .anim_stacks
            .get(take)
            .map_or(&*loaded.scene.anim, |s| &*s.anim);
        let scene = ufbx::evaluate_scene(
            &loaded.scene,
            anim,
            frame.clamp(start, end) / self.fps,
            ufbx::EvaluateOpts {
                evaluate_skinning: true,
                ..Default::default()
            },
        )
        .map_err(|error| format!("FBX frame evaluation failed: {error:?}"))?;
        let slots: HashMap<_, _> = self.slots.iter().copied().collect();
        let mut builder = MeshBuilder::default();
        let mut vertex_base = 0;
        for node in &scene.nodes {
            let Some(mesh) = &node.mesh else { continue };
            let mut visible = node.visible;
            let mut parent = node.parent.as_deref();
            let mut inherits = node
                .element
                .props
                .find_prop("Visibility Inheritance")
                .is_none_or(|p| p.value_int != 0);
            while visible && inherits {
                let Some(p) = parent else { break };
                visible &= p.visible;
                inherits = p
                    .element
                    .props
                    .find_prop("Visibility Inheritance")
                    .is_none_or(|p| p.value_int != 0);
                parent = p.parent.as_deref();
            }
            if !visible {
                continue;
            }
            let world = multiply(&loaded.axes, &matrix(&node.geometry_to_world));
            let transform = if mesh.skinned_is_local {
                world
            } else {
                loaded.axes
            };
            let normals = normal_matrix(&transform);
            let flip = determinant(&world) < 0.;
            let Some(faces) = loaded.faces.get(&mesh.element.typed_id) else {
                return Err("FBX animation changed its mesh topology".into());
            };
            for (face, indices) in faces {
                let material_index = mesh.face_material.get(*face).copied().unwrap_or(0) as usize;
                let material_id = node
                    .materials
                    .get(material_index)
                    .or_else(|| mesh.materials.get(material_index))
                    .and_then(|m| loaded.materials.get(&m.element.typed_id))
                    .copied();
                // Removing a material/model must also remove it from future poses.
                let Some(&slot) = slots.get(&material_id) else {
                    continue;
                };
                for triangle in indices.chunks_exact(3) {
                    let mut corners = Vec::with_capacity(3);
                    for &index in triangle {
                        let i = index as usize;
                        let p = mesh.skinned_position[i];
                        let n = mesh.skinned_normal.exists.then(|| mesh.skinned_normal[i]);
                        let normal = n.map(|n| {
                            std::array::from_fn(|axis| {
                                (normals[axis][0] * n.x
                                    + normals[axis][1] * n.y
                                    + normals[axis][2] * n.z) as f32
                            })
                        });
                        let uv = |set: usize| {
                            mesh.uv_sets.get(set).map(|set| {
                                let uv = set.vertex_uv[i];
                                [uv.x as f32, uv.y as f32]
                            })
                        };
                        corners.push(Corner {
                            position: point(&transform, [p.x, p.y, p.z]),
                            normal,
                            uv: uv(0).unwrap_or_default(),
                            uv1: uv(1),
                            color: mesh.vertex_color.exists.then(|| {
                                let c = mesh.vertex_color[i];
                                let color_space = loaded.scene.meshes
                                    [mesh.element.typed_id as usize]
                                    .element
                                    .dom_node
                                    .as_ref()
                                    .and_then(|n| n.find("LayerElementColor"))
                                    .and_then(|n| n.find("ColorSpace"))
                                    .and_then(|n| n.values.first())
                                    .map(|v| v.value_str.as_ref());
                                pack_fbx_color(
                                    [c.x as f32, c.y as f32, c.z as f32],
                                    color_space,
                                    loaded.blender,
                                )
                            }),
                            vertex: vertex_base + mesh.vertex_indices[i] as usize,
                        });
                    }
                    if flip {
                        corners.reverse();
                    }
                    builder.polygon(&corners, slot, 1);
                }
            }
            vertex_base += mesh.num_vertices;
        }
        Ok(builder.finish().0)
    }
}

/// Key times for one take, for timeline display. Times are in seconds, sorted
/// and deduplicated; keys outside the take's span are omitted.
#[derive(Clone, Default)]
pub(crate) struct KeySummary {
    pub keys: Vec<f64>,
    /// One row per animated element (node, blend shape channel, material…).
    pub channels: Vec<KeyChannel>,
}

#[derive(Clone)]
pub(crate) struct KeyChannel {
    pub name: String,
    pub keys: Vec<f64>,
}

/// Bounded so a dense mocap take cannot stall the UI thread that draws it.
const MAX_SUMMARY_KEYS: usize = 20_000;

fn sorted_times(mut times: Vec<f64>) -> Vec<f64> {
    times.sort_by(f64::total_cmp);
    times.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    if times.len() > MAX_SUMMARY_KEYS {
        let stride = times.len().div_ceil(MAX_SUMMARY_KEYS);
        times = times.into_iter().step_by(stride).collect();
    }
    times
}

impl Animation {
    pub fn key_summary(&self, take: usize) -> Result<KeySummary, String> {
        let (start, end) = self.range(take)?;
        let loaded = self.source.loaded()?;
        let Some(stack) = loaded.scene.anim_stacks.get(take) else {
            return Ok(KeySummary::default());
        };
        let (start, end) = (start / self.fps - 1e-6, end / self.fps + 1e-6);
        let mut order: Vec<(String, Vec<f64>)> = Vec::new();
        let mut rows = HashMap::new();
        for layer in stack.layers.iter() {
            for prop in layer.anim_props.iter() {
                let mut times = Vec::new();
                for curve in prop.anim_value.curves.iter().flatten() {
                    times.extend(
                        curve
                            .keyframes
                            .iter()
                            .map(|key| key.time)
                            .filter(|t| t.is_finite() && (start..=end).contains(t)),
                    );
                }
                if times.is_empty() {
                    continue;
                }
                let name = match prop.element.name.as_ref() {
                    "" => prop.prop_name.as_ref(),
                    name => name,
                }
                .to_owned();
                let row = *rows.entry(name.clone()).or_insert_with(|| {
                    order.push((name, Vec::new()));
                    order.len() - 1
                });
                order[row].1.extend(times);
            }
        }
        let keys = sorted_times(order.iter().flat_map(|(_, k)| k.iter().copied()).collect());
        let channels = order
            .into_iter()
            .map(|(name, keys)| KeyChannel {
                name,
                keys: sorted_times(keys),
            })
            .collect();
        Ok(KeySummary { keys, channels })
    }
}

/// Only deformation/animation scenes need the native evaluator. Plain static
/// FBX files continue through the existing importer unchanged.
pub(super) fn attach(
    data: Vec<u8>,
    tree: &Tree,
    doc: &mut Document,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    let objects = tree.node("Objects").ok_or("Missing FBX objects")?;
    if !objects
        .children
        .iter()
        .any(|o| matches!(o.name.as_str(), "AnimationStack" | "Deformer"))
    {
        return Ok(());
    }
    let source = Arc::new(Source {
        data,
        loaded: OnceLock::new(),
    });
    let loaded = source.loaded()?;
    let fps = loaded.scene.settings.frames_per_second;
    let fps = if fps.is_finite() && fps > 0. && fps <= 10000. {
        fps
    } else {
        24.
    };
    let mut takes: Vec<Take> = loaded
        .scene
        .anim_stacks
        .iter()
        .map(|s| Take {
            name: s.element.name.as_ref().to_owned(),
            start: s.time_begin * fps,
            end: s.time_end * fps,
        })
        .collect();
    let animated = !takes.is_empty();
    if takes.is_empty() {
        takes.push(Take {
            name: "Stored pose".into(),
            start: 0.,
            end: 0.,
        });
    }
    if takes
        .iter()
        .any(|t| !t.start.is_finite() || !t.end.is_finite() || t.end < t.start)
    {
        return Err("The FBX animation has an invalid time span".into());
    }
    let mut slots: Vec<_> = doc
        .materials
        .iter()
        .enumerate()
        .map(|(slot, m)| (m["beaverFbxMaterial"].as_i64(), slot))
        .collect();
    if !slots.iter().any(|(id, _)| id.is_none()) {
        // Hidden/unassigned meshes may become visible on another frame.
        slots.push((None, doc.materials.len()));
        doc.materials
            .push(material("Imported surface", [0.5; 3], 0., 0.4));
    }
    if !loaded.scene.cache_deformers.is_empty() {
        warnings.push("FBX external geometry caches are not evaluated".into());
    }
    if !loaded.scene.constraints.is_empty() {
        warnings.push("FBX rig constraints require baked animation curves".into());
    }
    let clip = Animation {
        name: doc.name.clone(),
        fps,
        frame: takes[0].start,
        take: 0,
        takes,
        slots,
        source,
    };
    let triangles = clip.evaluate(0, clip.frame)?;
    // Frames may be entirely hidden. Keep a valid stored document and allow
    // evaluation to display those empty frames after the initial import.
    doc.triangles = triangles;
    if animated {
        doc.animations.push(clip);
    }
    doc.framing_bounds = Some(doc.bounds());
    doc.validate()
}

impl Document {
    pub(crate) fn apply_fbx_pose(
        &mut self,
        index: usize,
        take: usize,
        frame: f64,
        mut triangles: Vec<Triangle>,
    ) -> Result<(), String> {
        let clip = self.animations.get(index).ok_or("Missing FBX animation")?;
        let (start, end) = clip.range(take)?;
        if !frame.is_finite() {
            return Err("Use a finite animation frame".into());
        }
        let slots: BTreeSet<_> = clip.slots.iter().map(|(_, slot)| *slot).collect();
        if triangles.iter().any(|t| !slots.contains(&t.material)) {
            return Err("FBX pose contains an invalid material slot".into());
        }
        for triangle in &mut triangles {
            if let Some(model) = crate::models::read(&self.materials[triangle.material]) {
                triangle.positions = triangle.positions.map(|p| model.transform_point(p));
                triangle.normals = triangle.normals.map(|n| {
                    unit(crate::models::rotate_vector(
                        std::array::from_fn(|i| n[i] / model.scale[i]),
                        model.rotation,
                    ))
                });
            }
        }
        if triangles.iter().any(|t| {
            t.positions
                .iter()
                .flatten()
                .chain(t.normals.iter().flatten())
                .chain(t.uv.iter().flatten())
                .chain(t.uv1.iter().flatten().flatten())
                .any(|v| !v.is_finite())
        }) {
            return Err("FBX animation produced non-finite geometry".into());
        }
        let bounds = self.bounds();
        self.triangles.retain(|t| !slots.contains(&t.material));
        self.triangles.extend(triangles);
        self.framing_bounds = Some(bounds);
        self.animations[index].take = take;
        self.animations[index].frame = frame.clamp(start, end);
        Ok(())
    }

    pub(crate) fn evaluate_fbx_frame(
        &mut self,
        index: usize,
        take: usize,
        frame: f64,
    ) -> Result<(), String> {
        let triangles = self
            .animations
            .get(index)
            .ok_or("Missing FBX animation")?
            .evaluate(take, frame)?;
        self.apply_fbx_pose(index, take, frame, triangles)
    }
}
