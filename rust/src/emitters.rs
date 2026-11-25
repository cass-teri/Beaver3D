//! Power/area-weighted emissive triangle sampling shared by CPU and GPU.
use crate::{assets::SceneAssets, document::*};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Emitter {
    pub triangle: u32,
    pub cdf: f32,
    pub area_pdf: f32,
    pub padding: f32,
}
/// A spatially compact cluster of emitters from one material (one USD light, or
/// part of an emissive material). Light sampling chooses a group by its power
/// over distance from the shading point, then a triangle by area and emission.
#[derive(Clone, Copy, Debug)]
pub struct Group {
    pub center: V3,
    pub radius: f32,
    /// Share of the global power distribution, the sum of its triangle probabilities.
    pub power: f32,
    /// Emission normal of a one-sided planar light, otherwise zero.
    pub normal: V3,
    pub first: u32,
    pub count: u32,
}
/// More groups than this fall back to power-only selection.
pub const MAX_GROUPS: usize = 64;
/// Share of group selection that ignores position, so occluded nearby lights
/// never starve the distant ones of samples.
const GLOBAL_SHARE: f32 = 0.15;
pub struct Distribution {
    pub entries: Vec<Emitter>,
    pub area_pdfs: Vec<f32>,
    pub groups: Vec<Group>,
    /// Entries ordered by group; `cdf` and `area_pdf` are local to the group.
    pub group_entries: Vec<Emitter>,
    /// Group of each emissive triangle, `u32::MAX` elsewhere. Empty without groups.
    pub triangle_groups: Vec<u32>,
}
impl Distribution {
    pub fn new(
        triangles: &[Triangle],
        materials: &[Value],
        assets: &SceneAssets,
        cancel: &AtomicBool,
    ) -> Option<Self> {
        let mut peaks = Vec::with_capacity(materials.len());
        for (index, material) in materials.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            if crate::plates::is_plate(material) {
                peaks.push(0.);
                continue;
            }
            let lum = input(material, "emission_luminance", [0.; 3])[0].max(0.);
            let color = input(material, "emission_color", [1.; 3])
                .into_iter()
                .fold(0., f32::max);
            let maps = assets.materials.get(index);
            let peak = if lum > 0. && color > 0. {
                lum * color
                    * maps
                        .and_then(|m| m.get("emission_color"))
                        .map_or(1., |m| m.peak())
                    * maps
                        .and_then(|m| m.get("emission_luminance"))
                        .map_or(1., |m| m.peak())
            } else {
                0.
            };
            peaks.push(peak);
        }
        let mut weighted = Vec::new();
        let mut total = 0_f64;
        for (index, t) in triangles.iter().enumerate() {
            if index % 4096 == 0 && cancel.load(Ordering::Relaxed) {
                return None;
            }
            let peak = peaks[t.material];
            if peak <= 0. || !peak.is_finite() {
                continue;
            }
            let n = cross(
                sub(t.positions[1], t.positions[0]),
                sub(t.positions[2], t.positions[0]),
            );
            let area = dot(n, n).sqrt() * 0.5;
            if area <= 1e-20 || !area.is_finite() {
                continue;
            }
            let material = &materials[t.material];
            let maps = assets.materials.get(t.material);
            let color = input(material, "emission_color", [1.; 3]);
            let lum = input(material, "emission_luminance", [0.; 3])[0].max(0.);
            let mut estimate = 0.;
            for bary in [
                [1., 0., 0.],
                [0., 1., 0.],
                [0., 0., 1.],
                [1. / 3.; 3],
                [0.5, 0.5, 0.],
                [0.5, 0., 0.5],
                [0., 0.5, 0.5],
            ] {
                let uv = std::array::from_fn(|c| (0..3).map(|i| t.uv[i][c] * bary[i]).sum());
                let uv1_values = t.uv1.unwrap_or(t.uv);
                let uv1 = std::array::from_fn(|c| (0..3).map(|i| uv1_values[i][c] * bary[i]).sum());
                let c = maps
                    .and_then(|m| m.get("emission_color"))
                    .map_or([1.; 3], |m| m.sample(uv, uv1));
                let l = maps
                    .and_then(|m| m.get("emission_luminance"))
                    .map_or(1., |m| m.sample(uv, uv1)[0]);
                estimate += (color[0] * c[0] * 0.2126
                    + color[1] * c[1] * 0.7152
                    + color[2] * c[2] * 0.0722)
                    * lum
                    * l
                    / 7.;
            }
            // Keep support for small bright texels missed by the quadrature.
            let weight = area as f64 * estimate.max(peak * 0.01) as f64;
            total += weight;
            weighted.push((index, area, weight));
        }
        let mut entries = Vec::with_capacity(weighted.len());
        let mut area_pdfs = vec![0.; triangles.len()];
        let mut cumulative = 0.;
        for (index, area, weight) in weighted {
            let probability = weight / total;
            cumulative += probability;
            let area_pdf = (probability / area as f64) as f32;
            area_pdfs[index] = area_pdf;
            entries.push(Emitter {
                triangle: index as u32,
                cdf: cumulative as f32,
                area_pdf,
                padding: 0.,
            });
        }
        if let Some(last) = entries.last_mut() {
            last.cdf = 1.;
        }
        let (groups, mut group_entries, triangle_groups) =
            Self::group(triangles, materials, &entries);
        for entry in &mut group_entries {
            let group = &groups[triangle_groups[entry.triangle as usize] as usize];
            entry.area_pdf = area_pdfs[entry.triangle as usize] / group.power;
        }
        Some(Self {
            entries,
            area_pdfs,
            groups,
            group_entries,
            triangle_groups,
        })
    }

    fn group(
        triangles: &[Triangle],
        materials: &[Value],
        entries: &[Emitter],
    ) -> (Vec<Group>, Vec<Emitter>, Vec<u32>) {
        let none = (Vec::new(), Vec::new(), Vec::new());
        // Start with one cluster per emissive material (each USD light has its own).
        let mut by_material: Vec<Option<usize>> = vec![None; materials.len()];
        let mut clusters: Vec<Vec<(usize, f32)>> = Vec::new();
        let mut previous = 0.;
        for entry in entries {
            let probability = (entry.cdf - previous).max(0.);
            previous = entry.cdf;
            let material = triangles[entry.triangle as usize].material;
            let cluster = *by_material[material].get_or_insert_with(|| {
                clusters.push(Vec::new());
                clusters.len() - 1
            });
            clusters[cluster].push((entry.triangle as usize, probability));
        }
        if clusters.is_empty() || clusters.len() > MAX_GROUPS {
            return none;
        }
        let bounds = |list: &[(usize, f32)]| {
            let mut low = [f32::INFINITY; 3];
            let mut high = [f32::NEG_INFINITY; 3];
            for (index, _) in list {
                for p in triangles[*index].positions {
                    for axis in 0..3 {
                        low[axis] = low[axis].min(p[axis]);
                        high[axis] = high[axis].max(p[axis]);
                    }
                }
            }
            (low, high)
        };
        let radius = |(low, high): (V3, V3)| dot(sub(high, low), sub(high, low)).sqrt() * 0.5;
        // Split spatially spread emissive materials (strings of bulbs, stickers
        // across several walls) until clusters are compact relative to all emitters.
        let threshold = radius(bounds(&clusters.concat())) * 0.02;
        while clusters.len() < MAX_GROUPS {
            let Some((widest, extent)) = clusters
                .iter()
                .enumerate()
                .filter(|(_, list)| list.len() > 1)
                .map(|(index, list)| (index, bounds(list)))
                .max_by(|a, b| radius(a.1).total_cmp(&radius(b.1)))
            else {
                break;
            };
            if radius(extent) <= threshold {
                break;
            }
            let size = sub(extent.1, extent.0);
            let axis = (0..3).max_by(|a, b| size[*a].total_cmp(&size[*b])).unwrap();
            let mut list = std::mem::take(&mut clusters[widest]);
            let centroid = |index: usize| {
                let p = triangles[index].positions;
                p[0][axis] + p[1][axis] + p[2][axis]
            };
            list.sort_by(|a, b| centroid(a.0).total_cmp(&centroid(b.0)));
            let upper = list.split_off(list.len() / 2);
            clusters[widest] = list;
            clusters.push(upper);
        }
        let mut triangle_groups = vec![u32::MAX; triangles.len()];
        let mut groups = Vec::with_capacity(clusters.len());
        let mut group_entries = Vec::with_capacity(entries.len());
        for list in clusters {
            let power: f32 = list.iter().map(|(_, p)| *p).sum();
            if power <= 0. {
                return none;
            }
            let (low, high) = bounds(&list);
            let center = mul(add(low, high), 0.5);
            let first = triangles[list[0].0].positions;
            let normal = unit(cross(sub(first[1], first[0]), sub(first[2], first[0])));
            // A one-sided planar light emits only into the half-space it faces.
            let one_sided = list.iter().all(|(index, _)| {
                materials[triangles[*index].material]["beaverAnalyticLight"]
                    .as_bool()
                    .unwrap_or(false)
            });
            let planar = one_sided
                && list.iter().all(|(index, _)| {
                    let t = &triangles[*index];
                    let n = unit(cross(
                        sub(t.positions[1], t.positions[0]),
                        sub(t.positions[2], t.positions[0]),
                    ));
                    dot(normal, n) > 0.9999
                        && t.positions.iter().all(|p| {
                            dot(normal, sub(*p, center)).abs() <= 1e-4 * (1. + radius((low, high)))
                        })
                });
            let start = group_entries.len() as u32;
            let mut cumulative = 0.;
            for (index, probability) in &list {
                cumulative += probability / power;
                triangle_groups[*index] = groups.len() as u32;
                group_entries.push(Emitter {
                    triangle: *index as u32,
                    cdf: cumulative,
                    area_pdf: 0.,
                    padding: 0.,
                });
            }
            if let Some(last) = group_entries.last_mut() {
                last.cdf = 1.;
            }
            groups.push(Group {
                center,
                radius: radius((low, high)),
                power,
                normal: if planar { normal } else { [0.; 3] },
                first: start,
                count: list.len() as u32,
            });
        }
        (groups, group_entries, triangle_groups)
    }

    fn importance(group: &Group, position: V3) -> f32 {
        let offset = sub(position, group.center);
        if dot(group.normal, group.normal) > 0.5 && dot(group.normal, offset) <= 0. {
            return 0.;
        }
        group.power
            / dot(offset, offset)
                .max(group.radius * group.radius)
                .max(1e-12)
    }

    /// Probability of choosing a group for a point, mixing a spatial estimate
    /// of each group's contribution with its global power.
    pub fn group_probability(&self, position: V3, group: usize) -> f32 {
        let total: f32 = self
            .groups
            .iter()
            .map(|g| Self::importance(g, position))
            .sum();
        let spatial = if total > 0. && total.is_finite() {
            Self::importance(&self.groups[group], position) / total
        } else {
            self.groups[group].power
        };
        (1. - GLOBAL_SHARE) * spatial + GLOBAL_SHARE * self.groups[group].power
    }

    /// Chooses an emissive triangle for a shading point. Returns the entry,
    /// with `area_pdf` already scaled by the probability of its group.
    pub fn sample(&self, position: V3, u: f32, v: f32) -> Option<Emitter> {
        if self.groups.is_empty() {
            return self.select(u).copied();
        }
        let mut weights = [0_f32; MAX_GROUPS];
        let mut total = 0.;
        for (index, group) in self.groups.iter().enumerate() {
            weights[index] = Self::importance(group, position);
            total += weights[index];
        }
        let spatial = total > 0. && total.is_finite();
        let mut cumulative = 0.;
        let mut chosen = self.groups.len() - 1;
        let mut probability = 0.;
        for (index, group) in self.groups.iter().enumerate() {
            let share = if spatial {
                weights[index] / total
            } else {
                group.power
            };
            probability = (1. - GLOBAL_SHARE) * share + GLOBAL_SHARE * group.power;
            cumulative += probability;
            if u < cumulative {
                chosen = index;
                break;
            }
        }
        if chosen == self.groups.len() - 1 {
            probability = self.group_probability(position, chosen);
        }
        let group = &self.groups[chosen];
        let entries =
            &self.group_entries[group.first as usize..(group.first + group.count) as usize];
        let entry = entries[entries
            .partition_point(|e| e.cdf <= v)
            .min(entries.len() - 1)];
        Some(Emitter {
            area_pdf: entry.area_pdf * probability,
            ..entry
        })
    }

    /// Area PDF of a triangle under `sample` from `position`, for MIS.
    pub fn area_pdf_from(&self, triangle: usize, position: V3) -> f32 {
        let global = self.area_pdfs[triangle];
        if global <= 0. || self.groups.is_empty() {
            return global;
        }
        let group = self.triangle_groups[triangle] as usize;
        global / self.groups[group].power * self.group_probability(position, group)
    }
    pub fn select(&self, u: f32) -> Option<&Emitter> {
        if self.entries.is_empty() {
            None
        } else {
            Some(
                &self.entries[self
                    .entries
                    .partition_point(|e| e.cdf <= u)
                    .min(self.entries.len() - 1)],
            )
        }
    }
}
#[cfg(test)]
pub(crate) fn test_scene() -> Document {
    let mut doc = Document::sphere();
    doc.triangles.clear();
    doc.materials = vec![
        material("receiver", [0.8; 3], 0., 1.),
        material("light", [0.; 3], 0., 1.),
    ];
    doc.materials[0]["inputs"]["specular_weight"] = serde_json::json!({"value":[0,0,0]});
    doc.materials[1]["inputs"]["emission_color"] = serde_json::json!({"value":[1,0.5,0.1]});
    doc.materials[1]["inputs"]["emission_luminance"] = serde_json::json!({"value":[30,30,30]});
    // This open triangle is intentionally a two-sided panel, not a closed solid.
    set_input(&mut doc.materials[1], "geometry_thin_walled", [1.; 3]);
    for (positions, material) in [
        ([[-2., -2., 0.], [2., -2., 0.], [-2., 2., 0.]], 0),
        ([[2., -2., 0.], [2., 2., 0.], [-2., 2., 0.]], 0),
        ([[0.6, 0.8, 1.], [0.8, 0.8, 1.], [0.6, 1., 1.]], 1),
    ] {
        doc.triangles.push(Triangle {
            positions,
            normals: [[0., 0., 1.]; 3],
            uv: [[0.; 2]; 3],
            colors: None,
            uv1: None,
            material,
        });
    }
    doc
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn area_pdf_integrates_to_one_and_zero_emission_is_excluded() {
        let mut doc = Document::sphere();
        doc.triangles.truncate(3);
        doc.triangles[0].positions = [[0., 0., 0.], [2., 0., 0.], [0., 1., 0.]];
        doc.triangles[1].positions = [[0., 0., 1.], [4., 0., 1.], [0., 1., 1.]];
        doc.materials[0]["inputs"]["emission_luminance"] = serde_json::json!({"value":[2,2,2]});
        doc.materials.push(material("dark", [1.; 3], 0., 0.5));
        doc.triangles[2].material = 1;
        let assets = SceneAssets::new(&doc);
        let d = Distribution::new(
            &doc.triangles,
            &doc.materials,
            &assets,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(d.entries.len(), 2);
        assert!((d.area_pdfs[0] - 1. / 3.).abs() < 1e-6);
        assert!((d.area_pdfs[1] - 1. / 3.).abs() < 1e-6);
        assert_eq!(d.area_pdfs[2], 0.);
        assert_eq!(d.select(0.).unwrap().triangle, 0);
        assert_eq!(d.select(0.9).unwrap().triangle, 1);
        assert!(
            Distribution::new(
                &doc.triangles,
                &doc.materials,
                &assets,
                &AtomicBool::new(true)
            )
            .is_none()
        );
    }

    #[test]
    fn spatial_groups_match_sampled_and_evaluated_pdfs_and_integrate_to_one() {
        let mut doc = Document::sphere();
        doc.triangles.truncate(4);
        // Two distant lights of one material are split into compact groups;
        // a one-sided analytic light has its own group.
        let layout = [
            [[0., 0., 0.], [0.1, 0., 0.], [0., 0.1, 0.]],
            [[5., 0., 0.], [5.1, 0., 0.], [5., 0.1, 0.]],
            [[0., 2., 0.], [0., 2., 1.], [1., 2., 0.]],
            [[0., -2., 0.], [1., -2., 0.], [0., -2., 1.]],
        ];
        for (triangle, positions) in doc.triangles.iter_mut().zip(layout) {
            triangle.positions = positions;
            triangle.material = 0;
        }
        doc.materials[0]["inputs"]["emission_luminance"] = serde_json::json!({"value":[2,2,2]});
        let mut light = material("light", [0.; 3], 0., 1.);
        light["beaverAnalyticLight"] = serde_json::json!(true);
        light["inputs"]["emission_luminance"] = serde_json::json!({"value":[40,40,40]});
        doc.materials.push(light);
        doc.triangles[2].material = 1;
        doc.materials.push(material("dark", [1.; 3], 0., 0.5));
        doc.triangles[3].material = 2;
        let assets = SceneAssets::new(&doc);
        let d = Distribution::new(
            &doc.triangles,
            &doc.materials,
            &assets,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(d.groups.len(), 3, "{:?}", d.groups);
        let area = |t: &Triangle| {
            let n = cross(
                sub(t.positions[1], t.positions[0]),
                sub(t.positions[2], t.positions[0]),
            );
            dot(n, n).sqrt() * 0.5
        };
        for position in [
            [0.05, 0.03, 0.2],
            [5.0, 0.5, 0.],
            [0.3, 3., 0.3],
            [0.3, 1., 0.3],
        ] {
            let total: f32 = (0..3)
                .map(|t| d.area_pdf_from(t, position) * area(&doc.triangles[t]))
                .sum();
            assert!((total - 1.).abs() < 1e-4, "{position:?}: {total}");
            for u in [0.01, 0.3, 0.6, 0.99] {
                let e = d.sample(position, u, 0.5).unwrap();
                let expected = d.area_pdf_from(e.triangle as usize, position);
                assert!((e.area_pdf - expected).abs() <= 1e-5 * expected, "{u}");
            }
        }
        // Points near a light sample it more often than distant ones do.
        let near = d.area_pdf_from(0, [0.05, 0.03, 0.2]) * area(&doc.triangles[0]);
        let far = d.area_pdf_from(0, [5.0, 0.5, 0.]) * area(&doc.triangles[0]);
        assert!(near > 4. * far, "{near} {far}");
    }
}
