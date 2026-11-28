//! Deliberately coarse CPU navigation: resolve visibility before shading, with
//! no normal maps, reflection maps, SSAO, painterly finish, or lens effects.
//! Keep every triangle, base/emission textures, cutouts and editable lights.
use super::*;
use crate::assets::TextureBinding;

pub(crate) fn size(rect: [f32; 2], limit: usize) -> [usize; 2] {
    let scale = (limit as f32 / rect[0].max(rect[1]).max(1.)).min(1.);
    rect.map(|axis| (axis * scale).round().max(1.) as usize)
}

struct Material<'a> {
    hidden: bool,
    base: V3,
    emission: V3,
    opacity: f32,
    roughness: f32,
    base_map: Option<&'a TextureBinding>,
    emission_map: Option<&'a TextureBinding>,
    opacity_map: Option<&'a TextureBinding>,
}

#[derive(Clone, Copy)]
struct Hit {
    depth: f32,
    triangle: usize,
    bary: V3,
}

#[derive(Clone, Copy, Default)]
struct Vertex {
    view: V3,
    bary: V3,
}

// Clip only against the near plane. Carry original barycentrics so textures,
// normals and positions still interpolate correctly on clipped triangles.
fn clip(view: [V3; 3]) -> ([Vertex; 4], usize) {
    const NEAR: f32 = 0.02;
    let vertices: [Vertex; 3] = std::array::from_fn(|i| Vertex {
        view: view[i],
        bary: std::array::from_fn(|j| if i == j { 1. } else { 0. }),
    });
    let mut output = [Vertex::default(); 4];
    let mut count = 0;
    for i in 0..3 {
        let a = vertices[(i + 2) % 3];
        let b = vertices[i];
        if (a.view[2] >= NEAR) != (b.view[2] >= NEAR) {
            let t = (NEAR - a.view[2]) / (b.view[2] - a.view[2]);
            output[count] = Vertex {
                view: add(a.view, mul(sub(b.view, a.view), t)),
                bary: add(a.bary, mul(sub(b.bary, a.bary), t)),
            };
            output[count].view[2] = NEAR;
            count += 1;
        }
        if b.view[2] >= NEAR {
            output[count] = b;
            count += 1;
        }
    }
    (output, count)
}

fn uv(t: &Triangle, b: V3) -> [[f32; 2]; 2] {
    let interpolate =
        |coords: [[f32; 2]; 3]| std::array::from_fn(|j| (0..3).map(|i| coords[i][j] * b[i]).sum());
    let uv0 = interpolate(t.uv);
    [uv0, t.uv1.map_or(uv0, interpolate)]
}

pub(crate) fn render(
    doc: &Document,
    camera: &Camera,
    width: usize,
    height: usize,
    o: &RenderOptions,
    assets: &SceneAssets,
) -> ColorImage {
    let [width, height] = [width.max(1), height.max(1)];
    let background = if o.transparent && !o.environment_background {
        Color32::TRANSPARENT
    } else {
        let [r, g, b] = o.background.map(|c| (c * 255.) as u8);
        Color32::from_rgb(r, g, b)
    };
    let mut image = ColorImage::filled([width, height], background);
    // Resolve JSON and map names once per material, never per triangle/fragment.
    let materials: Vec<_> = doc
        .materials
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let maps = assets.materials.get(i);
            Material {
                hidden: m["beaverAnalyticLight"] == true || crate::plates::is_plate(m),
                base: mul(
                    input(m, "base_color", [0.8; 3]),
                    input(m, "base_weight", [1.; 3])[0],
                ),
                emission: mul(
                    input(m, "emission_color", [1.; 3]),
                    input(m, "emission_luminance", [0.; 3])[0].max(0.),
                ),
                opacity: input(m, "geometry_opacity", [1.; 3])[0],
                roughness: input(m, "specular_roughness", [0.5; 3])[0].clamp(0.04, 1.),
                base_map: maps.and_then(|maps| maps.get("base_color")),
                emission_map: maps.and_then(|maps| maps.get("emission_color")),
                opacity_map: maps.and_then(|maps| maps.get("geometry_opacity")),
            }
        })
        .collect();
    let (center, extent) = doc.bounds();
    let normalize = |p| mul(sub(p, center), 2. / extent);
    let basis = CameraBasis::new(camera);
    let scale = height as f32 * (o.focal / 50.) * 1.5;
    let rasterize = |start: usize, triangles: &[Triangle]| {
        let mut hits = vec![
            Hit {
                depth: f32::INFINITY,
                triangle: usize::MAX,
                bary: [0.; 3]
            };
            width * height
        ];
        for (local_triangle, t) in triangles.iter().enumerate() {
            let triangle = start + local_triangle;
            let material = &materials[t.material];
            if material.hidden || material.opacity < 0.5 {
                continue;
            }
            let view = t.positions.map(|p| {
                let v = basis.rotate(sub(normalize(p), camera.target));
                [
                    v[0] + camera.pan[0],
                    v[1] + camera.pan[1],
                    camera.distance - v[2],
                ]
            });
            let (vertices, count) = clip(view);
            for fan in 1..count.saturating_sub(1) {
                let vertices = [vertices[0], vertices[fan], vertices[fan + 1]];
                let screen = vertices.map(|v| {
                    let divisor = if o.ortho { camera.distance } else { v.view[2] };
                    [
                        width as f32 * 0.5 + v.view[0] * scale / divisor,
                        height as f32 * 0.5 - v.view[1] * scale / divisor,
                    ]
                });
                let edge = |a: [f32; 2], b: [f32; 2], p: [f32; 2]| {
                    (p[0] - a[0]) * (b[1] - a[1]) - (p[1] - a[1]) * (b[0] - a[0])
                };
                let area = edge(screen[0], screen[1], screen[2]);
                if !area.is_finite() || area.abs() < 0.00001 {
                    continue;
                }
                let bounds = |axis: usize, limit: usize| {
                    let min = screen.iter().map(|p| p[axis]).fold(f32::INFINITY, f32::min);
                    let max = screen
                        .iter()
                        .map(|p| p[axis])
                        .fold(f32::NEG_INFINITY, f32::max);
                    (
                        min.floor().clamp(0., limit as f32) as usize,
                        max.ceil().clamp(0., limit as f32) as usize,
                    )
                };
                let (min_x, max_x) = bounds(0, width);
                let (min_y, max_y) = bounds(1, height);
                for y in min_y..max_y {
                    for x in min_x..max_x {
                        let p = [x as f32 + 0.5, y as f32 + 0.5];
                        let mut b = [
                            edge(screen[1], screen[2], p) / area,
                            edge(screen[2], screen[0], p) / area,
                            edge(screen[0], screen[1], p) / area,
                        ];
                        if b.iter().any(|&b| b < 0.) {
                            continue;
                        }
                        if !o.ortho {
                            for i in 0..3 {
                                b[i] /= vertices[i].view[2];
                            }
                            let sum = b.iter().sum::<f32>();
                            b = mul(b, 1. / sum);
                        }
                        let depth = (0..3).map(|i| b[i] * vertices[i].view[2]).sum();
                        let hit = &mut hits[y * width + x];
                        if depth >= hit.depth {
                            continue;
                        }
                        let bary = std::array::from_fn(|j| {
                            (0..3).map(|i| b[i] * vertices[i].bary[j]).sum()
                        });
                        if let Some(map) = material.opacity_map {
                            let [uv0, uv1] = uv(t, bary);
                            if material.opacity * map.sample(uv0, uv1)[0] < 0.5 {
                                continue;
                            }
                        }
                        *hit = Hit {
                            depth,
                            triangle,
                            bary,
                        };
                    }
                }
            }
        }
        hits
    };
    // Independent depth buffers avoid locks in the inner loop. Reduce in source
    // order, retaining the first triangle at equal depth for stable coplanar views.
    // Bound workers and resolution so memory does not grow with scene complexity.
    let workers = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(4)
        .min((doc.triangles.len() / 50_000).max(1));
    let hits = if workers == 1 {
        rasterize(0, &doc.triangles)
    } else {
        std::thread::scope(|scope| {
            let chunk_size = doc.triangles.len().div_ceil(workers);
            let mut chunks = doc.triangles.chunks(chunk_size).enumerate();
            let (_, first) = chunks.next().expect("nonempty parallel geometry");
            let draw = &rasterize;
            let tasks: Vec<_> = chunks
                .map(|(part, triangles)| scope.spawn(move || draw(part * chunk_size, triangles)))
                .collect();
            let mut hits = draw(0, first);
            for task in tasks {
                let local = task.join().expect("navigation visibility worker");
                for (best, candidate) in hits.iter_mut().zip(local) {
                    if candidate.depth < best.depth
                        || (candidate.depth == best.depth && candidate.triangle < best.triangle)
                    {
                        *best = candidate;
                    }
                }
            }
            hits
        })
    };
    // Approximate diffuse environment with six samples per frame instead of
    // per-fragment HDR filtering. No glossy environment lookups in navigation.
    let axes = [
        [1., 0., 0.],
        [-1., 0., 0.],
        [0., 1., 0.],
        [0., -1., 0.],
        [0., 0., 1.],
        [0., 0., -1.],
    ];
    let ambient = axes.map(|axis| {
        assets.environment.as_ref().map_or([0.22; 3], |env| {
            env.diffuse(o.environment_local(axis), o.environment_rotation)
        })
    });
    let lights: Vec<_> = crate::editor_lights::all(doc)
        .into_iter()
        .filter(|(_, l)| l.enabled && l.intensity > 0. && l.studio_role.is_none())
        .map(|(_, l)| {
            (
                normalize(l.position),
                l.basis().2,
                l.color,
                l.intensity * l.size[0] * l.size[1] * 4. / (extent * extent),
            )
        })
        .collect();
    let directions = o.directions();
    let strengths = [o.key, o.fill, o.rim];
    let exposure = 2_f32.powf(o.exposure);
    let map_color = |linear| {
        let [r, g, b] = o
            .display_rgb(linear, exposure, 1.)
            .map(|c| (c.clamp(0., 1.) * 255.) as u8);
        Color32::from_rgb(r, g, b)
    };
    for (index, hit) in hits.iter().enumerate() {
        if hit.triangle == usize::MAX {
            if o.environment_background
                && let Some(env) = &assets.environment
            {
                let x = index % width;
                let y = index / width;
                let direction = basis.unrotate(unit([
                    (x as f32 + 0.5 - width as f32 * 0.5) / scale,
                    -(y as f32 + 0.5 - height as f32 * 0.5) / scale,
                    -1.,
                ]));
                let radiance =
                    env.radiance(o.environment_local(direction), 0., o.environment_rotation);
                image.pixels[index] = map_color(std::array::from_fn(|c| {
                    radiance[c] * o.ambient * o.environment_tint[c]
                }));
            }
            continue;
        }
        let t = &doc.triangles[hit.triangle];
        let m = &materials[t.material];
        let b = hit.bary;
        if o.wire && b.iter().copied().fold(f32::INFINITY, f32::min) < 0.025 {
            image.pixels[index] = Color32::from_rgb(125, 189, 205);
            continue;
        }
        let [uv0, uv1] = uv(t, b);
        let tex = m.base_map.map_or([1.; 3], |map| map.sample(uv0, uv1));
        let paint = t.paint(b);
        let base: V3 = std::array::from_fn(|c| m.base[c] * tex[c] * paint[c]);
        let mut normal = unit(std::array::from_fn(|c| {
            (0..3).map(|i| t.normals[i][c] * b[i]).sum()
        }));
        let mut view_normal = basis.rotate(normal);
        if view_normal[2] < 0. {
            normal = mul(normal, -1.);
            view_normal = mul(view_normal, -1.);
        }
        let mut diffuse = [0.; 3];
        let mut specular = [0.; 3];
        for axis in 0..3 {
            let light = ambient[axis * 2 + usize::from(normal[axis] < 0.)];
            for c in 0..3 {
                diffuse[c] += light[c] * normal[axis].powi(2) * o.ambient * o.environment_tint[c];
            }
        }
        let exponent = 2. + (1. - m.roughness).powi(3) * 60.;
        let mut illuminate = |direction: V3, color: V3, strength: f32| {
            let cosine = dot(view_normal, direction).max(0.);
            if cosine <= 0. || strength <= 0. {
                return;
            }
            let highlight = dot(view_normal, unit(add(direction, [0., 0., 1.])))
                .max(0.)
                .powf(exponent);
            for c in 0..3 {
                diffuse[c] += color[c] * strength * cosine * 0.65;
                specular[c] += color[c] * strength * highlight * 0.12;
            }
        };
        for i in 0..3 {
            illuminate(directions[i], o.studio_colors[i], strengths[i]);
        }
        if !lights.is_empty() {
            let point = normalize(std::array::from_fn(|c| {
                (0..3).map(|i| t.positions[i][c] * b[i]).sum()
            }));
            for &(position, light_normal, color, power) in &lights {
                let offset = sub(position, point);
                let direction = unit(offset);
                let strength = power * dot(light_normal, mul(direction, -1.)).max(0.)
                    / dot(offset, offset).max(0.01);
                illuminate(
                    basis.rotate(direction),
                    color,
                    strength / std::f32::consts::PI,
                );
            }
        }
        let emission = m.emission_map.map_or([1.; 3], |map| map.sample(uv0, uv1));
        image.pixels[index] = map_color(std::array::from_fn(|c| {
            base[c] * diffuse[c] + specular[c] + m.emission[c] * emission[c]
        }));
    }
    // Image cards remain visible for composition; reuse the existing layer pass.
    if doc.materials.iter().any(crate::plates::is_plate) {
        let depth: Vec<_> = hits.iter().map(|hit| hit.depth).collect();
        crate::plates::raster_layers(
            doc,
            assets,
            camera,
            o,
            [width, height],
            &depth,
            |index, [r, g, b, opacity]| {
                let src = map_color([r, g, b]);
                let dst = image.pixels[index];
                let alpha = opacity + (1. - opacity) * f32::from(dst.a()) / 255.;
                let color: [u8; 3] = std::array::from_fn(|c| {
                    ((f32::from(src.to_array()[c]) * opacity
                        + f32::from(dst.to_array()[c]) * (1. - opacity))
                        / alpha.max(1e-6))
                    .clamp(0., 255.) as u8
                });
                image.pixels[index] = Color32::from_rgba_unmultiplied(
                    color[0],
                    color[1],
                    color[2],
                    (alpha * 255.) as u8,
                );
            },
        );
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viewport::texture_render_tests::options;
    use serde_json::json;

    #[test]
    fn portrait_and_landscape_navigation_have_the_same_pixel_budget() {
        assert_eq!(size([1600., 900.], 400), [400, 225]);
        assert_eq!(size([900., 1600.], 400), [225, 400]);
        assert_eq!(size([32., 16.], 400), [32, 16]);
        assert_eq!(size([0., 0.], 400), [1, 1]);
    }

    #[test]
    fn camera_offset_and_roll_preserve_perspective_and_orthographic_framing() {
        let doc = Document::sphere();
        let assets = SceneAssets::new(&doc);
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            roll: 0.3,
            target: [0.3, -0.2, 0.],
            ..Default::default()
        };
        let offset = CameraBasis::new(&camera).rotate(camera.target);
        let equivalent = Camera {
            target: [0.; 3],
            pan: [-offset[0], -offset[1]],
            ..camera.clone()
        };
        for ortho in [false, true] {
            let mut o = options();
            o.ortho = ortho;
            let actual = render(&doc, &camera, 80, 80, &o, &assets);
            assert_eq!(actual, render(&doc, &equivalent, 80, 80, &o, &assets));
            assert!(actual.pixels.iter().any(|p| p.a() > 0));
            assert!(actual.pixels.iter().any(|p| p.a() == 0));
        }
    }

    #[test]
    fn nearest_opaque_surface_wins_independently_of_triangle_order() {
        let mut doc = Document::obj(
            "v -1 -1 0\nv 1 -1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0.5 1\nf 1/1 2/2 3/3",
            "overdraw".into(),
        )
        .unwrap();
        doc.framing_bounds = Some(([0.; 3], 2.));
        doc.materials[0] = material("front", [0.8, 0.1, 0.1], 0., 0.5);
        doc.materials
            .push(material("rear", [0.1, 0.8, 0.1], 0., 0.5));
        let mut rear = doc.triangles[0].clone();
        rear.material = 1;
        rear.positions.iter_mut().for_each(|p| p[2] -= 0.5);
        doc.triangles.push(rear);
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            ..Default::default()
        };
        let o = options();
        let draw = |doc: &Document| render(doc, &camera, 80, 80, &o, &SceneAssets::new(doc));
        let front = draw(&doc);
        doc.triangles.reverse();
        assert_eq!(front, draw(&doc));
        assert!(front.pixels[40 * 80 + 40].r() > front.pixels[40 * 80 + 40].g());
        doc.materials[0]["inputs"]["geometry_opacity"] = json!({"value":[0.,0.,0.]});
        let cutout = draw(&doc);
        assert!(cutout.pixels[40 * 80 + 40].g() > cutout.pixels[40 * 80 + 40].r());
        // A textured cutout must also expose the rear surface in either order.
        doc.materials[0]["inputs"]["geometry_opacity"] = crate::assets::checker_input().unwrap();
        let textured = draw(&doc);
        doc.triangles.reverse();
        assert_eq!(textured, draw(&doc));
        assert!(textured.pixels.iter().any(|p| p.g() > p.r()));
        assert!(textured.pixels.iter().any(|p| p.r() > p.g()));
    }

    #[test]
    fn base_textures_and_colored_studio_lights_remain_visible() {
        let mut doc = Document::sphere();
        let camera = Camera::default();
        let mut o = options();
        let before = render(&doc, &camera, 80, 80, &o, &SceneAssets::new(&doc));
        doc.materials[0]["inputs"]["base_color"] = crate::assets::checker_input().unwrap();
        let assets = SceneAssets::new(&doc);
        let after = render(&doc, &camera, 80, 80, &o, &assets);
        assert!(
            before
                .pixels
                .iter()
                .zip(&after.pixels)
                .filter(|(a, b)| a != b)
                .count()
                > 500
        );
        o.ambient = 0.;
        o.fill = 0.;
        o.rim = 0.;
        o.key = 1.;
        o.studio_directions = Some([[0., 0., 1.]; 3]);
        for channel in 0..3 {
            o.studio_colors[0] = std::array::from_fn(|i| if i == channel { 1. } else { 0. });
            let lit = render(&doc, &camera, 80, 80, &o, &assets);
            let p = lit.pixels[40 * 80 + 40].to_array();
            assert!(p[channel] > 0);
            assert_eq!(p[(channel + 1) % 3], 0);
        }
    }

    #[test]
    fn area_light_enable_power_and_placement_change_navigation_lighting() {
        let mut doc = Document::sphere();
        doc.materials.push(material("light", [0.; 3], 0., 1.));
        let mut light = crate::editor_lights::AreaLight {
            position: [0., 0., 3.],
            target: [0.; 3],
            size: [1.; 2],
            color: [1., 0., 0.],
            intensity: 20.,
            enabled: true,
            studio_role: None,
        };
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            ..Default::default()
        };
        let mut o = options();
        o.key = 0.;
        o.fill = 0.;
        o.rim = 0.;
        o.ambient = 0.;
        let draw = |doc: &Document| {
            render(doc, &camera, 80, 80, &o, &SceneAssets::new(doc)).pixels[40 * 80 + 40]
        };
        light.install(&mut doc, 1);
        let lit = draw(&doc);
        assert!(lit.r() > 50 && lit.g() == 0);
        light.intensity = 0.;
        light.install(&mut doc, 1);
        assert_eq!(draw(&doc).r(), 0);
        light.intensity = 20.;
        light.enabled = false;
        light.install(&mut doc, 1);
        assert_eq!(draw(&doc).r(), 0);
        light.enabled = true;
        light.position = [0., 0., -3.];
        light.install(&mut doc, 1);
        assert_eq!(draw(&doc).r(), 0);
    }

    #[test]
    fn triangles_crossing_near_plane_stay_visible() {
        let mut doc =
            Document::obj("v -1 -0.3 0\nv 1 -0.3 0\nv 0 1 2\nf 1 2 3", "near".into()).unwrap();
        doc.framing_bounds = Some(([0.; 3], 2.));
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            distance: 1.,
            ..Default::default()
        };
        let image = render(&doc, &camera, 80, 80, &options(), &SceneAssets::new(&doc));
        assert!(image.pixels.iter().filter(|p| p.a() > 0).count() > 500);
        doc.triangles[0]
            .positions
            .iter_mut()
            .for_each(|p| p[2] += 3.);
        let behind = render(&doc, &camera, 80, 80, &options(), &SceneAssets::new(&doc));
        assert!(behind.pixels.iter().all(|p| p.a() == 0));
    }

    #[test]
    fn parallel_visibility_keeps_the_first_coplanar_surface() {
        let mut doc =
            Document::obj("v -1 -1 0\nv 1 -1 0\nv 0 1 0\nf 1 2 3", "parallel".into()).unwrap();
        doc.materials[0] = material("first", [0.8, 0.1, 0.1], 0., 0.5);
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            ..Default::default()
        };
        let draw =
            |doc: &Document| render(doc, &camera, 32, 32, &options(), &SceneAssets::new(doc));
        let expected = draw(&doc);
        let mut triangle = doc.triangles[0].clone();
        triangle.material = 1;
        doc.materials
            .push(material("later", [0.1, 0.8, 0.1], 0., 0.5));
        doc.triangles.extend(std::iter::repeat_n(triangle, 200_000));
        assert_eq!(draw(&doc), expected);
        // The nearest surface may live in the last worker's triangle range.
        let mut front = doc.triangles[0].clone();
        front.positions.iter_mut().for_each(|p| p[2] += 0.1);
        doc.triangles.push(front);
        let parallel = draw(&doc);
        doc.triangles = vec![
            doc.triangles.last().unwrap().clone(),
            doc.triangles[1].clone(),
        ];
        assert_eq!(parallel, draw(&doc));
    }

    #[test]
    fn environment_rotation_intensity_and_visibility_remain_editable() {
        let mut doc = Document::sphere();
        doc.environment = Some(crate::assets::studio_environment().unwrap());
        let assets = SceneAssets::new(&doc);
        let camera = Camera::default();
        let mut o = options();
        o.key = 0.;
        o.fill = 0.;
        o.rim = 0.;
        o.ambient = 1.;
        o.environment_background = true;
        let before = render(&doc, &camera, 80, 80, &o, &assets);
        assert_eq!(before.pixels[0].a(), 255);
        o.environment_rotation = std::f32::consts::PI;
        assert_ne!(before, render(&doc, &camera, 80, 80, &o, &assets));
        o.environment_background = false;
        let hidden = render(&doc, &camera, 80, 80, &o, &assets);
        assert_eq!(hidden.pixels[0].a(), 0);
        assert!(hidden.pixels[40 * 80 + 40].r() > 0);
        o.ambient = 0.;
        let dark = render(&doc, &camera, 80, 80, &o, &assets);
        assert_eq!(dark.pixels[40 * 80 + 40], Color32::BLACK);
    }
}
