//! Lay out new UVs for a polygon mesh: cut it into charts (see
//! [`super::charts`]), flatten them and pack them into the unit square (see
//! [`super::pack`]). Each material gets a square of its own unless asked to
//! share one, as Painter's Texture Sets do.

use super::{
    charts::{self, Chart, Topology},
    pack::{self, Island},
};
use crate::rebuilt::Mesh;
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) struct Params {
    /// Largest angle in degrees between a face and its chart's average direction.
    pub(crate) chart_angle: f32,
    /// Cut along edges whose faces meet at more than this many degrees.
    pub(crate) sharp_angle: Option<f32>,
    /// Cut where the model's current UVs already have a seam.
    pub(crate) keep_seams: bool,
    /// Pack each material into its own square.
    pub(crate) per_material: bool,
    /// Texture size in pixels that the padding is measured at.
    pub(crate) resolution: u32,
    /// Pixels between charts.
    pub(crate) padding: u32,
}

#[derive(Debug)]
pub(crate) enum Failure {
    Cancelled,
    Invalid(String),
}

pub(crate) struct Control<'a> {
    pub(crate) cancel: &'a AtomicBool,
    pub(crate) progress: &'a (dyn Fn(f32, &str) + Sync),
}

impl Control<'_> {
    pub(crate) fn report(&self, fraction: f32, label: &str) {
        (self.progress)(fraction, label);
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub(crate) fn check(&self) -> Result<(), Failure> {
        if self.cancelled() {
            Err(Failure::Cancelled)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
impl<'a> Control<'a> {
    pub(crate) fn quiet(cancel: &'a AtomicBool) -> Self {
        fn silent(_: f32, _: &str) {}
        Self {
            cancel,
            progress: &silent,
        }
    }
}

pub(crate) struct Unwrapped {
    /// The new UV at each polygon corner, four per polygon.
    pub(crate) uvs: Vec<[[f32; 2]; 4]>,
    pub(crate) charts: usize,
    /// Share of the UV square the charts cover, averaged over the squares.
    pub(crate) coverage: f32,
    /// Area-weighted average of how much charts stretch the surface; 1 is none.
    pub(crate) stretch: f32,
    /// Pixels kept between charts at the chosen texture size.
    pub(crate) padding: u32,
}

pub(crate) fn unwrap(
    mesh: &Mesh,
    params: &Params,
    control: &Control,
) -> Result<Unwrapped, Failure> {
    if mesh.polygons.is_empty() {
        return Err(Failure::Invalid("The model has no polygons.".into()));
    }
    control.report(0.02, "Reading the surface");
    let topo = Topology::new(mesh, params);
    if topo.degenerate.iter().all(|&d| d) {
        return Err(Failure::Invalid("The model's faces have no area.".into()));
    }
    let found = charts::segment(&topo, params, control)?;
    control.report(0.8, "Packing charts");
    let mut squares: BTreeMap<usize, Vec<Chart>> = BTreeMap::new();
    for chart in found {
        let material = mesh.polygons[chart.polys[0] as usize].material;
        squares
            .entry(if params.per_material { material } else { 0 })
            .or_default()
            .push(chart);
    }
    let mut charts = Vec::new();
    let mut placed: Vec<Vec<[f64; 2]>> = Vec::new();
    let (mut coverage, mut padding) = (0., params.padding);
    let count = squares.len();
    for (done, members) in squares.into_values().enumerate() {
        // At the scale charts usually pack at, a chart longer than this would
        // not fit across the square, and would shrink every other chart.
        let area: f64 = members.iter().map(|c| c.flat.area).sum();
        let longest = 0.85 * (area / 0.7).sqrt();
        let members: Vec<Chart> = members
            .into_iter()
            .flat_map(|chart| charts::shorten(&topo, chart, longest))
            .collect();
        let mut islands: Vec<Island> = members
            .iter()
            .map(|chart| Island {
                points: chart.flat.uvs.clone(),
                triangles: chart.triangles.clone(),
                area: chart.flat.area,
            })
            .collect();
        let packed = pack::pack(&mut islands, params.resolution, params.padding, control)?;
        coverage += packed.coverage / count as f64;
        padding = padding.min(packed.padding);
        placed.extend(islands.into_iter().map(|island| island.points));
        charts.extend(members);
        control.report(
            0.8 + 0.18 * (done + 1) as f32 / count as f32,
            "Packing charts",
        );
    }
    let mut uvs = vec![[[0.; 2]; 4]; mesh.polygons.len()];
    // The UV a vertex took in some chart, for faces left out of charts.
    let mut anywhere: Vec<Option<[f32; 2]>> = vec![None; topo.points.len()];
    let mut local = vec![0_u32; topo.points.len()];
    let (mut weighted, mut area) = (0., 0.);
    for (chart, points) in charts.iter().zip(&placed) {
        for (index, &v) in chart.verts.iter().enumerate() {
            local[v as usize] = index as u32;
            let p = points[index];
            anywhere[v as usize] = Some([p[0] as f32, p[1] as f32]);
        }
        for &p in &chart.polys {
            let p = p as usize;
            for c in 0..topo.sides[p] as usize {
                let uv = points[local[topo.faces[p][c] as usize] as usize];
                uvs[p][c] = [uv[0] as f32, uv[1] as f32];
            }
        }
        weighted += chart.flat.stretch * chart.flat.area;
        area += chart.flat.area;
    }
    for p in (0..topo.len()).filter(|&p| topo.degenerate[p]) {
        for c in 0..topo.sides[p] as usize {
            uvs[p][c] = anywhere[topo.faces[p][c] as usize].unwrap_or_default();
        }
    }
    control.report(1., "Done");
    Ok(Unwrapped {
        uvs,
        charts: charts.len(),
        coverage: coverage as f32,
        stretch: if area > 0. {
            (weighted / area) as f32
        } else {
            1.
        },
        padding,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::document::Triangle;
    use crate::plugins::retopology::remesh::tests::{cube, torus, uv_sphere};

    pub(crate) fn params() -> Params {
        Params {
            chart_angle: 50.,
            sharp_angle: Some(60.),
            keep_seams: false,
            per_material: true,
            resolution: 1024,
            padding: 4,
        }
    }

    pub(crate) fn mesh_of(triangles: &[Triangle]) -> Mesh {
        crate::send::mesh::polygons(triangles)
    }

    pub(crate) fn run(mesh: &Mesh, params: &Params) -> Unwrapped {
        let cancel = AtomicBool::new(false);
        unwrap(mesh, params, &Control::quiet(&cancel)).unwrap_or_else(|f| panic!("{f:?}"))
    }

    /// Corner UVs of each polygon, as the triangles a renderer would draw.
    fn uv_triangles(mesh: &Mesh, result: &Unwrapped, material: usize) -> Vec<[[f64; 2]; 3]> {
        let mut out = Vec::new();
        for (polygon, uv) in mesh.polygons.iter().zip(&result.uvs) {
            if polygon.material != material {
                continue;
            }
            let uv = uv.map(|c| [f64::from(c[0]), f64::from(c[1])]);
            out.push([uv[0], uv[1], uv[2]]);
            if polygon.sides == 4 {
                out.push([uv[0], uv[2], uv[3]]);
            }
        }
        out
    }

    /// Whether any two UV triangles overlap, sampled on a fine grid.
    fn overlapping(triangles: &[[[f64; 2]; 3]], grid: usize) -> usize {
        use super::super::flatten::orient;
        let mut hits = vec![0_u8; grid * grid];
        let mut overlaps = 0;
        for t in triangles {
            let [a, b, c] = t.map(|p| [p[0] * grid as f64, p[1] * grid as f64]);
            let x0 = a[0].min(b[0]).min(c[0]).floor().max(0.) as usize;
            let x1 = (a[0].max(b[0]).max(c[0]).ceil() as usize).min(grid);
            let y0 = a[1].min(b[1]).min(c[1]).floor().max(0.) as usize;
            let y1 = (a[1].max(b[1]).max(c[1]).ceil() as usize).min(grid);
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = [x as f64 + 0.5, y as f64 + 0.5];
                    let (d1, d2, d3) = (orient(a, b, p), orient(b, c, p), orient(c, a, p));
                    // Strictly inside, so neighbours sharing an edge never count.
                    if (d1 > 1e-9 && d2 > 1e-9 && d3 > 1e-9)
                        || (d1 < -1e-9 && d2 < -1e-9 && d3 < -1e-9)
                    {
                        let cell = &mut hits[y * grid + x];
                        if *cell == 1 {
                            overlaps += 1;
                        }
                        *cell = cell.saturating_add(1);
                    }
                }
            }
        }
        overlaps
    }

    #[test]
    fn unwrapped_shapes_fill_the_square_without_overlaps() {
        for (name, triangles) in [
            ("cube", cube(6)),
            ("sphere", uv_sphere(32, 64, 1.)),
            ("torus", torus(1., 0.35, 64, 32)),
        ] {
            let mesh = mesh_of(&triangles);
            let result = run(&mesh, &params());
            let materials: std::collections::BTreeSet<usize> =
                mesh.polygons.iter().map(|p| p.material).collect();
            for &material in &materials {
                let uv = uv_triangles(&mesh, &result, material);
                assert!(
                    uv.iter()
                        .flatten()
                        .flatten()
                        .all(|v| (0. ..=1.).contains(v)),
                    "{name}: UVs outside the square"
                );
                assert_eq!(overlapping(&uv, 1024), 0, "{name}: overlapping charts");
            }
            assert!(result.stretch < 1.1, "{name}: stretch {}", result.stretch);
            assert!(
                result.coverage > 0.45,
                "{name}: coverage {}",
                result.coverage
            );
            assert_eq!(result.padding, 4);
            eprintln!(
                "{name}: {} charts, coverage {:.2}, stretch {:.3}",
                result.charts, result.coverage, result.stretch
            );
        }
    }

    #[test]
    fn one_shared_square_holds_every_material() {
        let mesh = mesh_of(&cube(3));
        let shared = Params {
            per_material: false,
            ..params()
        };
        let result = run(&mesh, &shared);
        let all: Vec<[[f64; 2]; 3]> = (0..3)
            .flat_map(|m| uv_triangles(&mesh, &result, m))
            .collect();
        assert_eq!(overlapping(&all, 1024), 0);
        assert_eq!(result.charts, 6);
        // Six equal squares fill two thirds of one square; two fill half.
        assert!(result.coverage > 0.6, "{}", result.coverage);
        let separate = run(&mesh, &params());
        assert!(separate.coverage > 0.45, "{}", separate.coverage);
    }

    /// Draw each test shape's layout to PNGs in `BEAVER_UV_DUMP`, for tuning.
    #[test]
    #[ignore = "writes images for inspection"]
    fn dump_layouts() {
        let Some(folder) = std::env::var_os("BEAVER_UV_DUMP") else {
            return;
        };
        let folder = std::path::PathBuf::from(folder);
        let robot = crate::usd::import_request(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../TestAssets/StudioRobot/StudioRobot.usdc"),
            None,
            &serde_json::json!({}),
            &AtomicBool::new(false),
            &std::sync::Mutex::new(String::new()),
        )
        .unwrap()
        .doc
        .triangles;
        for (name, triangles) in [
            ("cube", cube(6)),
            ("sphere", uv_sphere(32, 64, 1.)),
            ("torus", torus(1., 0.35, 64, 32)),
            ("robot", robot),
        ] {
            let mesh = mesh_of(&triangles);
            let started = std::time::Instant::now();
            let result = run(&mesh, &params());
            eprintln!(
                "{name}: {} polygons in {:.2} s",
                mesh.polygons.len(),
                started.elapsed().as_secs_f32()
            );
            let size = 512;
            let mut image = image::RgbImage::new(size, size);
            let mut counts = std::collections::HashMap::new();
            for polygon in &mesh.polygons {
                *counts.entry(polygon.material).or_insert(0) += 1;
            }
            let busiest = counts.into_iter().max_by_key(|&(_, n)| n).unwrap().0;
            for (index, (polygon, uv)) in mesh.polygons.iter().zip(&result.uvs).enumerate() {
                if polygon.material != busiest {
                    continue;
                }
                let shade = 80 + (index * 37 % 160) as u8;
                let corners = &uv[..polygon.sides as usize];
                for tri in [[0, 1, 2], [0, 2, 3]].iter().take(corners.len() - 2) {
                    let [a, b, c] = tri.map(|i| {
                        [
                            corners[i][0] as f64 * size as f64,
                            corners[i][1] as f64 * size as f64,
                        ]
                    });
                    let lo = |i: usize| a[i].min(b[i]).min(c[i]).floor().max(0.) as u32;
                    let hi = |i: usize| (a[i].max(b[i]).max(c[i]).ceil() as u32).min(size);
                    for y in lo(1)..hi(1) {
                        for x in lo(0)..hi(0) {
                            let p = [x as f64 + 0.5, y as f64 + 0.5];
                            use super::super::flatten::orient;
                            let (d1, d2, d3) = (orient(a, b, p), orient(b, c, p), orient(c, a, p));
                            if (d1 >= 0. && d2 >= 0. && d3 >= 0.)
                                || (d1 <= 0. && d2 <= 0. && d3 <= 0.)
                            {
                                image.put_pixel(
                                    x,
                                    size - 1 - y,
                                    image::Rgb([shade, shade / 2, 255 - shade]),
                                );
                            }
                        }
                    }
                }
            }
            image.save(folder.join(format!("{name}.png"))).unwrap();
            eprintln!(
                "{name}: {} charts, coverage {:.2}, stretch {:.3}",
                result.charts, result.coverage, result.stretch
            );
        }
    }

    #[test]
    fn cancelling_stops_unwrapping() {
        let mesh = mesh_of(&uv_sphere(16, 32, 1.));
        let cancel = AtomicBool::new(true);
        assert!(matches!(
            unwrap(&mesh, &params(), &Control::quiet(&cancel)),
            Err(Failure::Cancelled)
        ));
    }
}
