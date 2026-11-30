//! Repeatable headless geometry benchmark, separate from the editor session.
use crate::{
    assets::SceneAssets,
    document::*,
    pathtrace::{Film, TraceScene},
    viewport::{self, Camera, RenderOptions},
};
use serde_json::json;
use std::{hint::black_box, sync::atomic::AtomicBool, time::Instant};

pub fn run(target: usize) -> Result<(), String> {
    run_inner(target, false)
}

pub fn raster(target: usize) -> Result<(), String> {
    run_inner(target, true)
}

fn run_inner(target: usize, raster_only: bool) -> Result<(), String> {
    if !(100..=10_000_000).contains(&target) {
        return Err("Benchmark count must be 100–10,000,000 triangles".into());
    }
    let start = Instant::now();
    // A closed torus with unique vertex data and no textures. Increased tessellation
    // preserves screen coverage, isolating geometry cost from fragment overdraw.
    let rings = ((target as f64 / 2.).sqrt().floor() as usize).max(3);
    let sides = (target / (rings * 2)).max(3);
    let point = |r: usize, s: usize| {
        let u = r as f32 / rings as f32 * std::f32::consts::TAU;
        let v = s as f32 / sides as f32 * std::f32::consts::TAU;
        let normal = [u.cos() * v.cos(), v.sin(), u.sin() * v.cos()];
        (
            [
                (1. + 0.35 * v.cos()) * u.cos(),
                0.35 * v.sin(),
                (1. + 0.35 * v.cos()) * u.sin(),
            ],
            normal,
            [r as f32 / rings as f32, s as f32 / sides as f32],
        )
    };
    let mut triangles = Vec::with_capacity(rings * sides * 2);
    for r in 0..rings {
        for s in 0..sides {
            for corners in [
                [(r, s), (r + 1, s), (r + 1, s + 1)],
                [(r, s), (r + 1, s + 1), (r, s + 1)],
            ] {
                let values = corners.map(|(r, s)| point(r, s));
                triangles.push(Triangle {
                    positions: values.map(|v| v.0),
                    normals: values.map(|v| v.1),
                    uv: values.map(|v| v.2),
                    colors: None,
                    uv1: None,
                    material: 0,
                });
            }
        }
    }
    let mut doc = Document {
        framing_bounds: None,
        appended_models: Vec::new(),
        format_version: 1,
        name: "Benchmark torus".into(),
        materials: vec![material("Clay", [0.5, 0.3, 0.15], 0., 0.5)],
        triangles,
        environment: None,
        usd: None,
        animations: Vec::new(),
        turntable: None,
        usd_source: None,
        rebuilt: Vec::new(),
    };
    doc.validate()?;
    let generation_ms = start.elapsed().as_secs_f64() * 1000.;
    if raster_only {
        // Match the map-heavy cost of imported assets without external files.
        let checker = crate::assets::checker_input()?;
        for key in [
            "base_color",
            "base_metalness",
            "specular_roughness",
            "geometry_normal",
            "geometry_opacity",
        ] {
            doc.materials[0]["inputs"][key] = checker.clone();
        }
    }
    let assets = SceneAssets::new(&doc);
    let options = RenderOptions {
        shader: Default::default(),
        style_strength: 1.,
        painted_cinema: Default::default(),
        ortho: false,
        wire: false,
        exposure: 0.,
        gamma: 1.,
        saturation: 1.,
        white_balance: [1.; 3],
        highlight_compression: 0.,
        post_process: Default::default(),
        camera_optics: Default::default(),
        render_layer: None,
        camera_response: Default::default(),
        vignette: 0.,
        dither: false,
        key: 1.,
        fill: 0.35,
        ambient: 1.,
        light_angle: 0.8,
        background: [0.05; 3],
        transparent: false,
        focal: 50.,
        environment_rotation: 0.,
        environment_axes: crate::viewport::IDENTITY_AXES,
        environment_background: false,
        environment_reflections: true,
        environment_tint: [1.; 3],
        atmosphere: 0.,
        glass_softness: 0.,
        transport: Default::default(),
        studio_directions: None,
        studio_colors: [[1.; 3]; 3],
        rim: 0.,
        lens: None,
        ground: None,
        shadow_softness: 0.,
        reinhard: false,
        display_transform: None,
        display_lut: None,
        lut_strength: 1.,
    };
    let mut camera = Camera::default();
    let mut frames = Vec::new();
    for i in 0..5 {
        camera.yaw = 0.55 + i as f32 * 0.05;
        let start = Instant::now();
        black_box(viewport::render(&doc, &camera, 800, 600, &options, &assets));
        frames.push(start.elapsed().as_secs_f64() * 1000.);
    }
    frames.sort_by(f64::total_cmp);
    if raster_only {
        let mut timings = Vec::new();
        for size in [[800, 600], [400, 300]] {
            let mut fast = Vec::new();
            for i in 0..5 {
                camera.yaw = 0.55 + i as f32 * 0.05;
                let start = Instant::now();
                black_box(viewport::navigation::render(
                    &doc, &camera, size[0], size[1], &options, &assets,
                ));
                fast.push(start.elapsed().as_secs_f64() * 1000.);
            }
            fast.sort_by(f64::total_cmp);
            timings.push(json!({"size":size,"medianMs":fast[2],"worstMs":fast[4],"medianFps":1000./fast[2],"speedup":frames[2]/fast[2]}));
        }
        println!(
            "{}",
            json!({"triangles":doc.triangles.len(),"textureBindings":5,"legacySize":[800,600],"legacyMedianMs":frames[2],"legacyWorstMs":frames[4],"navigation":timings})
        );
        return Ok(());
    }
    let cancel = AtomicBool::new(false);
    let start = Instant::now();
    let scene = TraceScene::new(&doc, assets, &cancel).ok_or("Scene preparation cancelled")?;
    let prepare_ms = start.elapsed().as_secs_f64() * 1000.;
    let mut film = Film::new(256, 256);
    let start = Instant::now();
    if !film.add_sample(&scene, &camera, &options, 4, &cancel) {
        return Err("Sample cancelled".into());
    }
    let sample_ms = start.elapsed().as_secs_f64() * 1000.;
    black_box(film.image(&options));
    println!(
        "{}",
        json!({"requestedTriangles":target,"triangles":doc.triangles.len(),"geometryMiB":(doc.triangles.capacity()*std::mem::size_of::<Triangle>()) as f64/1048576.,"generationMs":generation_ms,"rasterSize":[800,600],"rasterMedianMs":frames[2],"rasterWorstMs":frames[4],"rasterMedianFps":1000./frames[2],"cpuScenePrepareMs":prepare_ms,"cpuSampleSize":[256,256],"cpuOneSampleFourBouncesMs":sample_ms,"textureCount":0,"materialCount":1,"build":"release"})
    );
    Ok(())
}

/// Run the same progressive SDK import as the editor without creating a window.
pub fn usd(path: std::path::PathBuf) -> Result<(), String> {
    let started = Instant::now();
    let job = crate::usd::Job::start(path.clone(), serde_json::json!({}));
    let mut count = 0;
    let mut geometry_ms = None;
    loop {
        if let Some(preview) = job.take_preview() {
            count = preview.doc.triangles.len();
            geometry_ms = Some(started.elapsed().as_secs_f64() * 1000.);
        }
        if let Some(result) = job.take() {
            let scene = result?;
            if let Some(preview) = job.take_preview() {
                count = preview.doc.triangles.len();
                geometry_ms = Some(started.elapsed().as_secs_f64() * 1000.);
            }
            println!(
                "{}",
                json!({"source":path,"triangles":count,"materials":scene.doc.materials.len(),"observedGeometryMs":geometry_ms,"observedReadyMs":started.elapsed().as_secs_f64()*1000.,"timings":scene.doc.usd.as_ref().map(|v|&v["timings"]),"assetWarnings":scene.assets.warnings})
            );
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
