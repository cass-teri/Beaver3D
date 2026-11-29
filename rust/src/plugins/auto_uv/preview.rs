//! A picture of a mesh's UV layout for the panel: the unit square with a
//! quarter grid, every face filled and the outline of each chart drawn.

use crate::rebuilt::Mesh;
use eframe::egui;
use std::{collections::HashMap, sync::Arc};

const BACKGROUND: [u8; 3] = [24, 26, 30];
const GRID: [u8; 3] = [44, 47, 54];
const FILL: [u8; 3] = [58, 92, 104];
const OUTLINE: [u8; 3] = [232, 150, 72];

/// The layout of one material of `mesh` (or all of it), `size` pixels square.
pub(super) fn draw(mesh: &Mesh, material: Option<usize>, size: usize) -> egui::ColorImage {
    let mut pixels = vec![BACKGROUND; size * size];
    let scale = size as f32;
    for k in 1..4 {
        let at = k * size / 4;
        for i in 0..size {
            pixels[at * size + i] = GRID;
            pixels[i * size + at] = GRID;
        }
    }
    // V grows upwards in UV space and downwards in the image.
    let point = |uv: [f32; 2]| [uv[0] * scale, (1. - uv[1]) * scale];
    let shown = |p: &&crate::rebuilt::Polygon| material.is_none_or(|m| p.material == m);
    for polygon in mesh.polygons.iter().filter(shown) {
        for tri in mesh.split(polygon).chunks(3) {
            let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| point(polygon.corners[i].uv));
            fill(&mut pixels, size, a, b, c);
        }
    }
    // A chart's outline is where a UV edge belongs to one face only.
    let mut edges: HashMap<[u32; 4], u32> = HashMap::new();
    let key = |a: [f32; 2], b: [f32; 2]| {
        let (a, b) = (a.map(f32::to_bits), b.map(f32::to_bits));
        if a <= b {
            [a[0], a[1], b[0], b[1]]
        } else {
            [b[0], b[1], a[0], a[1]]
        }
    };
    for polygon in mesh.polygons.iter().filter(shown) {
        let n = polygon.sides as usize;
        for i in 0..n {
            let (a, b) = (polygon.corners[i].uv, polygon.corners[(i + 1) % n].uv);
            *edges.entry(key(a, b)).or_insert(0) += 1;
        }
    }
    for (edge, count) in edges {
        if count == 1 {
            let [ax, ay, bx, by] = edge.map(f32::from_bits);
            line(&mut pixels, size, point([ax, ay]), point([bx, by]));
        }
    }
    egui::ColorImage::new(
        [size, size],
        pixels
            .into_iter()
            .map(|[r, g, b]| egui::Color32::from_rgb(r, g, b))
            .collect(),
    )
}

fn fill(pixels: &mut [[u8; 3]], size: usize, a: [f32; 2], b: [f32; 2], c: [f32; 2]) {
    let edge = |p: [f32; 2], q: [f32; 2], x: f32, y: f32| {
        (q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0])
    };
    let area = edge(a, b, c[0], c[1]);
    if area == 0. || !area.is_finite() {
        return;
    }
    let lo = |i: usize| a[i].min(b[i]).min(c[i]).floor().max(0.) as usize;
    let hi = |i: usize| (a[i].max(b[i]).max(c[i]).ceil().max(0.) as usize).min(size);
    for y in lo(1)..hi(1) {
        for x in lo(0)..hi(0) {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let (w0, w1, w2) = (
                edge(b, c, px, py) / area,
                edge(c, a, px, py) / area,
                edge(a, b, px, py) / area,
            );
            if w0 >= 0. && w1 >= 0. && w2 >= 0. {
                pixels[y * size + x] = FILL;
            }
        }
    }
}

fn line(pixels: &mut [[u8; 3]], size: usize, a: [f32; 2], b: [f32; 2]) {
    let steps = (b[0] - a[0]).abs().max((b[1] - a[1]).abs()).ceil().max(1.);
    if !steps.is_finite() || steps > 4. * size as f32 {
        return;
    }
    for s in 0..=steps as usize {
        let t = s as f32 / steps;
        let (x, y) = (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t);
        if (0. ..size as f32).contains(&x) && (0. ..size as f32).contains(&y) {
            pixels[y as usize * size + x as usize] = OUTLINE;
        }
    }
}

/// The preview shown in the panel, drawn again when the mesh or the chosen
/// material changes.
#[derive(Default)]
pub(super) struct Picture {
    shown: Option<(usize, Option<usize>)>,
    texture: Option<egui::TextureHandle>,
}

impl Picture {
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        mesh: &Arc<Mesh>,
        material: Option<usize>,
    ) -> egui::Response {
        let key = (Arc::as_ptr(mesh) as usize, material);
        let side = ui.available_width().clamp(64., 420.);
        if self.shown != Some(key) || self.texture.is_none() {
            let image = draw(mesh, material, 384);
            match &mut self.texture {
                Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                None => {
                    self.texture = Some(ui.ctx().load_texture(
                        "auto-uv-layout",
                        image,
                        egui::TextureOptions::LINEAR,
                    ))
                }
            }
            self.shown = Some(key);
        }
        let texture = self.texture.as_ref().expect("drawn above");
        ui.add(egui::Image::new((texture.id(), egui::vec2(side, side))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rebuilt::{Corner, Polygon};

    #[test]
    fn faces_are_filled_and_only_chart_outlines_drawn() {
        let corner = |u: f32, v: f32| Corner {
            uv: [u, v],
            ..Default::default()
        };
        // Two quads sharing an edge in UV: one chart, outlined around both.
        let mesh = Mesh {
            positions: vec![[0.; 3]; 6],
            polygons: vec![
                Polygon {
                    vertices: [0, 1, 2, 3],
                    sides: 4,
                    corners: [
                        corner(0.1, 0.1),
                        corner(0.5, 0.1),
                        corner(0.5, 0.9),
                        corner(0.1, 0.9),
                    ],
                    material: 0,
                },
                Polygon {
                    vertices: [1, 4, 5, 2],
                    sides: 4,
                    corners: [
                        corner(0.5, 0.1),
                        corner(0.9, 0.1),
                        corner(0.9, 0.9),
                        corner(0.5, 0.9),
                    ],
                    material: 1,
                },
            ],
        };
        let at = |image: &egui::ColorImage, u: f32, v: f32| {
            let size = image.size[0] as f32;
            let (x, y) = ((u * size) as usize, ((1. - v) * size) as usize);
            image.pixels[y * image.size[0] + x]
        };
        let all = draw(&mesh, None, 100);
        let [fill, outline] = [FILL, OUTLINE].map(|[r, g, b]| egui::Color32::from_rgb(r, g, b));
        assert_eq!(at(&all, 0.3, 0.5), fill);
        assert_eq!(at(&all, 0.7, 0.5), fill);
        // The shared middle edge is not an outline; the outer edges are.
        assert_eq!(at(&all, 0.505, 0.5), fill);
        assert_eq!(at(&all, 0.1, 0.5), outline);
        // One material alone is outlined on its own.
        let second = draw(&mesh, Some(1), 100);
        assert_ne!(at(&second, 0.3, 0.5), fill);
        assert_eq!(at(&second, 0.5, 0.5), outline);
    }
}
