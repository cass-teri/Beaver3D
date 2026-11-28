//! Camera-aligned image proxies. Their world geometry supplies parallax and occlusion.
use crate::{
    assets::{SceneAssets, TextureBinding},
    document::*,
    models::{self, Model},
    viewport::{Camera, CameraBasis, RenderOptions},
};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Matte,
    Effect,
}

pub(crate) fn is_plate(material: &Value) -> bool {
    matches!(material["beaverPlate"].as_str(), Some("matte" | "effect"))
}

pub(crate) fn add_plate(
    doc: &mut Document,
    camera: &Camera,
    options: &RenderOptions,
    aspect: f32,
    kind: Kind,
    path: &Path,
) -> Result<u64, String> {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let mut surface = material(&name, [1.; 3], 0., 1.);
    let [width, height] =
        crate::assets::attach_texture_with_dimensions(&mut surface, "base_color", path)?;
    surface["beaverPlate"] = json!(match kind {
        Kind::Matte => "matte",
        Kind::Effect => "effect",
    });
    let (center, extent) = doc.bounds();
    let basis = CameraBasis::new(camera);
    let depth = match kind {
        Kind::Matte => camera.distance + 1.15,
        Kind::Effect => (camera.distance - 0.8).max(0.35),
    };
    let half_height = (if options.ortho {
        camera.distance
    } else {
        depth
    }) / (3. * options.focal / 50.);
    let image_aspect = width as f32 / height as f32;
    let size = match kind {
        Kind::Matte => 1.,
        Kind::Effect => 0.55,
    };
    let half_height = half_height * size * (aspect / image_aspect).min(1.);
    let half_width = half_height * image_aspect;
    let pivot = add(
        center,
        mul(
            camera.unrotate_point([-camera.pan[0], -camera.pan[1], camera.distance - depth]),
            extent * 0.5,
        ),
    );
    let points = [
        [-half_width, -half_height],
        [half_width, -half_height],
        [half_width, half_height],
        [-half_width, half_height],
    ]
    .map(|[x, y]| add(pivot, mul(basis.unrotate([x, y, 0.]), extent * 0.5)));
    if points.iter().flatten().any(|v| !v.is_finite()) || half_width <= 0. || half_height <= 0. {
        return Err("Invalid camera or scene framing".into());
    }
    let id = models::all(doc)
        .into_iter()
        .map(|model| model.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or("Model ID limit reached")?;
    let bounds = [
        std::array::from_fn(|axis| points.iter().map(|p| p[axis]).fold(f32::INFINITY, f32::min)),
        std::array::from_fn(|axis| {
            points
                .iter()
                .map(|p| p[axis])
                .fold(f32::NEG_INFINITY, f32::max)
        }),
    ];
    surface["beaverModel"] = json!(Model {
        id,
        name: name.into_owned(),
        pivot,
        bounds,
        translation: [0.; 3],
        rotation: [0.; 3],
        scale: [1.; 3],
    });
    let normal = basis.unrotate([0., 0., 1.]);
    let uvs = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
    let material = doc.materials.len();
    doc.materials.push(surface);
    for corners in [[0, 1, 2], [0, 2, 3]] {
        doc.triangles.push(Triangle {
            positions: corners.map(|i| points[i]),
            normals: [normal; 3],
            uv: corners.map(|i| uvs[i]),
            uv1: None,
            colors: None,
            material,
        });
    }
    Ok(id)
}

pub(crate) fn copy_plates(
    from: &Document,
    assets: &SceneAssets,
    to: &mut Document,
    out: &mut SceneAssets,
) {
    let mut remap = vec![None; from.materials.len()];
    for (index, material) in from
        .materials
        .iter()
        .enumerate()
        .filter(|(_, material)| is_plate(material))
    {
        remap[index] = Some(to.materials.len());
        to.materials.push(material.clone());
        out.materials.push(assets.materials[index].clone());
    }
    to.triangles
        .extend(from.triangles.iter().filter_map(|triangle| {
            let material = remap[triangle.material]?;
            Some(Triangle {
                material,
                ..triangle.clone()
            })
        }));
}

struct Projected<'a> {
    screen: [[f32; 2]; 3],
    depth: [f32; 3],
    uv: [[f32; 2]; 3],
    rect: [usize; 4],
    material: usize,
    color: Option<&'a TextureBinding>,
    tint: V3,
    weight: Option<&'a TextureBinding>,
    base_weight: f32,
    opacity: Option<&'a TextureBinding>,
    strength: f32,
}

fn edge(a: [f32; 2], b: [f32; 2], p: [f32; 2]) -> f32 {
    (p[0] - a[0]) * (b[1] - a[1]) - (p[1] - a[1]) * (b[0] - a[0])
}

pub(crate) fn raster_layers(
    doc: &Document,
    assets: &SceneAssets,
    camera: &Camera,
    options: &RenderOptions,
    [width, height]: [usize; 2],
    opaque_depth: &[f32],
    mut blend: impl FnMut(usize, [f32; 4]),
) {
    let (center, extent) = doc.bounds();
    let basis = CameraBasis::new(camera);
    let scale = height as f32 * (options.focal / 50.) * 1.5;
    let layers: Vec<_> = doc
        .triangles
        .iter()
        .filter_map(|triangle| {
            let material = &doc.materials[triangle.material];
            if !is_plate(material) {
                return None;
            }
            let view = triangle.positions.map(|position| {
                let v = basis.rotate(sub(mul(sub(position, center), 2. / extent), camera.target));
                [
                    v[0] + camera.pan[0],
                    v[1] + camera.pan[1],
                    camera.distance - v[2],
                ]
            });
            if view.iter().any(|v| v[2] < 0.05) {
                return None;
            }
            let screen = view.map(|[x, y, z]| {
                let divisor = if options.ortho { camera.distance } else { z };
                [
                    width as f32 * 0.5 + x * scale / divisor,
                    height as f32 * 0.5 - y * scale / divisor,
                ]
            });
            if edge(screen[0], screen[1], screen[2]).abs() < 1e-5 {
                return None;
            }
            let min = |axis| {
                screen
                    .iter()
                    .map(|p: &[f32; 2]| p[axis])
                    .fold(f32::INFINITY, f32::min)
                    .floor()
                    .max(0.) as usize
            };
            let max = |axis, size| {
                screen
                    .iter()
                    .map(|p: &[f32; 2]| p[axis])
                    .fold(f32::NEG_INFINITY, f32::max)
                    .ceil()
                    .clamp(0., size as f32) as usize
            };
            let rect = [min(0), min(1), max(0, width), max(1, height)];
            if rect[0] >= rect[2] || rect[1] >= rect[3] {
                return None;
            }
            let maps = assets.materials.get(triangle.material);
            Some(Projected {
                screen,
                depth: view.map(|v| v[2]),
                uv: triangle.uv,
                rect,
                material: triangle.material,
                color: maps.and_then(|m| m.get("base_color")),
                tint: input(material, "base_color", [1.; 3]),
                weight: maps.and_then(|m| m.get("base_weight")),
                base_weight: input(material, "base_weight", [1.; 3])[0],
                opacity: maps.and_then(|m| m.get("geometry_opacity")),
                strength: input(material, "geometry_opacity", [1.; 3])[0].clamp(0., 1.),
            })
        })
        .collect();
    if layers.is_empty() {
        return;
    }
    let mut fragments = Vec::with_capacity(layers.len());
    let rects: Vec<[usize; 4]> = layers.iter().map(|t| t.rect).collect();
    covering(&rects, |x, y, covered| {
        fragments.clear();
        let index = y * width + x;
        let point = [x as f32 + 0.5, y as f32 + 0.5];
        for layer in covered.iter().map(|&i| &layers[i]) {
            let [a, b, c] = layer.screen;
            let area = edge(a, b, c);
            let mut bary = [
                edge(b, c, point) / area,
                edge(c, a, point) / area,
                edge(a, b, point) / area,
            ];
            if bary.iter().any(|v| *v < 0.) {
                continue;
            }
            if !options.ortho {
                for (w, z) in bary.iter_mut().zip(layer.depth) {
                    *w /= z;
                }
                let sum = bary.iter().sum::<f32>();
                bary = bary.map(|w| w / sum);
            }
            let depth = dot(bary, layer.depth);
            if depth >= opaque_depth[index] {
                continue;
            }
            let uv = std::array::from_fn(|axis| (0..3).map(|i| bary[i] * layer.uv[i][axis]).sum());
            let alpha = layer.strength
                * layer
                    .opacity
                    .map_or(1., |map| map.sample(uv, uv)[0])
                    .clamp(0., 1.);
            if alpha <= 0. {
                continue;
            }
            let texel = layer.color.map_or([1.; 3], |map| map.sample(uv, uv));
            let weight = (layer.base_weight * layer.weight.map_or(1., |map| map.sample(uv, uv)[0]))
                .clamp(0., 1.);
            let color: V3 =
                std::array::from_fn(|i| (layer.tint[i] * texel[i] * weight).clamp(0., 1.));
            fragments.push((depth, layer.material, color, alpha));
        }
        fragments.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        // Neighbouring triangles of a layer can both own a pixel on their
        // shared edge.
        fragments.dedup_by_key(|fragment| fragment.1);
        for &(_, _, [r, g, b], alpha) in &fragments {
            blend(index, [r, g, b, alpha]);
        }
    });
}

/// Visit every pixel covered by at least one rectangle `[x0, y0, x1, y1)`
/// (non-empty), with the indices of the rectangles covering it. Rows and
/// columns are swept, so the cost follows overlap rather than the number of
/// rectangles: an image layer rebuilt into thousands of faces stays fast.
fn covering(rects: &[[usize; 4]], mut visit: impl FnMut(usize, usize, &[usize])) {
    let mut by_top: Vec<usize> = (0..rects.len()).collect();
    by_top.sort_unstable_by_key(|&i| rects[i][1]);
    let bottom = rects.iter().map(|r| r[3]).max().unwrap_or(0);
    let (mut next, mut rows, mut row, mut active) = (0, Vec::new(), Vec::new(), Vec::new());
    let mut y = by_top.first().map_or(bottom, |&i| rects[i][1]);
    while y < bottom {
        rows.retain(|&i: &usize| rects[i][3] > y);
        while next < by_top.len() && rects[by_top[next]][1] <= y {
            rows.push(by_top[next]);
            next += 1;
        }
        if rows.is_empty() {
            match by_top.get(next) {
                Some(&i) => y = rects[i][1],
                None => break,
            }
            continue;
        }
        row.clear();
        row.extend_from_slice(&rows);
        row.sort_unstable_by_key(|&i| rects[i][0]);
        let right = row.iter().map(|&i| rects[i][2]).max().unwrap_or(0);
        let mut cursor = 0;
        active.clear();
        let mut x = rects[row[0]][0];
        while x < right {
            active.retain(|&i: &usize| rects[i][2] > x);
            while cursor < row.len() && rects[row[cursor]][0] <= x {
                active.push(row[cursor]);
                cursor += 1;
            }
            if active.is_empty() {
                match row.get(cursor) {
                    Some(&i) => x = rects[i][0],
                    None => break,
                }
                continue;
            }
            visit(x, y, &active);
            x += 1;
        }
        y += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covering_visits_exactly_the_covered_pixels() {
        let mut seed = 11_u32;
        let mut random = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize % n
        };
        let rects: Vec<[usize; 4]> = (0..60)
            .map(|_| {
                let (x, y) = (random(50), random(50));
                [x, y, x + 1 + random(12), y + 1 + random(12)]
            })
            .collect();
        let mut seen = Vec::new();
        covering(&rects, |x, y, covered| {
            let mut covered = covered.to_vec();
            covered.sort_unstable();
            seen.push((x, y, covered));
        });
        let mut expected = Vec::new();
        for y in 0..70 {
            for x in 0..70 {
                let covered: Vec<usize> = (0..rects.len())
                    .filter(|&i| {
                        let r = rects[i];
                        (r[0]..r[2]).contains(&x) && (r[1]..r[3]).contains(&y)
                    })
                    .collect();
                if !covered.is_empty() {
                    expected.push((x, y, covered));
                }
            }
        }
        seen.sort_unstable_by_key(|s| (s.1, s.0));
        assert_eq!(seen, expected);
        covering(&[], |_, _, _| panic!("nothing to cover"));
    }
    use crate::{
        pathtrace::{Film, TraceScene},
        viewport,
    };
    use std::sync::atomic::AtomicBool;

    #[test]
    fn image_layers_preserve_framing_depth_alpha_and_project_round_trip() {
        let folder = tempfile::tempdir().unwrap();
        let matte = folder.path().join("matte.png");
        let effect = folder.path().join("effect.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 128]))
            .save(&matte)
            .unwrap();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 128]))
            .save(&effect)
            .unwrap();

        let app = crate::model_editor::tests::app();
        let mut options = app.options();
        options.key = 0.;
        options.fill = 0.;
        options.rim = 0.;
        options.ambient = 0.;
        options.focal = 50.;
        options.ortho = false;
        options.transparent = true;
        options.environment_background = false;
        options.exposure = 0.;
        options.reinhard = false;
        options.atmosphere = 0.;
        options.lens = None;
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            ..Default::default()
        };
        let mut document = app.doc;
        let bounds = document.bounds();
        add_plate(&mut document, &camera, &options, 1., Kind::Matte, &matte).unwrap();
        let id = add_plate(&mut document, &camera, &options, 1., Kind::Effect, &effect).unwrap();
        assert_eq!(document.bounds(), bounds);
        let assets = SceneAssets::new(&document);
        assert!(assets.warnings.is_empty());
        let raster = |doc: &Document| viewport::render(doc, &camera, 64, 64, &options, &assets);
        let center = 32 * 64 + 32;
        let corner = 4 * 64 + 4;
        let behind = raster(&document);
        assert_eq!(behind.pixels[center].g(), 0);
        assert_eq!(behind.pixels[corner].a(), 128);
        assert!(behind.pixels[corner].r() > 100);
        let navigation =
            |doc: &Document| viewport::navigation::render(doc, &camera, 64, 64, &options, &assets);
        let navigation_behind = navigation(&document);
        assert_eq!(navigation_behind.pixels[center].g(), 0);
        assert_eq!(navigation_behind.pixels[corner].a(), 128);
        assert!(navigation_behind.pixels[corner].r() > 100);

        let layer = models::all(&document)
            .into_iter()
            .find(|model| model.id == id)
            .unwrap();
        let nearer = add(layer.position(), [0., 0., 0.7]);
        assert!(
            models::set_transform(&mut document, id, nearer, layer.rotation, layer.scale).unwrap()
        );
        assert!(!models::has_moves(&document));
        let front = raster(&document);
        assert!(front.pixels[center].g() > 100);
        assert_eq!(front.pixels[center].a(), 255);
        let navigation_front = navigation(&document);
        assert!(navigation_front.pixels[center].g() > 100);
        assert_eq!(navigation_front.pixels[center].a(), 255);
        let orbit = Camera {
            yaw: 0.3,
            ..camera.clone()
        };
        assert_ne!(
            front,
            viewport::render(&document, &orbit, 64, 64, &options, &assets)
        );

        let cancel = AtomicBool::new(false);
        let scene = TraceScene::new(&document, assets.clone(), &cancel).unwrap();
        let mut film = Film::new(16, 16);
        for _ in 0..64 {
            assert!(film.add_sample(&scene, &camera, &options, 2, &cancel));
        }
        let green = film.linear_pixel(8 * 16 + 8, &options)[1];
        assert!((0.3..0.7).contains(&green), "{green}");
        let alpha = film.linear_pixel(1 * 16 + 1, &options)[3];
        assert!((0.3..0.7).contains(&alpha), "{alpha}");

        let path = folder.path().join("layers.beaver");
        document.save(&path, &json!({})).unwrap();
        let (loaded, _) = Document::load(&path).unwrap();
        assert_eq!(front, raster(&loaded));

        let mut reloaded = Document::sphere();
        let mut reloaded_assets = SceneAssets::new(&reloaded);
        copy_plates(&document, &assets, &mut reloaded, &mut reloaded_assets);
        assert_eq!(
            front,
            viewport::render(&reloaded, &camera, 64, 64, &options, &reloaded_assets)
        );
    }
}
