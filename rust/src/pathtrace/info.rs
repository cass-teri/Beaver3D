//! False-color CPU diagnostics. Channel values are encoded directly into PNG RGB.
use super::*;
use crate::models::{self, Model};
use std::{collections::BTreeMap, ops::Range, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Channel {
    Normals,
    Uv,
    Depth,
    Motion,
    Object,
    Material,
    Noise,
}

impl Channel {
    pub(crate) const CHOICES: [(Self, &'static str, &'static str); 7] = [
        (Self::Normals, "normals", "Smooth normals"),
        (Self::Uv, "uv", "UV coordinates"),
        (Self::Depth, "depth", "Depth"),
        (Self::Motion, "motion", "Motion vectors"),
        (Self::Object, "object", "Object ID"),
        (Self::Material, "material", "Material ID"),
        (Self::Noise, "noise", "Sampling noise"),
    ];
}

pub(crate) struct MotionReference {
    camera: Camera,
    options: RenderOptions,
    bounds: (V3, f32),
    models: BTreeMap<u64, Model>,
    usd_meshes: BTreeMap<String, Vec<[V3; 3]>>,
}

impl MotionReference {
    pub(crate) fn capture(doc: &Document, camera: &Camera, options: RenderOptions) -> Self {
        Self {
            camera: camera.clone(),
            options,
            bounds: doc.bounds(),
            models: models::all(doc).into_iter().map(|m| (m.id, m)).collect(),
            usd_meshes: usd_mesh_ranges(doc)
                .map(|(path, range)| {
                    let positions = doc.triangles[range].iter().map(|t| t.positions).collect();
                    (path.to_owned(), positions)
                })
                .collect(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Settings {
    pub channel: Channel,
    pub depth_range: f32,
    objects: Vec<V3>,
    motion: Option<Arc<MotionReference>>,
    usd_previous: Vec<Option<[V3; 3]>>,
}

impl Settings {
    pub(crate) fn new(
        channel: Channel,
        depth_range: f32,
        motion: Option<Arc<MotionReference>>,
        doc: &Document,
    ) -> Self {
        let usd_previous = motion
            .as_ref()
            .filter(|r| !r.usd_meshes.is_empty())
            .map_or_else(Vec::new, |reference| {
                let mut positions = vec![None; doc.triangles.len()];
                for (path, range) in usd_mesh_ranges(doc) {
                    if let Some(previous) = reference.usd_meshes.get(path)
                        && previous.len() == range.len()
                    {
                        for (position, previous) in positions[range].iter_mut().zip(previous) {
                            *position = Some(*previous);
                        }
                    }
                }
                positions
            });
        Self {
            channel,
            depth_range,
            objects: if channel == Channel::Object {
                object_colors(doc)
            } else {
                Vec::new()
            },
            motion,
            usd_previous,
        }
    }

    pub(crate) fn retain_triangles(&mut self, visible: impl Fn(usize) -> bool) {
        let mut indices = 0..;
        self.objects.retain(|_| visible(indices.next().unwrap()));
        let mut indices = 0..;
        self.usd_previous
            .retain(|_| visible(indices.next().unwrap()));
    }
}

pub(super) fn usd_mesh_ranges(doc: &Document) -> impl Iterator<Item = (&str, Range<usize>)> {
    doc.usd
        .as_ref()
        .and_then(|usd| usd["prims"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|prim| {
            let path = prim["path"].as_str()?;
            let start = usize::try_from(prim["triangleStart"].as_u64()?).ok()?;
            let count = usize::try_from(prim["triangleCount"].as_u64()?).ok()?;
            let end = start.checked_add(count)?;
            (count > 0 && end <= doc.triangles.len()).then_some((path, start..end))
        })
}

pub(crate) fn object_names(doc: &Document) -> (Vec<String>, Vec<usize>) {
    let mut names = vec![doc.name.clone()];
    let materials: Vec<_> = doc
        .materials
        .iter()
        .map(|material| {
            crate::models::read(material).map_or(0, |model| {
                if let Some(index) = names.iter().position(|name| *name == model.name) {
                    index
                } else {
                    names.push(model.name);
                    names.len() - 1
                }
            })
        })
        .collect();
    let mut objects: Vec<_> = doc
        .triangles
        .iter()
        .map(|triangle| materials[triangle.material])
        .collect();
    for (name, range) in usd_mesh_ranges(doc) {
        objects[range].fill(names.len());
        names.push(name.to_owned());
    }
    (names, objects)
}

fn object_colors(doc: &Document) -> Vec<V3> {
    let colors: Vec<_> = doc
        .materials
        .iter()
        .map(|m| {
            let id = m["beaverModel"]["id"].as_u64().unwrap_or(0);
            id_color(id)
        })
        .collect();
    let mut objects: Vec<_> = doc.triangles.iter().map(|t| colors[t.material]).collect();
    for (path, range) in usd_mesh_ranges(doc) {
        // Stable across material edits and changes in mesh traversal order.
        let id = path.bytes().fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
        objects[range].fill(id_color(id));
    }
    objects
}

fn id_color(id: u64) -> V3 {
    let mut hash = id.wrapping_add(0x9e3779b97f4a7c15);
    hash = (hash ^ (hash >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    hash = (hash ^ (hash >> 27)).wrapping_mul(0x94d049bb133111eb);
    hash ^= hash >> 31;
    std::array::from_fn(|i| 0.2 + 0.8 * ((hash >> (8 * i)) & 255) as f32 / 255.)
}

pub(crate) struct Frame<'a> {
    pub settings: &'a Settings,
    reference: Option<CameraFrame>,
    models: Vec<Option<Model>>,
    center: V3,
}

impl<'a> Frame<'a> {
    pub(crate) fn new(settings: &'a Settings, scene: &TraceScene, size: [usize; 2]) -> Self {
        Self {
            settings,
            reference: settings
                .motion
                .as_ref()
                .map(|r| CameraFrame::new(&r.camera, &r.options, size)),
            models: if settings.motion.is_some() {
                scene
                    .materials
                    .iter()
                    .map(|m| models::read(&m.authored))
                    .collect()
            } else {
                Vec::new()
            },
            center: scene.scene_center,
        }
    }

    pub(super) fn sample(
        &self,
        scene: &TraceScene,
        frame: &CameraFrame,
        xy: [f32; 2],
        bounces: u32,
        rng: &mut Rng,
    ) -> FilmPixel {
        let [x, y] = xy;
        if self.settings.channel == Channel::Noise {
            let ray = frame.sample_ray(x, y, rng);
            let beauty = scene.trace(ray, frame, &frame.options, bounces, rng).beauty;
            let luma = dot([beauty[0], beauty[1], beauty[2]], [0.2126, 0.7152, 0.0722]).max(0.);
            return FilmPixel {
                beauty: [luma, luma * luma, 0., beauty[3]],
                ..Default::default()
            };
        }
        let ray = frame.ray(x, y);
        let Some(hit) = scene.hit_camera(ray, true) else {
            return FilmPixel::default();
        };
        let triangle = &scene.triangles[hit.triangle];
        let color = match self.settings.channel {
            Channel::Normals => {
                unit(interpolate(triangle.normals, hit.bary)).map(|v| 0.5 + 0.5 * v)
            }
            Channel::Uv => {
                let ([u, v], _) = scene.uv(&hit);
                [u.clamp(0., 1.), v.clamp(0., 1.), 0.]
            }
            Channel::Depth => {
                let forward = frame.unrotate([0., 0., -1.]);
                let axis = if frame.options.camera_optics.projection
                    == crate::viewport::TraceProjection::Panorama
                {
                    1.
                } else {
                    dot(ray.direction, forward)
                };
                let depth = hit.distance * axis / scene.scene_scale;
                [(depth / self.settings.depth_range).clamp(0., 1.); 3]
            }
            Channel::Motion => {
                let previous = self.previous_pixel(scene, ray, &hit, triangle.material, x);
                previous.map_or([0.5, 0.5, 0.], |[px, py]| {
                    let width = frame.size[0] as f32;
                    let delta = if frame.options.camera_optics.projection
                        == crate::viewport::TraceProjection::Panorama
                    {
                        (x - px + width * 0.5).rem_euclid(width) - width * 0.5
                    } else {
                        x - px
                    };
                    [
                        (0.5 + delta / width).clamp(0., 1.),
                        (0.5 + (py - y) / frame.size[1] as f32).clamp(0., 1.),
                        0.,
                    ]
                })
            }
            Channel::Object => self.settings.objects[hit.triangle],
            Channel::Material => id_color(triangle.material as u64),
            Channel::Noise => unreachable!(),
        };
        FilmPixel {
            beauty: [color[0], color[1], color[2], 1.],
            ..Default::default()
        }
    }

    fn previous_pixel(
        &self,
        scene: &TraceScene,
        ray: Ray,
        hit: &Hit,
        material: usize,
        current_x: f32,
    ) -> Option<[f32; 2]> {
        let reference = self.settings.motion.as_ref()?;
        let mut world = add(
            self.center,
            mul(
                add(ray.origin, mul(ray.direction, hit.distance)),
                1. / scene.scene_scale,
            ),
        );
        if let Some(Some(positions)) = self.settings.usd_previous.get(hit.triangle) {
            world = interpolate(*positions, hit.bary);
        } else if let Some(current) = &self.models[material]
            && let Some(previous) = reference.models.get(&current.id)
        {
            world = previous.transform_point(current.rest_point(world));
        }
        let (center, extent) = reference.bounds;
        let frame = self.reference.as_ref()?;
        let [x, y, z] = frame
            .camera
            .rotate_point(mul(sub(world, center), 2. / extent));
        use crate::viewport::TraceProjection;
        let optics = &frame.options.camera_optics;
        let [width, height] = frame.size.map(|value| value as f32);
        let x = x + frame.camera.pan[0];
        let y = y + frame.camera.pan[1];
        let depth = frame.camera.distance - z;
        if optics.projection == TraceProjection::Panorama {
            let direction = unit([x, y, -depth]);
            return Some([
                (0.5 + direction[0].atan2(-direction[2]) / (2. * PI)) * width,
                (0.5 - direction[1].clamp(-1., 1.).asin() / PI) * height,
            ]);
        }
        if depth <= 0. {
            return None;
        }
        let focal = height * (frame.options.focal / 50.) * 1.5;
        if optics.projection == TraceProjection::Stereo && frame.size[0] > 1 {
            let split = (frame.size[0] / 2) as f32;
            let (eye_center, sign) = if current_x < split {
                (split * 0.5, -1.)
            } else {
                (split + (width - split) * 0.5, 1.)
            };
            let eye = sign * optics.eye_separation * 0.5;
            return Some([
                eye_center + ((x - eye) / depth + eye / optics.convergence.max(1e-6)) * focal * 0.5,
                height * 0.5 - y * focal / depth,
            ]);
        }
        let scale = focal
            / if frame.options.ortho {
                frame.camera.distance
            } else {
                depth
            };
        Some([width * 0.5 + x * scale, height * 0.5 - y * scale])
    }
}

pub(crate) fn image(
    film: &Film,
    channel: Channel,
    size: [usize; 2],
    indices: impl IntoIterator<Item = usize>,
    transparent: bool,
) -> ColorImage {
    let count = film.samples.max(1) as f32;
    let pixels = indices
        .into_iter()
        .map(|i| {
            let [r, g, b, coverage] = film.accumulation()[i].beauty;
            let rgb = if channel == Channel::Noise {
                let mean = r / count;
                let variance = (g / count - mean * mean).max(0.);
                let error = (variance / (count - 1.).max(1.)).sqrt();
                [error / mean.max(0.01); 3]
            } else {
                [r, g, b].map(|v| v / if transparent { coverage.max(1.) } else { count })
            };
            let [r, g, b] = rgb.map(|v| (v.clamp(0., 1.) * 255.).round() as u8);
            let alpha = if transparent {
                (255. * coverage / count).round() as u8
            } else {
                255
            };
            Color32::from_rgba_unmultiplied(r, g, b, alpha)
        })
        .collect();
    ColorImage::new(size, pixels)
}
