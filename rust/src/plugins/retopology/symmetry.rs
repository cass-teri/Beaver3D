//! Mirror symmetry: cut the model at its mirror plane, rebuild one half and
//! mirror it, so both halves get the same topology.

use super::spatial::{P, TriangleTree, add, dot, length, length2, scale, sub, wide};
use crate::document::Triangle;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Plane {
    pub(crate) point: P,
    /// Unit normal; the half it points into is rebuilt and mirrored.
    pub(crate) normal: P,
}

impl Plane {
    pub(crate) fn distance(&self, p: P) -> f64 {
        dot(sub(p, self.point), self.normal)
    }

    pub(crate) fn reflect(&self, p: P) -> P {
        sub(p, scale(self.normal, 2. * self.distance(p)))
    }

    pub(crate) fn snap(&self, p: P) -> P {
        sub(p, scale(self.normal, self.distance(p)))
    }
}

#[derive(Clone, Copy)]
struct Vertex {
    p: P,
    normal: [f32; 3],
    uv: [f32; 2],
    uv1: Option<[f32; 2]>,
    color: Option<u32>,
}

fn lerp_color(a: u32, b: u32, t: f32) -> u32 {
    (0..4).fold(0, |packed, byte| {
        let shift = byte * 8;
        let (x, y) = (((a >> shift) & 255) as f32, ((b >> shift) & 255) as f32);
        packed | (((x + (y - x) * t).round().clamp(0., 255.) as u32) << shift)
    })
}

fn lerp(a: &Vertex, b: &Vertex, t: f64, plane: &Plane) -> Vertex {
    let tf = t as f32;
    let mix2 = |x: [f32; 2], y: [f32; 2]| [x[0] + (y[0] - x[0]) * tf, x[1] + (y[1] - x[1]) * tf];
    let n = std::array::from_fn(|i| a.normal[i] + (b.normal[i] - a.normal[i]) * tf);
    let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-12);
    Vertex {
        p: plane.snap(add(a.p, scale(sub(b.p, a.p), t))),
        normal: n.map(|v: f32| v / length),
        uv: mix2(a.uv, b.uv),
        uv1: a.uv1.zip(b.uv1).map(|(x, y)| mix2(x, y)),
        color: a.color.zip(b.color).map(|(x, y)| lerp_color(x, y, tf)),
    }
}

fn polygon_triangles(corners: &[Vertex], material: usize, out: &mut Vec<Triangle>) {
    for i in 1..corners.len().saturating_sub(1) {
        let c = [corners[0], corners[i], corners[i + 1]];
        let positions = c.map(|v| v.p.map(|x| x as f32));
        if positions[0] == positions[1]
            || positions[1] == positions[2]
            || positions[0] == positions[2]
        {
            continue;
        }
        out.push(Triangle {
            positions,
            normals: c.map(|v| v.normal),
            uv: c.map(|v| v.uv),
            uv1: c
                .iter()
                .all(|v| v.uv1.is_some())
                .then(|| c.map(|v| v.uv1.unwrap_or_default())),
            colors: c
                .iter()
                .all(|v| v.color.is_some())
                .then(|| c.map(|v| v.color.unwrap_or_default())),
            material,
        });
    }
}

/// Cut triangles at the plane into the half the normal points into and the
/// other half. Corners within `tolerance` of the plane are moved onto it, and
/// faces lying in the plane are dropped: mirroring would double them.
pub(super) fn split(
    triangles: &[Triangle],
    plane: &Plane,
    tolerance: f64,
) -> (Vec<Triangle>, Vec<Triangle>) {
    let mut positive = Vec::new();
    let mut negative = Vec::new();
    for t in triangles {
        if !t.positions.iter().flatten().all(|v| v.is_finite()) {
            continue;
        }
        let corners: [Vertex; 3] = std::array::from_fn(|i| Vertex {
            p: wide(t.positions[i]),
            normal: t.normals[i],
            uv: t.uv[i],
            uv1: t.uv1.map(|uv| uv[i]),
            color: t.colors.map(|c| c[i]),
        });
        let mut d = corners.map(|c| plane.distance(c.p));
        let mut corners = corners;
        for (distance, corner) in d.iter_mut().zip(&mut corners) {
            if distance.abs() <= tolerance {
                *distance = 0.;
                corner.p = plane.snap(corner.p);
            }
        }
        if d.iter().all(|&x| x == 0.) {
            continue;
        }
        if d.iter().all(|&x| x >= 0.) {
            polygon_triangles(&corners, t.material, &mut positive);
            continue;
        }
        if d.iter().all(|&x| x <= 0.) {
            polygon_triangles(&corners, t.material, &mut negative);
            continue;
        }
        for (side, out) in [(1., &mut positive), (-1., &mut negative)] {
            let mut polygon: Vec<Vertex> = Vec::with_capacity(4);
            for i in 0..3 {
                let j = (i + 1) % 3;
                if side * d[i] >= 0. {
                    polygon.push(corners[i]);
                }
                if d[i] * d[j] < 0. {
                    polygon.push(lerp(&corners[i], &corners[j], d[i] / (d[i] - d[j]), plane));
                }
            }
            if polygon.len() >= 3 {
                polygon_triangles(&polygon, t.material, out);
            }
        }
    }
    (positive, negative)
}

/// The candidate plane the model is most symmetric about, and its asymmetry:
/// the mean distance from mirrored surface samples to the surface, as a
/// fraction of the model's size.
pub(super) fn choose(triangles: &[Triangle], candidates: &[Plane]) -> Option<(Plane, f64)> {
    let finite: Vec<([[f32; 3]; 3], u32)> = triangles
        .iter()
        .enumerate()
        .filter(|(_, t)| t.positions.iter().flatten().all(|v| v.is_finite()))
        .map(|(i, t)| (t.positions, i as u32))
        .collect();
    if finite.is_empty() || candidates.is_empty() {
        return None;
    }
    let (low, high) = finite.iter().flat_map(|(p, _)| p.iter()).fold(
        ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]),
        |(low, high), p| {
            (
                std::array::from_fn(|i| low[i].min(f64::from(p[i]))),
                std::array::from_fn(|i| high[i].max(f64::from(p[i]))),
            )
        },
    );
    let size = length(sub(high, low)).max(1e-30);
    let step = finite.len().div_ceil(4000).max(1);
    let samples: Vec<(P, f64)> = finite
        .iter()
        .step_by(step)
        .map(|(p, _)| {
            let [a, b, c] = p.map(wide);
            let area = length(super::spatial::cross(sub(b, a), sub(c, a)));
            (scale(add(add(a, b), c), 1. / 3.), area)
        })
        .collect();
    let tree = TriangleTree::new(finite);
    candidates
        .iter()
        .map(|plane| {
            let (mut sum, mut weight) = (0., 0.);
            for &(p, area) in &samples {
                let mirrored = plane.reflect(p);
                if let Some(hit) = tree.closest(mirrored) {
                    sum += length2(sub(hit.point, mirrored)).sqrt() * area;
                    weight += area;
                }
            }
            (*plane, if weight > 0. { sum / weight / size } else { 1. })
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn triangle(positions: [[f32; 3]; 3]) -> Triangle {
        Triangle {
            positions,
            normals: [[0., 0., 1.]; 3],
            uv: positions.map(|p| [p[0], p[1]]),
            uv1: None,
            colors: Some([0xff0000ff, 0xff00ff00, 0xffff0000]),
            material: 2,
        }
    }

    #[test]
    fn split_cuts_at_the_plane_and_interpolates_attributes() {
        let plane = Plane {
            point: [0.; 3],
            normal: [1., 0., 0.],
        };
        let t = triangle([[-1., 0., 0.], [1., 0., 0.], [1., 1., 0.]]);
        let (positive, negative) = split(&[t], &plane, 1e-9);
        let area = |ts: &[Triangle]| -> f64 {
            ts.iter()
                .map(|t| {
                    let [a, b, c] = t.positions.map(wide);
                    0.5 * length(super::super::spatial::cross(sub(b, a), sub(c, a)))
                })
                .sum()
        };
        assert!((area(&positive) + area(&negative) - 1.).abs() < 1e-6);
        assert!((area(&negative) - 0.25).abs() < 1e-6);
        for t in positive.iter().chain(&negative) {
            assert_eq!(t.material, 2);
            for (p, uv) in t.positions.iter().zip(t.uv) {
                assert!((uv[0] - p[0]).abs() < 1e-6 && (uv[1] - p[1]).abs() < 1e-6);
            }
        }
        assert!(
            positive
                .iter()
                .all(|t| t.positions.iter().all(|p| p[0] >= 0.))
        );
        assert!(
            negative
                .iter()
                .all(|t| t.positions.iter().all(|p| p[0] <= 0.))
        );
        // Faces lying in the plane are dropped.
        let flat = triangle([[0., 0., 0.], [0., 1., 0.], [0., 0., 1.]]);
        let (positive, negative) = split(&[flat], &plane, 1e-9);
        assert!(positive.is_empty() && negative.is_empty());
    }

    #[test]
    fn choose_prefers_the_symmetric_plane() {
        // An L shape: symmetric about x = 0 only.
        let mut triangles = Vec::new();
        for x in -4_i32..4 {
            for y in 0..3 {
                let (x, y) = (
                    x as f32,
                    y as f32 + if (x * 2 + 1).abs() < 4 { 0. } else { 1. },
                );
                triangles.push(triangle([[x, y, 0.], [x + 1., y, 0.], [x, y + 1., 0.]]));
                triangles.push(triangle([
                    [x + 1., y, 0.],
                    [x + 1., y + 1., 0.],
                    [x, y + 1., 0.],
                ]));
            }
        }
        let planes = [
            Plane {
                point: [0.; 3],
                normal: [1., 0., 0.],
            },
            Plane {
                point: [1.5, 0., 0.],
                normal: [1., 0., 0.],
            },
        ];
        let (best, error) = choose(&triangles, &planes).unwrap();
        assert_eq!(best, planes[0]);
        assert!(error < 1e-6, "{error}");
    }
}
