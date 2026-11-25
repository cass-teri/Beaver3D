//! Geometry-aware illustration and paint finish, shared by raster and path-traced images.
use crate::{
    denoise::{Guide, Rect},
    document::{V3, dot},
    shader_presets::ShaderPreset,
};
use eframe::egui::{Color32, ColorImage};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Default)]
pub struct Surface {
    depth: f32,
    material: u32,
    normal: [i8; 3],
    protected: bool,
}
impl Surface {
    pub fn new(depth: f32, material: u32, normal: V3, protected: bool) -> Self {
        Self {
            depth,
            material,
            normal: normal.map(|v| (v.clamp(-1., 1.) * 127.).round() as i8),
            protected,
        }
    }

    pub fn from_guide(guide: Guide) -> Self {
        let material = guide.tag & !(crate::denoise::EMISSIVE | crate::denoise::TRANSMISSIVE);
        let protected = material != guide.tag;
        Self::new(guide.depth, material, guide.normal, protected)
    }

    fn cosine(self, other: Self) -> f32 {
        let a = self.normal.map(i32::from);
        let b = other.normal.map(i32::from);
        (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]) as f32 / (127. * 127.)
    }
}

fn scale(size: [usize; 2]) -> f32 {
    (size[0].min(size[1]) as f32 / 650.).clamp(0.32, 6.4)
}

const OIL_RADIUS: f32 = 15.;
const GOUACHE_RADIUS: f32 = 12.;
const WATERCOLOR_RADIUS: f32 = 9.;
const PASTEL_RADIUS: f32 = 7.;
const CINEMA_RADIUS: f32 = 5.;
const MAX_STRETCH: f32 = 1.55;

#[derive(Clone, Copy)]
pub struct Finish {
    pub preset: ShaderPreset,
    pub strength: f32,
}
impl Finish {
    pub fn active(self) -> bool {
        self.preset != ShaderPreset::OpenPbr && self.strength > 0.
    }

    pub fn halo(self, size: [usize; 2]) -> usize {
        if !self.active() {
            return 0;
        }
        let radius = match self.preset {
            ShaderPreset::OilPaint => OIL_RADIUS * MAX_STRETCH,
            ShaderPreset::Gouache => GOUACHE_RADIUS * MAX_STRETCH,
            ShaderPreset::Watercolor => WATERCOLOR_RADIUS * MAX_STRETCH,
            ShaderPreset::SoftPastel => PASTEL_RADIUS * MAX_STRETCH,
            ShaderPreset::PaintedCinema => CINEMA_RADIUS * MAX_STRETCH,
            _ => 4.,
        };
        (radius * scale(size)).ceil() as usize + 2
    }
}

pub fn from_guides(
    image: ColorImage,
    finish: Finish,
    frame: [usize; 2],
    rect: Rect,
    guides: Option<&[Guide]>,
    cancel: &AtomicBool,
) -> Option<ColorImage> {
    if !finish.active() {
        return Some(image);
    }
    let surfaces: Vec<_> = guides?.iter().copied().map(Surface::from_guide).collect();
    apply(image, finish, frame, rect, &surfaces, Some(cancel))
}

pub fn apply(
    image: ColorImage,
    finish: Finish,
    frame: [usize; 2],
    rect: Rect,
    surfaces: &[Surface],
    cancel: Option<&AtomicBool>,
) -> Option<ColorImage> {
    if !finish.active() {
        return Some(image);
    }
    let mut result = image.clone();
    let canvas = Canvas {
        source: &image,
        surfaces,
        rect,
        scale: scale(frame),
    };
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().clamp(1, 8));
    let rows = rect.height.div_ceil(workers).max(1);
    let complete = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for (part, pixels) in result.pixels.chunks_mut(rows * rect.width).enumerate() {
            let canvas = &canvas;
            handles.push(scope.spawn(move || {
                for (row, line) in pixels.chunks_mut(rect.width).enumerate() {
                    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                        return false;
                    }
                    let y = part * rows + row;
                    for (x, pixel) in line.iter_mut().enumerate() {
                        let guide = canvas.surfaces[y * rect.width + x];
                        if guide.material != 0 && !guide.protected && pixel.a() != 0 {
                            *pixel = canvas.finish(finish, x as i32, y as i32, *pixel, guide);
                        }
                    }
                }
                true
            }));
        }
        handles.into_iter().all(|h| h.join().unwrap_or(false))
    });
    complete.then_some(result)
}

struct Canvas<'a> {
    source: &'a ColorImage,
    surfaces: &'a [Surface],
    rect: Rect,
    scale: f32,
}

fn rgb(pixel: Color32) -> V3 {
    let [r, g, b, _] = pixel.to_srgba_unmultiplied();
    [r as f32 / 255., g as f32 / 255., b as f32 / 255.]
}

fn mix(a: V3, b: V3, weight: f32) -> V3 {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * weight)
}

fn luma(color: V3) -> f32 {
    dot(color, [0.2126, 0.7152, 0.0722])
}

fn smooth(lo: f32, hi: f32, value: f32) -> f32 {
    let t = ((value - lo) / (hi - lo)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

fn hash(x: i32, y: i32, seed: u32) -> f32 {
    let mut bits = (x as u32).wrapping_mul(0x8da6_b343)
        ^ (y as u32).wrapping_mul(0xd816_3841)
        ^ seed.wrapping_mul(0xcb1a_b31f);
    bits = (bits ^ (bits >> 16)).wrapping_mul(0x7feb_352d);
    ((bits ^ (bits >> 15)) & 0xffff) as f32 / 65535.
}

fn noise(x: f32, y: f32, pitch: f32, seed: u32) -> f32 {
    let [x, y] = [x / pitch, y / pitch];
    let [ix, iy] = [x.floor() as i32, y.floor() as i32];
    let [u, v] = [smooth(0., 1., x - ix as f32), smooth(0., 1., y - iy as f32)];
    let a = hash(ix, iy, seed) * (1. - u) + hash(ix + 1, iy, seed) * u;
    let b = hash(ix, iy + 1, seed) * (1. - u) + hash(ix + 1, iy + 1, seed) * u;
    a * (1. - v) + b * v
}

impl Canvas<'_> {
    fn index(&self, x: i32, y: i32) -> usize {
        let x = x.clamp(0, self.rect.width as i32 - 1) as usize;
        let y = y.clamp(0, self.rect.height as i32 - 1) as usize;
        y * self.rect.width + x
    }

    fn guide(&self, x: i32, y: i32) -> Surface {
        self.surfaces[self.index(x, y)]
    }

    fn sample(&self, x: i32, y: i32, guide: Surface) -> Option<V3> {
        let index = self.index(x, y);
        let other = self.surfaces[index];
        let pixel = self.source.pixels[index];
        (other.material == guide.material
            && !other.protected
            && guide.cosine(other) > 0.64
            && (other.depth - guide.depth).abs() < 0.065 * guide.depth.max(1.)
            && pixel.a() != 0)
            .then(|| rgb(pixel))
    }

    fn edges(&self, x: i32, y: i32, guide: Surface, radius: f32) -> [f32; 2] {
        let mut silhouette: f32 = 0.;
        let mut detail: f32 = 0.;
        let focal_depth = guide.depth.max(1.);
        for (dx, dy) in [(1., 0.), (0., 1.), (0.707, 0.707), (0.707, -0.707)] {
            let dx = (dx * radius).round() as i32;
            let dy = (dy * radius).round() as i32;
            let a = self.guide(x - dx, y - dy);
            let b = self.guide(x + dx, y + dy);
            for (near, opposite) in [(a, b), (b, a)] {
                if near.material == 0 {
                    silhouette = 1.;
                    continue;
                }
                let delta = near.depth - guide.depth;
                let slope = if opposite.material == 0 {
                    0.
                } else {
                    (guide.depth - opposite.depth).max(0.)
                };
                silhouette = silhouette.max(smooth(0.018, 0.057, (delta - slope) / focal_depth));
                let crease = (1. - guide.cosine(near)).max(0.);
                let continuation = (1. - guide.cosine(opposite)).max(0.);
                let crease = smooth(0.08, 0.36, (crease - continuation * 0.75).max(0.));
                let seam = if near.material != guide.material {
                    0.23
                } else {
                    0.
                };
                detail = detail.max(crease.max(seam));
            }
        }
        let coverage = radius.min(1.);
        [silhouette * coverage, detail * coverage]
    }

    // Global canvas coordinates keep brushwork and paper continuous across tile boundaries.
    fn finish(&self, finish: Finish, x: i32, y: i32, pixel: Color32, guide: Surface) -> Color32 {
        use ShaderPreset::*;
        let preset = finish.preset;
        let color = rgb(pixel);
        let gx = x as f32 + self.rect.x as f32;
        let gy = y as f32 + self.rect.y as f32;
        let u = gx / self.scale;
        let v = gy / self.scale;
        let tooth = hash(gx as i32, gy as i32, 41) - 0.5;
        let result = match preset {
            Toon | Anime | InkedComic | SoftCartoon => {
                let (weight, width, ink) = match preset {
                    Anime => (0.86, 1.35, [0.095, 0.064, 0.14]),
                    InkedComic => (0.98, 2.45, [0.048, 0.041, 0.067]),
                    SoftCartoon => (0.27, 1.12, [0.16, 0.10, 0.21]),
                    _ => (0.63, 1.55, [0.080, 0.058, 0.11]),
                };
                let fine = self.edges(x, y, guide, (self.scale * width * 0.58).max(0.6));
                let outer = self.edges(x, y, guide, (self.scale * width).max(0.75));
                let strength = weight * fine[0].max(0.58 * outer[0]).max(0.82 * fine[1]);
                let fill = if preset == InkedComic {
                    let value = luma(color);
                    let warp = 0.48 * noise(u, v, 38., 63);
                    let hatch = smooth(0.47, 0.90, ((u + v * 0.68 + warp) * 1.05).cos());
                    let cross = smooth(0.58, 0.94, ((u - v * 0.82) * 0.94).cos());
                    let amount = hatch * 0.48 * (1. - smooth(0.24, 0.56, value))
                        + cross * 0.36 * (1. - smooth(0.08, 0.25, value));
                    mix(color, ink, amount * smooth(0.31, 0.58, self.scale))
                } else {
                    color
                };
                mix(fill, ink, strength)
            }
            OilPaint | Gouache => {
                let oil = preset == OilPaint;
                let flow = self.paint_flow(x, y, guide, color);
                let broad = self.paint(
                    x,
                    y,
                    guide,
                    color,
                    flow,
                    if oil { OIL_RADIUS } else { GOUACHE_RADIUS },
                );
                let fine = self.paint(x, y, guide, color, flow, if oil { 6. } else { 4.5 });
                let paint = mix(broad, fine, if oil { 0.32 } else { 0.42 });
                let pigment = noise(u, v, if oil { 8. } else { 4. }, 23) - 0.5;
                let weave = ((u * 2.7).sin() * (v * 2.7).sin()) * 0.009;
                paint.map(|c| c + weave + pigment * 0.034 + tooth * if oil { 0.015 } else { 0.027 })
            }
            Watercolor => {
                let flow = self.paint_flow(x, y, guide, color);
                let color = self.paint(x, y, guide, color, flow, WATERCOLOR_RADIUS);
                let warp = (noise(u, v, 39., 71) - 0.5) * 17.;
                let wash = noise(u * 0.73 + warp, v, 28., 5) * 0.73
                    + noise(u + warp, v * 0.82, 10., 7) * 0.27;
                let [edge, detail] = self.edges(x, y, guide, (self.scale * (1.5 + wash)).max(0.75));
                let blooms = smooth(0.43, 0.54, wash) - smooth(0.54, 0.66, wash);
                let granulation = (noise(u, v, 2.8, 93) - 0.5) * 0.19 + tooth * 0.075;
                let density = (0.61
                    + (wash - 0.5) * 0.44
                    + blooms * 0.12
                    + edge * 0.29
                    + detail * 0.21
                    + granulation)
                    .max(0.28);
                let paper = [0.988, 0.972, 0.932];
                std::array::from_fn(|i| paper[i] * (0.14 + 0.86 * color[i]).powf(density))
            }
            SoftPastel => {
                let flow = self.paint_flow(x, y, guide, color);
                let color = self.paint(x, y, guide, color, flow, PASTEL_RADIUS);
                let streak = noise(u * 0.34 + v * 0.22, v - u * 0.46, 4.4, 14);
                let dust = noise(u, v, 1.9, 92) * 0.84 + (tooth + 0.5) * 0.16;
                let tooth = smooth(0.39, 0.76, dust) * (0.12 + 0.21 * streak);
                mix(
                    color.map(|c| c * (0.90 + 0.20 * streak)),
                    [0.94, 0.88, 0.82],
                    tooth,
                )
            }
            PaintedCinema => {
                let flow = self.paint_flow(x, y, guide, color);
                let simplified = self.paint(x, y, guide, color, flow, CINEMA_RADIUS);
                let [_, crease] = self.edges(x, y, guide, self.scale.max(0.75));
                mix(color, simplified, 0.45).map(|channel| channel * (1. - 0.09 * crease))
            }
            OpenPbr => color,
        };
        let [r, g, b] =
            mix(color, result, finish.strength).map(|c| (c.clamp(0., 1.) * 255.).round() as u8);
        Color32::from_rgba_unmultiplied(r, g, b, pixel.a())
    }

    // Estimate a smoothed RGB structure tensor from nearby central differences.
    fn paint_flow(&self, x: i32, y: i32, guide: Surface, color: V3) -> PaintFlow {
        let step = self.scale.round().max(1.) as i32;
        let mut xx = 0.;
        let mut xy = 0.;
        let mut yy = 0.;
        let samples: [[V3; 3]; 3] = std::array::from_fn(|row| {
            std::array::from_fn(|col| {
                if row == 1 && col == 1 {
                    color
                } else {
                    self.sample(
                        x + (col as i32 - 1) * step,
                        y + (row as i32 - 1) * step,
                        guide,
                    )
                    .unwrap_or(color)
                }
            })
        });
        for (i, weight) in [1., 2., 1.].into_iter().enumerate() {
            for ((right, left), (bottom, top)) in samples[i][2]
                .into_iter()
                .zip(samples[i][0])
                .zip(samples[2][i].into_iter().zip(samples[0][i]))
            {
                let dx = right - left;
                let dy = bottom - top;
                xx += weight * dx * dx;
                yy += weight * dy * dy;
            }
        }
        // Correlate derivatives from the same quadrant to recover diagonal flow.
        for (row, col) in [(0, 0), (0, 2), (2, 0), (2, 2)] {
            for ((right, left), (bottom, top)) in samples[row][2]
                .into_iter()
                .zip(samples[row][0])
                .zip(samples[2][col].into_iter().zip(samples[0][col]))
            {
                let dx = right - left;
                let dy = bottom - top;
                xy += dx * dy;
            }
        }
        let angle = 0.5 * (2. * xy).atan2(xx - yy);
        let (sin, cos) = angle.sin_cos();
        let coherence = ((xx - yy).hypot(2. * xy) / (xx + yy + 0.012)).min(1.);
        PaintFlow {
            tangent: [-sin, cos],
            stretch: 1. + (MAX_STRETCH - 1.) * coherence,
        }
    }

    // Sparse anisotropic Kuwahara filter. Staggered rings share samples
    // between neighboring sectors, and low-variance sectors carry more weight.
    fn paint(&self, x: i32, y: i32, guide: Surface, color: V3, flow: PaintFlow, radius: f32) -> V3 {
        const D: f32 = std::f32::consts::FRAC_1_SQRT_2;
        const DIRECTIONS: [[f32; 2]; 8] = [
            [1., 0.],
            [D, D],
            [0., 1.],
            [-D, D],
            [-1., 0.],
            [-D, -D],
            [0., -1.],
            [D, -D],
        ];
        let radius = radius * self.scale;
        let [tx, ty] = flow.tangent;
        let mut sectors = [Sector {
            mass: 0.,
            sum: [0.; 3],
            energy: 0.,
        }; 8];
        for (distance, weight, stagger) in
            [(0.28, 1., false), (0.62, 0.82, true), (1., 0.42, false)]
        {
            for (i, [mut along, mut across]) in DIRECTIONS.into_iter().enumerate() {
                let next = (i + 1) % sectors.len();
                if stagger {
                    let [u, v] = DIRECTIONS[next];
                    // Normalize the midpoint of directions 45 degrees apart.
                    along = (along + u) * 0.5411961;
                    across = (across + v) * 0.5411961;
                }
                along *= radius * distance * flow.stretch;
                across *= radius * distance / flow.stretch;
                let dx = (tx * along - ty * across).round() as i32;
                let dy = (ty * along + tx * across).round() as i32;
                if (dx == 0 && dy == 0) || !self.contains(x + dx, y + dy) {
                    continue;
                }
                if let Some(sample) = self.sample(x + dx, y + dy, guide) {
                    let delta = std::array::from_fn(|c| sample[c] - color[c]);
                    let energy = dot(delta, delta);
                    sectors[i].add(delta, energy, weight);
                    if stagger {
                        sectors[next].add(delta, energy, weight);
                    }
                }
            }
        }
        let mut correction = [0.; 3];
        let mut total = 0.;
        for sector in sectors {
            // The center belongs to every sector. Its weight both stabilizes
            // thin features and limits the influence of partially masked sectors.
            let mass = sector.mass + 0.85;
            let mean = sector.sum.map(|c| c / mass);
            let variance = (sector.energy / mass - dot(mean, mean)).max(0.);
            let contrast = 105. * variance;
            let weight = 1. / (1. + contrast * contrast);
            total += weight;
            for c in 0..3 {
                correction[c] += weight * mean[c];
            }
        }
        std::array::from_fn(|c| color[c] + correction[c] / total)
    }

    fn contains(&self, x: i32, y: i32) -> bool {
        (0..self.rect.width as i32).contains(&x) && (0..self.rect.height as i32).contains(&y)
    }
}

#[derive(Clone, Copy)]
struct PaintFlow {
    tangent: [f32; 2],
    stretch: f32,
}

#[derive(Clone, Copy)]
struct Sector {
    mass: f32,
    sum: V3,
    energy: f32,
}

impl Sector {
    fn add(&mut self, delta: V3, energy: f32, weight: f32) {
        self.mass += weight;
        self.energy += energy * weight;
        for (sum, value) in self.sum.iter_mut().zip(delta) {
            *sum += weight * value;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::denoise::copy_core;

    #[test]
    fn paint_reduces_small_variation_and_respects_edges() {
        let size = [48, 48];
        let surface = Surface::new(2., 1, [0., 0., 1.], false);
        let mut surfaces = vec![surface; size[0] * size[1]];
        let mut source = ColorImage::filled(size, Color32::GRAY);
        for y in 0..size[1] {
            for x in 0..size[0] {
                let index = y * size[0] + x;
                let value = match x {
                    0..24 => 64,
                    24..36 => 192,
                    _ => {
                        surfaces[index].material = 2;
                        255
                    }
                };
                source.pixels[index] = Color32::from_gray(value);
            }
        }
        source.pixels[24 * size[0] + 12] = Color32::from_gray(80);
        let canvas = Canvas {
            source: &source,
            surfaces: &surfaces,
            rect: Rect::full(size),
            scale: 1.,
        };
        let filtered = |x| {
            let color = rgb(source.pixels[canvas.index(x, 24)]);
            let flow = canvas.paint_flow(x, 24, surface, color);
            canvas.paint(x, 24, surface, color, flow, OIL_RADIUS)[0] * 255.
        };
        assert!(filtered(12) < 73.);
        assert!(filtered(23) < 70.);
        assert!(filtered(24) > 186.);
        assert!((filtered(35) - 192.).abs() < 1.);
    }

    #[test]
    fn finishes_match_across_tiles_and_preserve_masked_pixels() {
        let size = [96, 72];
        let full = Rect::full(size);
        let mut source = ColorImage::filled(size, Color32::TRANSPARENT);
        let mut surfaces = vec![Surface::default(); source.pixels.len()];
        for y in 6..size[1] - 6 {
            for x in 5..size[0] - 5 {
                let index = y * size[0] + x;
                let left = x < 47;
                let protected = (30..38).contains(&y) && (44..53).contains(&x);
                surfaces[index] = Surface::new(
                    if left { 2. } else { 2.6 },
                    if left { 1 } else { 2 },
                    if left { [0., 0., 1.] } else { [0.8, 0., 0.6] },
                    protected,
                );
                let alpha = if y == 6 { 180 } else { 255 };
                source.pixels[index] = Color32::from_rgba_unmultiplied(
                    (32 + x * 2) as u8,
                    (72 + y * 2) as u8,
                    106,
                    alpha,
                );
            }
        }
        for preset in ShaderPreset::CARTOON
            .into_iter()
            .chain(ShaderPreset::PAINTERLY)
        {
            let finish = Finish {
                preset,
                strength: 1.,
            };
            let expected = apply(source.clone(), finish, size, full, &surfaces, None).unwrap();
            assert_ne!(expected, source, "{preset:?}");
            assert_eq!(expected.pixels[0], source.pixels[0]);
            assert_eq!(
                expected.pixels[33 * size[0] + 46],
                source.pixels[33 * size[0] + 46]
            );
            assert_eq!(expected.pixels[6 * size[0] + 47].a(), 180);
            let mut tiled = ColorImage::filled(size, Color32::TRANSPARENT);
            for x in [0, 48] {
                let core = Rect {
                    x,
                    width: 48,
                    ..full
                };
                let rect = core.expanded(size, finish.halo(size));
                let indices = (0..rect.height).flat_map(|y| {
                    let start = (rect.y + y) * size[0] + rect.x;
                    start..start + rect.width
                });
                let guides: Vec<_> = indices.clone().map(|i| surfaces[i]).collect();
                let image =
                    ColorImage::new(rect.size(), indices.map(|i| source.pixels[i]).collect());
                let result = apply(image, finish, size, rect, &guides, None).unwrap();
                copy_core(&mut tiled, &result, rect, core);
            }
            assert_eq!(expected.pixels, tiled.pixels, "{preset:?}");
        }
    }
}
