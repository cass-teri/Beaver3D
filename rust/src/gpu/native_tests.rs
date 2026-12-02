//! Desktop GPU tests are explicit so headless CI still validates WGSL and packing.
use super::*;
use crate::render_job::{Outcome, RenderJob, Request};
use std::{path::Path, sync::Arc, time::Instant};
fn device(limits: wgpu::Limits) -> GpuContext {
    let instance = wgpu::Instance::new(&instance_descriptor());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("A desktop compute adapter is required");
    let info = adapter.get_info();
    println!("GPU regression adapter: {:?} / {}", info.backend, info.name);
    let limits = if ray_queries(&adapter) {
        limits.using_acceleration_structure_values(adapter.limits())
    } else {
        limits
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: limits,
        ..device_descriptor(&adapter, "Beaver GPU regression")
    }))
    .unwrap();
    GpuContext::new(device, queue, info)
}

#[test]
#[ignore = "Requires a native compute GPU; compiles pipelines without dispatching or rendering"]
fn native_openpbr_pipelines_compile_without_rendering() {
    let context = device(wgpu::Limits::default());
    let start = Instant::now();
    let hardware = context.hardware.load(Ordering::Relaxed);
    let (_, layout) = context.pipeline(hardware).expect("OpenPBR path pipeline");
    println!(
        "OpenPBR path pipeline (hardware traversal: {hardware}) compiled in {:.2}s",
        start.elapsed().as_secs_f64()
    );
    context
        .photon_pipeline(hardware, &layout)
        .expect("OpenPBR photon pipeline");
    context
        .resolve_pipeline(hardware, &layout)
        .expect("GPU film resolve pipeline");
    context
        .adaptive_pipeline(hardware, &layout)
        .expect("GPU adaptive convergence pipeline");
    println!(
        "OpenPBR and film pipelines compiled in {:.2}s; no dispatches",
        start.elapsed().as_secs_f64()
    );
}
/// Cached DXIL is only interchangeable with wgpu's own compilation when it comes
/// from identical HLSL, including every register binding. wgpu logs the HLSL it
/// writes; compare that with the cache's for the two small film shaders, which
/// share the trace bind group.
#[test]
#[cfg(target_os = "windows")]
#[ignore = "Requires a native DX12 GPU"]
fn native_cached_dxil_uses_the_hlsl_wgpu_generates() {
    struct Capture(Mutex<Vec<String>>);
    impl log::Log for Capture {
        fn enabled(&self, metadata: &log::Metadata) -> bool {
            metadata.level() <= log::Level::Info
        }
        fn log(&self, record: &log::Record) {
            let message = record.args().to_string();
            if message.starts_with("Naga generated shader") {
                self.0.lock().unwrap().push(message);
            }
        }
        fn flush(&self) {}
    }
    static CAPTURE: Capture = Capture(Mutex::new(Vec::new()));
    log::set_logger(&CAPTURE).expect("No other logger in the test process");
    log::set_max_level(log::LevelFilter::Info);
    let context = device(wgpu::Limits::default());
    let shader_model =
        shader_cache::shader_model(&context.device).expect("DX12 device with DXIL support");
    let layout = context
        .device
        .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &TRACE_BINDINGS,
        });
    for shader in [&RESOLVE, &ADAPTIVE] {
        context
            .check(|| {
                let module = context
                    .device
                    .create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some(shader.label),
                        source: wgpu::ShaderSource::Wgsl(shader.source.into()),
                    });
                let pipeline_layout =
                    context
                        .device
                        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                            label: None,
                            bind_group_layouts: &[&layout],
                            push_constant_ranges: &[],
                        });
                context
                    .device
                    .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: None,
                        layout: Some(&pipeline_layout),
                        module: &module,
                        entry_point: Some(shader.entry),
                        compilation_options: Default::default(),
                        cache: None,
                    })
            })
            .unwrap();
        let (expected, entry, _) = shader_cache::hlsl(shader, shader_model).unwrap();
        let prefix = format!("Naga generated shader for {entry:?}");
        let logged = CAPTURE
            .0
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|message| message.starts_with(&prefix))
            .cloned()
            .expect("wgpu logged its generated HLSL");
        assert_eq!(
            logged.split_once('\n').unwrap().1,
            expected,
            "{}",
            shader.label
        );
        assert!(
            shader_cache::load(
                &context.device,
                shader,
                &ShaderBuild::start(shader.label, ShaderPhase::Loading),
            )
            .unwrap()
            .is_some()
        );
    }
}
/// Light a request evenly from every direction with a uniform environment.
fn uniform_sky(req: &mut Request) {
    req.assets.environment = Some(Arc::new(crate::assets::Environment::uniform([0.22; 3])));
}
fn request(document: Document) -> Request {
    let assets = SceneAssets::new(&document);
    Request {
        pause: None,
        sampling: Default::default(),
        adaptive: None,
        gpu: None,
        denoise: crate::denoise::Settings::off(),
        document,
        assets,
        camera: Camera {
            yaw: 0.,
            pitch: 0.,
            ..Default::default()
        },
        options: RenderOptions {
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
            key: 0.,
            fill: 0.,
            ambient: 0.,
            light_angle: 0.8,
            background: [0.055, 0.065, 0.08],
            transparent: true,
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
        },
        size: [32, 32],
        region: None,
        samples: 4,
        bounces: 2,
        full_render: false,
        caustics: None,
        direct_lighting: None,
        pmc: None,
        info: None,
    }
}
fn cpu(request: &Request) -> ColorImage {
    let cancel = AtomicBool::new(false);
    let scene = crate::render_job::prepare_scene(request, &cancel)
        .unwrap()
        .unwrap();
    let mut film = Film::new(request.size[0], request.size[1]);
    for _ in 0..request.samples {
        assert!(film.add_sample(
            &scene,
            &request.camera,
            &request.options,
            request.bounces,
            &cancel
        ));
    }
    if request.denoise.active() {
        let guides = scene
            .guide_tile(
                &request.camera,
                &request.options,
                request.size,
                denoise::Rect::full(request.size),
                &cancel,
            )
            .unwrap();
        denoise::reconstruct(&film, &guides, &request.options, request.denoise, &cancel).unwrap()
    } else {
        film.image(&request.options)
    }
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_free_flight_camera_offset_matches_cpu() {
    let context = device(wgpu::Limits::default());
    let mut req = request(Document::sphere());
    req.size = [32, 32];
    req.samples = 32;
    req.options.key = 0.;
    req.options.fill = 0.;
    req.options.ambient = 0.;
    req.options.transparent = true;
    set_input(
        &mut req.document.materials[0],
        "emission_color",
        [1., 0.2, 0.1],
    );
    set_input(
        &mut req.document.materials[0],
        "emission_luminance",
        [1.; 3],
    );
    for ortho in [false, true] {
        req.options.ortho = ortho;
        req.camera.target = [0.; 3];
        let baseline = cpu(&req);
        req.camera.target = [0.7, -0.4, 1.];
        let reference = cpu(&req);
        assert_ne!(baseline, reference, "Flight must change the rendered view");
        let actual = context
            .render(&req, &AtomicBool::new(false), |_, _| {})
            .unwrap()
            .unwrap();
        let error = reference
            .pixels
            .iter()
            .zip(&actual.pixels)
            .map(|(a, b)| {
                a.to_array()
                    .into_iter()
                    .zip(b.to_array())
                    .map(|(a, b)| a.abs_diff(b) as f32)
                    .sum::<f32>()
            })
            .sum::<f32>()
            / (4 * reference.pixels.len()) as f32;
        assert!(error < 3., "ortho={ortho}, CPU/GPU pixel error={error}");
    }
}
#[test]
#[ignore = "Requires a native compute GPU"]
fn native_device_selection_reuses_the_display_context() {
    let instance = wgpu::Instance::new(&instance_descriptor());
    let adapters = instance.enumerate_adapters(wgpu::Backends::PRIMARY);
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("A desktop compute adapter is required");
    let (device, queue) = pollster::block_on(
        adapter.request_device(&device_descriptor(&adapter, "Beaver GPU regression")),
    )
    .unwrap();

    let devices = RenderDevice::available(&adapter, &device, &queue, &adapters);
    let primary = devices.first().expect("Display adapter supports compute");
    assert_eq!(primary.context().unwrap().device, device);
    assert!(Arc::ptr_eq(
        &primary.context().unwrap(),
        &primary.context().unwrap()
    ));
    let info = adapter.get_info();
    if adapters
        .iter()
        .filter(|candidate| candidate.get_info() == info)
        .count()
        == 1
    {
        assert_eq!(
            devices
                .iter()
                .filter(|gpu| gpu.adapter.get_info() == info)
                .count(),
            1
        );
    }
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_progressive_camera_coverage_matches_cpu() {
    let context = device(wgpu::Limits::default());
    let doc = Document::obj(
        "v -1.05 -0.8 0\nv 0.95 -0.57 0\nv 0.32 0.97 0\nf 1 2 3",
        "coverage".into(),
    )
    .unwrap();
    let mut req = request(doc);
    req.size = [51, 43];
    req.samples = 16;
    req.sampling.parallel_samples = 3;
    req.options.transport.filter_width = 1.3;
    let cancel = AtomicBool::new(false);
    let rendered = context.render(&req, &cancel, |_, _| {}).unwrap().unwrap();
    let expected = cpu(&req);
    assert!(
        expected
            .pixels
            .iter()
            .any(|pixel| (1..255).contains(&pixel.a()))
    );
    for (a, b) in rendered.pixels.iter().zip(expected.pixels) {
        assert_eq!(a.a(), b.a());
    }
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_sampling_lanes_preserve_total_and_flush_partial_batches() {
    let context = device(wgpu::Limits::default());
    let mut req = request(Document::sphere());
    req.samples = 6;
    req.full_render = false;
    req.sampling.coherent_ratio = 0.5;
    req.sampling.static_noise = false;
    req.document.usd = Some(serde_json::json!({"time": 1.25}));
    let cancel = AtomicBool::new(false);
    let reference = context.render(&req, &cancel, |_, _| {}).unwrap().unwrap();

    req.sampling.parallel_samples = 3;
    req.sampling.flush_samples = 4;
    let mut progress = Vec::new();
    let parallel = context
        .render(&req, &cancel, |sample, image| {
            progress.push((sample, image.is_some()))
        })
        .unwrap()
        .unwrap();
    // Explicit flushes still govern when the tile is read; full-image copies
    // can be coalesced across tiles/devices. Completion always publishes.
    assert_eq!(progress, [(3, false), (4, true), (6, true)]);
    for (serial, parallel) in reference.pixels.iter().zip(&parallel.pixels) {
        for (a, b) in serial.to_array().into_iter().zip(parallel.to_array()) {
            assert!(a.abs_diff(b) <= 1, "{serial:?} differs from {parallel:?}");
        }
    }
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_cancelled_batches_are_settled_one_at_a_time_by_the_next_render() {
    let context = device(wgpu::Limits::default());
    let mut req = request(Document::sphere());
    req.samples = 12;
    // No reads until the final sample, so batches stay queued.
    req.sampling.flush_samples = 64;
    let reference = context
        .render(&req, &AtomicBool::new(false), |_, _| {})
        .unwrap()
        .unwrap();
    assert!(context.queued.lock().unwrap().is_empty());

    let cancel = AtomicBool::new(false);
    let cancelled = context
        .render(&req, &cancel, |sample, _| {
            if sample >= 3 {
                cancel.store(true, Ordering::Relaxed);
            }
        })
        .unwrap();
    assert!(cancelled.is_none());
    let left = context.queued.lock().unwrap().len();
    assert!((1..IN_FLIGHT).contains(&left), "{left} batches left queued");

    let next = context
        .render(&req, &AtomicBool::new(false), |_, _| {})
        .unwrap()
        .unwrap();
    assert!(context.queued.lock().unwrap().is_empty());
    assert_eq!(next.pixels, reference.pixels);
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_adaptive_gpu_keeps_counts_across_lanes_flushes_and_unaligned_regions() {
    let context = device(wgpu::Limits::default());
    let mut doc = Document::obj(
        "v -100 -100 0\nv 100 -100 0\nv 0 100 0\nf 1 2 3",
        "Constant emitter".into(),
    )
    .unwrap();
    doc.materials[0]["inputs"]["emission_color"] = serde_json::json!({"value":[0.7,0.3,0.1]});
    doc.materials[0]["inputs"]["emission_luminance"] = serde_json::json!({"value":[1.,1.,1.]});
    let mut req = request(doc);
    req.size = [35, 29];
    req.camera.distance = 0.1;
    req.options.ortho = true;
    req.full_render = true;
    req.samples = 37;
    req.sampling.parallel_samples = 4;
    req.sampling.flush_samples = 7;
    req.adaptive = Some(crate::pathtrace::adaptive::Settings {
        minimum: 5,
        group: 3,
        threshold: 0.0001,
        exposure: -2.,
    });
    let render = |req: &Request, edge| {
        let pixels = req.size.iter().product();
        let mut alpha = vec![0; pixels];
        let mut linear = vec![[0.; 4]; pixels];
        let image = context
            .render_tiled(
                req,
                &AtomicBool::new(false),
                edge,
                Some(&mut alpha),
                Some(&mut linear),
                |_, _| {},
            )
            .unwrap()
            .unwrap();
        (image, alpha, linear)
    };
    let whole = render(&req, 35);
    assert!(whole.1.iter().all(|&a| a == 255));
    assert!(whole.2.iter().all(|p| p[0] > 0. && p[3] == 1.));
    let region = Rect {
        x: 7,
        y: 5,
        width: 23,
        height: 19,
    };
    req.region = Some(region);
    let tiled = render(&req, 8);
    assert_eq!(region.crop_image(tiled.0), region.crop_image(whole.0));
    assert_eq!(
        region.crop(req.size, tiled.1),
        region.crop(req.size, whole.1)
    );
    assert_eq!(
        region.crop(req.size, tiled.2),
        region.crop(req.size, whole.2)
    );

    // The public job path must keep adaptive requests on a compatible GPU.
    req.gpu = Some(crate::render_job::RenderGpu::Context(Arc::new(context)));
    let job = RenderJob::start(req, None);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !job.finished() {
        assert!(Instant::now() < deadline, "Adaptive GPU job timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(job.outcome(), Some(Outcome::Complete));
    assert!(job.backend().starts_with("GPU /"), "{}", job.backend());
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_paged_geometry_and_texture_match_resident_samples() {
    let mut req = paging_request();
    let cancel = AtomicBool::new(false);
    let resident = device(wgpu::Limits::default())
        .render_tiled(&req, &cancel, 16, None, None, |_, _| {})
        .unwrap()
        .unwrap();
    let center = resident.pixels[16 * 32 + 16];
    assert!(center.r() > 0 && center.g() > 0 && center.a() == 255);

    // The shared OpenPBR LUT is already over 1 MiB. Fit it plus a small
    // working set, while keeping the combined scene too large to be resident.
    req.sampling.gpu_budget_mib = 2;
    let paged = device(wgpu::Limits {
        max_storage_buffer_binding_size: 2 * 1024 * 1024,
        ..wgpu::Limits::default()
    })
    .render_tiled(&req, &cancel, 16, None, None, |_, _| {})
    .unwrap()
    .unwrap();
    assert_eq!(paged, resident);
}

/// Without a set budget, renders fit the video memory the OS lets the process
/// use: paging with the software BVH, or reporting that nothing fits, instead of
/// letting the OS move a hardware-traced scene to system memory.
#[test]
#[ignore = "Requires a native compute GPU"]
fn native_automatic_budget_pages_within_free_video_memory() {
    let context = device(wgpu::Limits::default());
    #[cfg(target_os = "windows")]
    {
        let free = free_video_memory(&context.device).expect("DXGI reports free video memory");
        println!("Free video memory: {:.1} MiB", free as f64 / 1048576.);
        assert!((1..1 << 40).contains(&free));
    }
    let req = paging_request();
    let cancel = AtomicBool::new(false);
    let render = |free: Option<u64>| {
        *context.test_free_video_memory.lock().unwrap() = free;
        context
            .render_tiled(&req, &cancel, 16, None, None, |_, _| {})
            .map(Option::unwrap)
    };
    let resident = render(None).unwrap();
    // Leave a budget of 2 MiB, which the paging test shows fits the working set
    // but not the scene or its acceleration structure.
    assert_eq!(
        render(Some(2 * 1024 * 1024 * 10 / 9 + 10)).unwrap(),
        resident
    );
    let error = render(Some(64 * 1024)).unwrap_err();
    assert!(error.contains("of free video memory"), "{error}");
    assert_eq!(render(None).unwrap(), resident);
}

fn paging_request() -> Request {
    use base64::Engine;

    let mut doc = Document::obj(
        "v -16 -16 0\nv 16 -16 0\nv 0 16 0\nf 1 2 3",
        "Paged geometry".into(),
    )
    .unwrap();
    doc.triangles[0].uv = [[0.375, 0.5]; 3];
    let visible = doc.triangles[0].clone();
    for side in [-1., 1.] {
        for index in 0..2048 {
            let mut triangle = visible.clone();
            for p in &mut triangle.positions {
                p[0] = p[0] * 0.01 + side * (96. + index as f32 * 0.001);
                p[1] *= 0.01;
            }
            doc.triangles.push(triangle);
        }
    }
    let image = image::RgbaImage::from_fn(512, 512, |x, y| {
        image::Rgba([(x % 256) as u8, (y % 256) as u8, 51, 255])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    doc.materials[0]["inputs"]["base_color"] = serde_json::json!({
        "value":[1,1,1],
        "texture": {
            "data": base64::engine::general_purpose::STANDARD.encode(bytes.into_inner()),
            "filename": "paged.png", "colorSpace": "linear", "channel": 4
        }
    });

    let mut req = request(doc);
    uniform_sky(&mut req);
    req.camera.distance = 0.5;
    req.options.ambient = 1.;
    req.samples = 3;
    req.bounces = 1;
    req
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_gpu_buffer_budget_falls_back_to_cpu() {
    let context = Arc::new(device(wgpu::Limits::default()));
    let mut req = request(Document::sphere());
    req.size = [256, 256];
    req.samples = 1;
    req.sampling.chunk_edge = 256;
    req.sampling.gpu_budget_mib = 1;
    req.gpu = Some(crate::render_job::RenderGpu::Context(context));

    let job = RenderJob::start(req, None);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !job.finished() {
        assert!(Instant::now() < deadline, "Render timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(job.outcome(), Some(Outcome::Complete));
    let backend = job.backend();
    assert!(
        backend.starts_with("CPU fallback: GPU trace buffers need"),
        "{backend}"
    );
    assert!(backend.contains("budget: 1 MiB"), "{backend}");
    assert!(job.take_image().is_some());
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_environment_visibility() {
    let context = device(wgpu::Limits::default());
    let mut req = request(Document::sphere());
    uniform_sky(&mut req);
    req.options.ambient = 1.;
    req.options.environment_background = true;
    req.full_render = true;
    req.document.materials[0]["inputs"]["base_metalness"] = serde_json::json!({"value":[1.,1.,1.]});
    let mut alpha = vec![0; 32 * 32];
    let cancel = AtomicBool::new(false);
    let visible = context
        .render_with_output(&req, &cancel, Some(&mut alpha), None, |_, _| {})
        .unwrap()
        .unwrap();
    req.options.environment_reflections = false;
    let hidden = context.render(&req, &cancel, |_, _| {}).unwrap().unwrap();
    let center = 16 * 32 + 16;
    assert!(visible.pixels[center].r() > 10);
    assert_eq!(hidden.pixels[center], eframe::egui::Color32::BLACK);
    assert_eq!(hidden.pixels[0], visible.pixels[0]);
    assert!(visible.pixels[0].r() > 10);
    assert_eq!(alpha[0], 0);
    assert_eq!(alpha[center], 255);
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_environment_sun_beyond_half_range_matches_cpu() {
    // Half-float storage capped this sun at 65504, a third of its radiance.
    let context = device(wgpu::Limits::default());
    let mut req = request(Document::sphere());
    let mut sky = image::Rgb32FImage::from_pixel(64, 32, image::Rgb([0.01; 3]));
    // Behind the camera, just above the horizon.
    sky.put_pixel(48, 15, image::Rgb([200_000.; 3]));
    req.assets.environment = Some(Arc::new(crate::assets::Environment::linear(sky)));
    req.options.ambient = 0.001;
    req.samples = 16;
    let center = |image: &ColorImage| {
        (12..20)
            .flat_map(|y| (12..20).map(move |x| y * 32 + x))
            .map(|i| f32::from(image.pixels[i].r()))
            .sum::<f32>()
            / 64.
    };
    let reference = center(&cpu(&req));
    let rendered = center(
        &context
            .render(&req, &AtomicBool::new(false), |_, _| {})
            .unwrap()
            .unwrap(),
    );
    assert!(reference > 60., "CPU {reference}");
    assert!(
        (reference - rendered).abs() < 8.,
        "CPU {reference}, GPU {rendered}"
    );
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_photon_caustics_gather_on_enabled_materials() {
    let context = device(wgpu::Limits::default());
    let mut req = request(caustics::test_document());
    req.camera.pitch = 1.45;
    req.camera.distance = 3.;
    req.samples = 12;
    req.caustics = Some(caustics::Settings {
        radius: 0.08,
        count: 20_000,
        depth: 4,
        thickness: 0.1,
        guiding: 0.5,
        glass_softness: 0.,
    });
    let render_center = |req: &Request| {
        let image = context
            .render_tiled(req, &AtomicBool::new(false), 16, None, None, |_, _| {})
            .unwrap()
            .unwrap();
        (12..20)
            .flat_map(|y| (12..20).map(move |x| y * 32 + x))
            .map(|i| f32::from(image.pixels[i].r()))
            .sum::<f32>()
            / 64.
    };
    let enabled = render_center(&req);
    req.document.materials[0]["beaverPhotonCaustics"] = serde_json::json!(false);
    let disabled = render_center(&req);
    assert!(
        enabled > disabled + 15.,
        "enabled {enabled}, disabled {disabled}"
    );
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_subsurface_backlight_matches_cpu() {
    let context = device(wgpu::Limits::default());
    let mut req = request(crate::pathtrace::subsurface_test_document());
    req.options.key = 1.;
    req.options.studio_directions = Some([[0., 0., -1.], [0., 0., 1.], [0., 0., 1.]]);
    req.samples = 128;
    req.bounces = 32;
    let cpu = cpu(&req);
    let gpu = context
        .render(&req, &AtomicBool::new(false), |_, _| {})
        .unwrap()
        .unwrap();
    let mean = |image: &ColorImage, channel: usize| {
        let mut sum = 0.;
        for y in 12..20 {
            for x in 12..20 {
                let pixel = image.pixels[y * 32 + x].to_array();
                assert_eq!(pixel[3], 255);
                sum += f32::from(pixel[channel]) / 64.;
            }
        }
        sum
    };
    for channel in 0..3 {
        let a = mean(&cpu, channel);
        let b = mean(&gpu, channel);
        assert!((a - b).abs() < 10., "channel {channel}: CPU {a}, GPU {b}");
    }
    assert!(mean(&gpu, 0) > mean(&gpu, 2) + 20.);
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_glass_without_caustics_matches_cpu_and_does_not_sparkle() {
    // The small test emitter lights the floor through slightly rough glass.
    // Without glass caustics, translucent shadows carry that light and no
    // path reaches the emitter through the pane by chance.
    let mut doc = crate::emitters::test_scene();
    let mut glass = crate::document::material("pane", [1.; 3], 0., 0.15);
    crate::document::set_input(&mut glass, "transmission_weight", [1.; 3]);
    crate::document::set_input(&mut glass, "geometry_thin_walled", [1.; 3]);
    doc.materials.push(glass);
    doc.triangles.push(crate::document::Triangle {
        positions: [[-3., -3., 0.5], [5., -3., 0.5], [-3., 5., 0.5]],
        normals: [[0., 0., 1.]; 3],
        uv: [[0.; 2]; 3],
        colors: None,
        uv1: None,
        material: 2,
    });
    let context = device(wgpu::Limits::default());
    let mut req = request(doc);
    req.camera.distance = 3.;
    req.samples = 256;
    req.bounces = 6;
    let cpu = cpu(&req);
    let gpu = context
        .render(&req, &AtomicBool::new(false), |_, _| {})
        .unwrap()
        .unwrap();
    // Floor pixels lit through the pane.
    let region = |image: &ColorImage| {
        let mut values = Vec::new();
        for y in 13..18 {
            for x in 13..18 {
                values.push(f32::from(image.pixels[y * 32 + x].to_array()[0]));
            }
        }
        values
    };
    let (cpu, gpu) = (region(&cpu), region(&gpu));
    let mean = |values: &[f32]| values.iter().sum::<f32>() / values.len() as f32;
    assert!(
        mean(&cpu) > 40.,
        "the floor is lit through the pane: {cpu:?}"
    );
    assert!(
        (mean(&cpu) - mean(&gpu)).abs() < 10.,
        "CPU {} GPU {}",
        mean(&cpu),
        mean(&gpu)
    );
    let brightest = gpu.iter().copied().fold(0., f32::max);
    assert!(
        brightest < mean(&gpu) + 40.,
        "no sparkles: brightest {brightest}, mean {}, {gpu:?}",
        mean(&gpu)
    );
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_fractional_presence_matches_cpu() {
    // A red pane at 0.625 opacity over the lit floor. OpenPBR opacity is
    // presence, so camera and scattered rays see the floor through the rest.
    let pane_scene = |opacity: f32| {
        let mut doc = crate::emitters::test_scene();
        let mut pane = crate::document::material("pane", [1., 0., 0.], 0., 0.5);
        crate::document::set_input(&mut pane, "geometry_opacity", [opacity; 3]);
        doc.materials.push(pane);
        doc.triangles.push(crate::document::Triangle {
            positions: [[-3., -3., 0.5], [5., -3., 0.5], [-3., 5., 0.5]],
            normals: [[0., 0., 1.]; 3],
            uv: [[0.; 2]; 3],
            colors: None,
            uv1: None,
            material: 2,
        });
        let mut req = request(doc);
        req.camera.distance = 3.;
        req.options.transport.alpha_shadows = true;
        req.samples = 256;
        req.bounces = 4;
        req
    };
    let context = device(wgpu::Limits::default());
    let req = pane_scene(0.625);
    let cpu_image = cpu(&req);
    let gpu = context
        .render(&req, &AtomicBool::new(false), |_, _| {})
        .unwrap()
        .unwrap();
    let opaque = cpu(&pane_scene(1.));
    let mean = |image: &ColorImage, channel: usize| {
        let mut sum = 0.;
        for y in 13..18 {
            for x in 13..18 {
                sum += f32::from(image.pixels[y * 32 + x].to_array()[channel]) / 25.;
            }
        }
        sum
    };
    for channel in 0..3 {
        let (a, b) = (mean(&cpu_image, channel), mean(&gpu, channel));
        assert!((a - b).abs() < 10., "channel {channel}: CPU {a}, GPU {b}");
    }
    // The grey floor adds green that the opaque red pane does not show: about
    // 9 levels here (33.5 against 24.9 on an RTX 3080 Ti), against noise of about 1.
    // A GPU that cut the pane out at half coverage would match the opaque value.
    assert!(
        mean(&gpu, 1) > mean(&opaque, 1) + 5.,
        "partial {} opaque {}",
        mean(&gpu, 1),
        mean(&opaque, 1)
    );
}

#[test]
#[ignore = "Requires a native compute GPU. Run cargo test native_compute_regression -- --ignored --nocapture"]
fn native_compute_regression() {
    let context = Arc::new(device(wgpu::Limits::default()));
    // Area-light sampling and MIS must agree in both integrators.
    {
        let mut req = request(crate::emitters::test_scene());
        req.camera.distance = 3.;
        req.samples = 128;
        req.bounces = 1;
        let reference = cpu(&req);
        let rendered = context
            .render(&req, &AtomicBool::new(false), |_, _| {})
            .unwrap()
            .unwrap();
        for c in 0..3 {
            let mean = |image: &ColorImage| {
                (12..20)
                    .flat_map(|y| {
                        (12..20).map(move |x| {
                            image.pixels[y * 32 + x].to_srgba_unmultiplied()[c] as f32
                        })
                    })
                    .sum::<f32>()
                    / 64.
            };
            let a = mean(&reference);
            let b = mean(&rendered);
            assert!(a > 1.);
            assert!(
                (a - b).abs() < 4.,
                "Emissive NEE channel {c}: CPU {a}, GPU {b}"
            );
        }
    }
    // Camera haze attenuates surface radiance and preserves primary coverage.
    {
        let doc = Document::obj(
            "v -1 -1 0\nv 1 -1 0\nv 0 1 0\nf 1 2 3",
            "Emissive haze target".into(),
        )
        .unwrap();
        let mut req = request(doc);
        set_input(
            &mut req.document.materials[0],
            "emission_luminance",
            [0.4; 3],
        );
        req.options.key = 0.;
        req.options.fill = 0.;
        req.options.ambient = 0.;
        req.samples = 128;
        let clear = cpu(&req);
        req.options.atmosphere = 0.15;
        req.options.transport.volume.step = 0.25;
        req.options.transport.volume.light_samples = 2;
        let hazy_cpu = cpu(&req);
        let hazy_gpu = context
            .render(&req, &AtomicBool::new(false), |_, _| {})
            .unwrap()
            .unwrap();
        let center = 16 * 32 + 16;
        let red = |image: &ColorImage| image.pixels[center].r() as i32;
        assert!(red(&clear) > red(&hazy_cpu) + 3);
        assert!((red(&hazy_cpu) - red(&hazy_gpu)).abs() <= 3);
        assert_eq!(hazy_gpu.pixels[0].a(), 0);

        req.options.transport.volume.distance = 0.05;
        let short_cpu = cpu(&req);
        let short_gpu = context
            .render(&req, &AtomicBool::new(false), |_, _| {})
            .unwrap()
            .unwrap();
        assert!((red(&clear) - red(&short_cpu)).abs() <= 2);
        assert!((red(&short_cpu) - red(&short_gpu)).abs() <= 2);
    }
    // Closed glass must transmit the rear emitter and apply colored absorption
    // on both backends, rather than being shaded as opaque green plastic.
    {
        let mut doc=Document::obj("v -1 -1 -0.2\nv 1 -1 -0.2\nv 1 1 -0.2\nv -1 1 -0.2\nv -1 -1 0.2\nv 1 -1 0.2\nv 1 1 0.2\nv -1 1 0.2\nf 1 4 3 2\nf 5 6 7 8\nf 1 2 6 5\nf 4 8 7 3\nf 1 5 8 4\nf 2 3 7 6","Glass slab".into()).unwrap();
        for (key, value) in [
            ("transmission_weight", [1.; 3]),
            ("transmission_color", [0.1, 1., 0.1]),
            ("transmission_depth", [0.4; 3]),
            ("specular_roughness", [0.; 3]),
        ] {
            set_input(&mut doc.materials[0], key, value);
        }
        let mut back = Document::obj(
            "v -2 -2 -1\nv 2 -2 -1\nv 2 2 -1\nv -2 2 -1\nf 1 2 3 4",
            "Rear emitter".into(),
        )
        .unwrap();
        let mut emission = material("Emitter", [0.; 3], 0., 0.5);
        set_input(&mut emission, "emission_luminance", [1.; 3]);
        doc.materials.push(emission);
        for t in &mut back.triangles {
            t.material = 1;
        }
        doc.triangles.extend(back.triangles);
        let mut req = request(doc);
        req.samples = 256;
        req.bounces = 8;
        let reference = cpu(&req);
        let rendered = context
            .render(&req, &AtomicBool::new(false), |_, _| {})
            .unwrap()
            .unwrap();
        let mean = |image: &ColorImage, channel: usize| {
            (12..20)
                .flat_map(|y| {
                    (12..20).map(move |x| {
                        image.pixels[y * 32 + x].to_srgba_unmultiplied()[channel] as f32
                    })
                })
                .sum::<f32>()
                / 64.
        };
        for c in 0..3 {
            assert!(
                (mean(&reference, c) - mean(&rendered, c)).abs() < 12.,
                "Glass channel {c}: CPU {}, GPU {}",
                mean(&reference, c),
                mean(&rendered, c)
            );
        }
        assert!(
            mean(&rendered, 1) > mean(&rendered, 0) + 25.,
            "Glass must absorb red more strongly than green"
        );
        assert!(mean(&rendered, 1) > 180.);

        req.document.materials[0]["beaverGlassFrosting"] = serde_json::json!(0.56);
        req.denoise = denoise::Settings::default();
        req.samples = 128;
        let reference = cpu(&req);
        let rendered = context
            .render(&req, &AtomicBool::new(false), |_, _| {})
            .unwrap()
            .unwrap();
        for c in 0..3 {
            assert!((mean(&reference, c) - mean(&rendered, c)).abs() < 12.);
        }
        assert!(mean(&rendered, 1) > mean(&rendered, 0) + 25.);
    }
    // Emission gives an exact CPU/GPU reference independent of Monte Carlo PDFs.
    let mut doc = Document::sphere();
    doc.materials[0]["inputs"]["emission_color"] = serde_json::json!({"value":[1.,0.1,0.]});
    doc.materials[0]["inputs"]["emission_luminance"] = serde_json::json!({"value":[2.,2.,2.]});
    let req = request(doc);
    let reference = cpu(&req);
    let rendered = context
        .render(&req, &AtomicBool::new(false), |_, _| {})
        .unwrap()
        .unwrap();
    assert_eq!(
        rendered.pixels[16 * 32 + 16],
        reference.pixels[16 * 32 + 16]
    );
    assert_eq!(rendered.pixels[0].a(), 0);
    // Every newly evaluated OpenPBR base input has a real texture binding.
    {
        use base64::Engine;
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([192, 96, 48, 255]),
        ))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(bytes.into_inner());
        let mut doc = Document::sphere();
        doc.materials[0] = crate::document::material("OpenPBR mapped base", [0.5; 3], 0., 0.4);
        for (key, value, channel) in [
            ("base_weight", 1., 0),
            ("specular_weight", 1.2, 0),
            ("specular_ior", 2.7, 0),
            ("specular_color", 1., 4),
            ("emission_color", 1., 4),
            ("emission_luminance", 0.2, 0),
            ("fuzz_weight", 1., 0),
            ("fuzz_color", 1., 4),
            ("fuzz_roughness", 0.8, 0),
        ] {
            doc.materials[0]["inputs"][key] = serde_json::json!({"value":[value,value,value],"texture":{"data":data,"filename":"packed.png","channel":channel,"colorSpace":"linear","scale":[1.,1.],"offset":[0.,0.],"texcoord":0}});
        }
        let mut req = request(doc);
        req.samples = 256;
        req.options.key = 1.;
        req.options.fill = 0.;
        req.options.ambient = 0.5;
        let reference = cpu(&req);
        let rendered = context
            .render(&req, &AtomicBool::new(false), |_, _| {})
            .unwrap()
            .unwrap();
        for c in 0..3 {
            let mut sum = 0.;
            let mut count = 0.;
            for (a, b) in reference.pixels.iter().zip(&rendered.pixels) {
                if a.a() > 240 && b.a() > 240 {
                    sum += (a.to_srgba_unmultiplied()[c] as f32
                        - b.to_srgba_unmultiplied()[c] as f32)
                        .abs();
                    count += 1.;
                }
            }
            assert!(count > 50.);
            assert!(
                sum / count < 8.,
                "OpenPBR channel {c} error {}",
                sum / count
            );
        }
    }
    // Import a real mtlx-context USD graph through the isolated SDK worker.
    {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/OpenPBRStudy/OpenPBRStudy.usda");
        let scene = crate::usd::import_request(
            &path,
            None,
            &serde_json::json!({}),
            &AtomicBool::new(false),
            &std::sync::Mutex::new(String::new()),
        )
        .unwrap();
        let mut req = request(scene.doc);
        req.size = [256, 96];
        req.samples = 64;
        req.options.ambient = 1.;
        req.options.key = 1.;
        req.options.fill = 0.;
        req.camera.distance = 1.8;
        let reference = cpu(&req);
        let rendered = context
            .render(&req, &AtomicBool::new(false), |_, _| {})
            .unwrap()
            .unwrap();
        let mut error = 0.;
        let mut channels = 0.;
        for (a, b) in reference.pixels.iter().zip(&rendered.pixels) {
            if a.a() > 240 && b.a() > 240 {
                for c in 0..3 {
                    error += (a.to_srgba_unmultiplied()[c] as f32
                        - b.to_srgba_unmultiplied()[c] as f32)
                        .abs();
                    channels += 1.;
                }
            }
        }
        assert!(channels > 1000.);
        assert!(
            error / channels < 8.,
            "USD OpenPBR CPU/GPU error {}",
            error / channels
        );
        let bytes: Vec<u8> = rendered
            .pixels
            .iter()
            .flat_map(|p| p.to_srgba_unmultiplied())
            .collect();
        image::save_buffer(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("target/usd-openpbr-gpu.png"),
            &bytes,
            256,
            96,
            image::ColorType::Rgba8,
        )
        .unwrap();
    }
    // Real embedded color/packed-channel textures, UV1 and HDR linear radiance.
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/TexturedTriangle.beaver");
    let (doc, _) = Document::load(&path).unwrap();
    let mut req = request(doc);
    uniform_sky(&mut req);
    req.options.ambient = 1.;
    req.samples = 256;
    let reference = cpu(&req);
    let gpu = context
        .render(&req, &AtomicBool::new(false), |_, _| {})
        .unwrap()
        .unwrap();
    for channel in 0..3 {
        let average = |image: &ColorImage| -> f32 {
            (12..20)
                .flat_map(|y| {
                    (12..20).map(move |x| {
                        image.pixels[y * 32 + x].to_srgba_unmultiplied()[channel] as f32
                    })
                })
                .sum::<f32>()
                / 64.
        };
        let a = average(&reference);
        let b = average(&gpu);
        assert!(
            (a - b).abs() < 8.,
            "Texture/HDR channel {channel}: CPU={a}, GPU={b}"
        );
    }
    // Tangent normal maps must affect shading and agree with CPU sampling.
    use base64::Engine;
    let mut doc = Document::sphere();
    doc.materials[0]["inputs"]["base_metalness"] = serde_json::json!({"value":[0.,0.,0.]});
    doc.materials[0]["inputs"]["specular_roughness"] = serde_json::json!({"value":[0.7,0.7,0.7]});
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        1,
        1,
        image::Rgba([240, 128, 190, 255]),
    ))
    .write_to(&mut bytes, image::ImageFormat::Png)
    .unwrap();
    doc.materials[0]["inputs"]["geometry_normal"] = serde_json::json!({"value":[1.,1.,1.],"texture":{"data":base64::engine::general_purpose::STANDARD.encode(bytes.into_inner()),"filename":"Normal.png","channel":4,"colorSpace":"linear","texcoord":0,"scale":[1.,1.],"offset":[0.,0.]}});
    let mut normal = request(doc);
    normal.samples = 64;
    normal.options.key = 1.;
    normal.options.fill = 0.3;
    normal.options.ambient = 1.;
    let reference = cpu(&normal);
    let actual = context
        .render(&normal, &AtomicBool::new(false), |_, _| {})
        .unwrap()
        .unwrap();
    let error = (12..20)
        .flat_map(|y| (12..20).map(move |x| y * 32 + x))
        .map(|i| {
            let a = reference.pixels[i].to_srgba_unmultiplied();
            let b = actual.pixels[i].to_srgba_unmultiplied();
            (0..3)
                .map(|c| (a[c] as f32 - b[c] as f32).abs())
                .sum::<f32>()
                / 3.
        })
        .sum::<f32>()
        / 64.;
    assert!(error < 10., "Normal-map CPU/GPU mean error: {error}");
    // Fully cut-out geometry must be transparent on GPU as well.
    normal.document.materials[0]["inputs"]["geometry_opacity"] =
        serde_json::json!({"value":[0.,0.,0.]});
    normal.assets = SceneAssets::new(&normal.document);
    normal.samples = 1;
    let empty = context
        .render(&normal, &AtomicBool::new(false), |_, _| {})
        .unwrap()
        .unwrap();
    assert!(empty.pixels.iter().all(|p| p.a() == 0));
    // A non-square export spanning a partial right-hand tile must retain projection.
    let mut tile = request(Document::sphere());
    tile.size = [TILE + 1, 17];
    tile.full_render = true;
    tile.options.ambient = 1.;
    let mut progress = vec![];
    let mut first_preview = None;
    let mut last_preview = None;
    let image = context
        .render(&tile, &AtomicBool::new(false), |sample, images| {
            progress.push(sample);
            if let Some(images) = images {
                first_preview.get_or_insert(sample);
                last_preview = Some(images.raw);
            }
        })
        .unwrap()
        .unwrap();
    assert_eq!(image.size, [TILE + 1, 17]);
    assert_eq!(image.pixels[0].a(), 0);
    assert!(image.pixels[8 * (TILE + 1) + TILE / 2].a() > 0);
    assert_eq!(first_preview, Some(0));
    assert_eq!(last_preview.unwrap(), image);
    assert_eq!(progress.last(), Some(&tile.samples));
    assert!(progress.windows(2).all(|p| p[0] <= p[1]));
    // Cancellation is honored between bounded GPU dispatches.
    let cancel = AtomicBool::new(false);
    let mut req = request(Document::sphere());
    req.samples = 2048;
    assert!(
        context
            .render(&req, &cancel, |sample, _| {
                if sample > 0 {
                    cancel.store(true, Ordering::Relaxed);
                }
            })
            .unwrap()
            .is_none()
    );
    // Denoising publishes an unmodified raw comparison and a separate reconstruction.
    let mut filtered_request = request(Document::sphere());
    filtered_request.samples = 8;
    filtered_request.options.key = 1.;
    filtered_request.options.fill = 0.3;
    filtered_request.options.ambient = 1.;
    let raw = context
        .render(&filtered_request, &AtomicBool::new(false), |_, _| {})
        .unwrap()
        .unwrap();
    filtered_request.denoise = crate::denoise::Settings {
        enabled: true,
        strength: 1.,
        ..Default::default()
    };
    let mut pair = None;
    let filtered = context
        .render(&filtered_request, &AtomicBool::new(false), |_, images| {
            if images.is_some() {
                pair = images;
            }
        })
        .unwrap()
        .unwrap();
    let pair = pair.unwrap();
    assert_eq!(pair.raw.pixels, raw.pixels);
    assert_eq!(pair.filtered.unwrap().pixels, filtered.pixels);
    assert!(
        raw.pixels
            .iter()
            .zip(&filtered.pixels)
            .filter(|(a, b)| a != b)
            .count()
            > 10
    );
    for (a, b) in raw.pixels.iter().zip(&filtered.pixels) {
        assert_eq!(a.a(), b.a());
    }
    // A surface crossing the export-tile boundary has no denoising seam.
    let plane = Document::obj(
        "v -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\nf 1 2 3 4",
        "seam".into(),
    )
    .unwrap();
    let mut seam = request(plane);
    seam.size = [600, 96];
    seam.samples = 4;
    seam.camera.distance = 1.4;
    seam.options.ortho = true;
    seam.options.focal = 120.;
    seam.options.key = 1.;
    seam.options.fill = 0.3;
    seam.options.ambient = 1.;
    seam.denoise = crate::denoise::Settings::default();
    seam.full_render = true;
    let tiled = context
        .render_tiled(&seam, &AtomicBool::new(false), 512, None, None, |_, _| {})
        .unwrap()
        .unwrap();
    let whole = context
        .render_tiled(&seam, &AtomicBool::new(false), 1024, None, None, |_, _| {})
        .unwrap()
        .unwrap();
    assert_eq!(
        tiled.pixels, whole.pixels,
        "Halo reconstruction must agree across the x=512 seam"
    );
    // The production worker retains the completed GPU render for PNG saving.
    let destination =
        std::env::temp_dir().join(format!("beaver-gpu-export-{}.png", std::process::id()));
    let mut export = request(Document::sphere());
    export.gpu = Some(crate::render_job::RenderGpu::Context(context.clone()));
    export.denoise = crate::denoise::Settings::default();
    uniform_sky(&mut export);
    export.options.ambient = 1.;
    export.options.environment_background = true;
    export.full_render = true;
    let job = RenderJob::start(export, None);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !job.finished() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(job.outcome(), Some(Outcome::Complete));
    assert!(job.backend().starts_with("GPU /"));
    let image = job.take_final_image().unwrap();
    let alpha = job.take_final_alpha().unwrap();
    crate::render_job::write_png_with_alpha(&destination, &image, Some(&alpha)).unwrap();
    let png = image::open(&destination).unwrap().to_rgba8();
    assert_eq!(png.dimensions(), (32, 32));
    assert!(png.get_pixel(0, 0)[0] > 10);
    assert_eq!(png.get_pixel(0, 0)[3], 0);
    assert_eq!(png.get_pixel(16, 16)[3], 255);
    std::fs::remove_file(destination).unwrap();
    // Device limits produce automatic CPU fallback, rather than a blank render.
    let limited = Arc::new(device(wgpu::Limits {
        max_storage_buffer_binding_size: 16,
        ..Default::default()
    }));
    let mut req = request(Document::sphere());
    req.gpu = Some(crate::render_job::RenderGpu::Context(limited));
    let job = RenderJob::start(req, None);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !job.finished() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(job.outcome(), Some(Outcome::Complete));
    assert!(job.backend().starts_with("CPU fallback:"));
    assert!(job.take_image().is_some());
    println!(
        "GPU emission, texture/HDR parity, partial tiles, cancellation and CPU fallback passed"
    );
}

#[test]
#[ignore = "Requires native GPU and BEAVER_USD_SNAPSHOT pointing to a converted large USD scene"]
fn native_large_usd_scene() {
    let path = std::env::var_os("BEAVER_USD_SNAPSHOT").expect("Set BEAVER_USD_SNAPSHOT");
    let scene = crate::usd::load_snapshot(Path::new(&path), "Import.json", true).unwrap();
    assert!(scene.doc.triangles.len() > 2_000_000);
    assert!(
        scene
            .assets
            .warnings
            .iter()
            .all(|w| w.contains("preserved but not rendered")
                && !w.contains("specular_roughness_anisotropy")),
        "{:?}",
        scene.assets.warnings
    );
    assert_eq!(scene.doc.usd.as_ref().unwrap()["recoveredMaterialX"], 54);
    assert!(
        scene
            .doc
            .materials
            .iter()
            .skip(1)
            .all(|m| !m["inputs"].as_object().unwrap().is_empty())
    );
    let instance = wgpu::Instance::new(&instance_descriptor());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let limits = super::device_limits(&adapter);
    println!(
        "Large-scene adapter {}: storage {:.1} MiB, max buffer {:.1} MiB",
        adapter.get_info().name,
        limits.max_storage_buffer_binding_size as f64 / 1048576.,
        limits.max_buffer_size as f64 / 1048576.
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: limits,
        ..device_descriptor(&adapter, "Beaver GPU regression")
    }))
    .unwrap();
    let context = GpuContext::new(device, queue, adapter.get_info());
    let mut req = request(scene.doc);
    req.assets = scene.assets;
    assert!(
        req.document
            .materials
            .iter()
            .any(|m| m["beaverAnalyticLight"].as_bool() == Some(true)),
        "Re-import this snapshot with the current bridge: the reference check requires authored finite lights"
    );
    let width = std::env::var("BEAVER_RENDER_WIDTH")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(512)
        .clamp(64, 2048);
    req.size = [width, (width as f32 * 9. / 16.).round() as usize];
    req.samples = std::env::var("BEAVER_RENDER_SAMPLES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(256);
    req.denoise = crate::denoise::Settings::default();
    req.bounces = 12;
    req.options.key = 0.;
    req.options.fill = 0.;
    req.options.ambient = 1.;
    req.options.transparent = false;
    req.options.atmosphere = crate::viewport::DEFAULT_HAZE_DENSITY;
    req.options.glass_softness = crate::viewport::DEFAULT_GLASS_SOFTNESS;
    if let Some((camera, focal, scale)) = Camera::preferred_usd(&req.document) {
        req.camera = camera;
        req.options.focal = focal * scale * (req.size[0] as f32 / req.size[1] as f32);
    }
    let start = Instant::now();
    let image = context
        .render(&req, &AtomicBool::new(false), |samples, _| {
            if samples.is_power_of_two() || samples == req.samples {
                println!("Large-scene GPU samples {samples}");
            }
        })
        .unwrap()
        .unwrap();
    let bytes: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
    image::save_buffer(
        std::env::var_os("BEAVER_RENDER_OUTPUT").map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("target/playground-metal.png"),
            std::path::PathBuf::from,
        ),
        &bytes,
        req.size[0] as u32,
        req.size[1] as u32,
        image::ColorType::Rgba8,
    )
    .unwrap();
    assert!(
        image
            .pixels
            .iter()
            .filter(|p| p
                .r()
                .max(p.g())
                .max(p.b())
                .saturating_sub(p.r().min(p.g()).min(p.b()))
                > 15)
            .count()
            > 1000
    );
    println!(
        "Large USD GPU render completed in {:.2}s",
        start.elapsed().as_secs_f64()
    );
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_studio_directions_and_colors_match_cpu() {
    let context = Arc::new(device(wgpu::Limits::default()));
    let mut doc = Document::sphere();
    doc.materials[0] = material("Diffuse", [0.6; 3], 0., 1.);
    doc.materials[0]["inputs"]["specular_weight"] = serde_json::json!({"value":[0.,0.,0.]});
    let mut req = request(doc);
    req.samples = 16;
    req.bounces = 1;
    req.options.studio_colors = [[1., 0., 0.], [0., 1., 0.], [1.; 3]];
    use crate::shader_presets::ShaderPreset;
    req.options.painted_cinema.shadows = [0.52, 0.84, 0.77];
    req.options.painted_cinema.highlights = [0.93, 0.72, 0.64];
    req.options.painted_cinema.pigment = 0.8;
    for shader in [
        ShaderPreset::OpenPbr,
        ShaderPreset::Toon,
        ShaderPreset::PaintedCinema,
    ] {
        req.options.shader = shader;
        for role in 0..2 {
            for direction in [[0., 0., 1.], [0., 0., -1.]] {
                req.options.painted_cinema.pass = if shader == ShaderPreset::PaintedCinema {
                    role as u32 + 1
                } else {
                    0
                };
                req.options.key = if role == 0 { 1. } else { 0. };
                req.options.fill = if role == 1 { 1. } else { 0. };
                req.options.studio_directions = Some([direction; 3]);
                let reference = cpu(&req);
                let rendered = context
                    .render(&req, &AtomicBool::new(false), |_, _| {})
                    .unwrap()
                    .unwrap();
                let a = reference.pixels[16 * 32 + 16].to_array()[role] as f32;
                let pixel = rendered.pixels[16 * 32 + 16].to_array();
                let b = pixel[role] as f32;
                assert!(pixel[1 - role] < 2, "{pixel:?}");
                assert!((a - b).abs() < 8., "CPU {a}, GPU {b}");
                if direction[2] > 0. {
                    assert!(b > 20.);
                } else {
                    assert!(b < 2.);
                }
            }
        }
    }
    req.options.key = 0.;
    req.options.fill = 0.;
    req.options.ambient = 1.;
    req.options.shader = ShaderPreset::Toon;
    // Toon shadow ambient lights only a scene with an environment image.
    uniform_sky(&mut req);
    for (ambient, lit) in [(0., false), (1., true)] {
        req.options.transport.toon_shadow_ambient = ambient;
        let reference = cpu(&req);
        let rendered = context
            .render(&req, &AtomicBool::new(false), |_, _| {})
            .unwrap()
            .unwrap();
        let a = reference.pixels[16 * 32 + 16].r();
        let b = rendered.pixels[16 * 32 + 16].r();
        assert_eq!(b > 0, lit);
        assert!(a.abs_diff(b) < 8, "CPU {a}, GPU {b}");
    }
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_swift_parity_camera_lighting_and_export() {
    let context = device(wgpu::Limits::default());
    let mut document = Document::sphere();
    let material = &mut document.materials[0];
    for (key, value) in [
        ("base_diffuse_roughness", [0.45; 3]),
        ("coat_weight", [0.5; 3]),
        ("coat_roughness_anisotropy", [0.5; 3]),
        ("geometry_coat_normal", [0.2, 0.1, 0.98]),
        ("thin_film_weight", [0.8; 3]),
        ("thin_film_thickness", [0.27; 3]),
        ("thin_film_ior", [2.0; 3]),
    ] {
        set_input(material, key, value);
    }
    let mut req = request(document);
    req.camera.yaw = 0.;
    req.camera.pitch = 0.45;
    req.camera.roll = 0.23;
    req.options.ambient = 0.;
    req.options.key = 1.;
    req.options.rim = 0.5;
    req.options.studio_directions = Some([[0.55, 0.83, 0.], [0., 0., 1.], [-0.9, 0.1, 0.4]]);
    req.options.studio_colors[2] = [0.2, 0.4, 1.];
    req.options.lens = Some([0.11, 4.]);
    req.options.ground = Some(-1.001);
    req.options.shadow_softness = 0.1;
    req.options.transparent = true;
    req.options.reinhard = true;
    req.samples = 32;
    let cpu = cpu(&req);
    let gpu = context
        .render(&req, &AtomicBool::new(false), |_, _| {})
        .unwrap()
        .unwrap();
    for image in [&cpu, &gpu] {
        assert!(
            image
                .pixels
                .iter()
                .any(|pixel| (10..210).contains(&pixel.a())
                    && pixel.r() == 0
                    && pixel.g() == 0
                    && pixel.b() == 0)
        );
    }
    let mean_error = cpu
        .pixels
        .iter()
        .zip(&gpu.pixels)
        .map(|(a, b)| {
            a.to_array()
                .into_iter()
                .zip(b.to_array())
                .map(|(a, b)| a.abs_diff(b) as f32)
                .sum::<f32>()
        })
        .sum::<f32>()
        / (4 * cpu.pixels.len()) as f32;
    assert!(mean_error < 12., "Mean Metal/CPU difference: {mean_error}");
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_image_layers_respect_depth_and_soft_alpha() {
    use crate::plates::{Kind, add_plate};

    let gpu = device(wgpu::Limits::default());
    let folder = tempfile::tempdir().unwrap();
    let plate = folder.path().join("half-alpha.png");
    image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 128]))
        .save(&plate)
        .unwrap();
    let mut req = request(Document::sphere());
    req.samples = 96;
    add_plate(
        &mut req.document,
        &req.camera,
        &req.options,
        1.,
        Kind::Matte,
        &plate,
    )
    .unwrap();
    req.assets = SceneAssets::new(&req.document);
    let mut linear = vec![[0.; 4]; 32 * 32];
    gpu.render_with_output(
        &req,
        &AtomicBool::new(false),
        None,
        Some(&mut linear),
        |_, _| {},
    )
    .unwrap()
    .unwrap();
    assert_eq!(linear[16 * 32 + 16], [0., 0., 0., 1.]);
    let [red, green, blue, coverage] = linear[2 * 32 + 2];
    assert!((red - 1.).abs() < 1e-3, "{red}");
    assert_eq!([green, blue], [0.; 2]);
    assert!((0.3..0.7).contains(&coverage), "{coverage}");
}

#[test]
#[ignore = "Requires a native compute GPU"]
fn native_multi_gpu_tiles_match_single_worker() {
    // Open independent device contexts so the scheduler runs on single-GPU hosts too.
    let first = device(wgpu::Limits::default());
    let second = device(wgpu::Limits::default());
    let mut req = request(caustics::test_document());
    req.size = [35, 29];
    req.sampling.chunk_edge = 16;
    req.full_render = true;
    let cancel = AtomicBool::new(false);
    req.options.vignette = 0.4;
    req.options.dither = true;
    let render = |req: &Request, devices: &[&GpuContext]| {
        let pixels = req.size.iter().product();
        let mut alpha = vec![0; pixels];
        let mut linear = vec![[0.; 4]; pixels];
        let mut last_sample = 0;
        let image = GpuContext::render_on_devices(
            devices,
            req,
            &cancel,
            Some(&mut alpha),
            Some(&mut linear),
            |sample, _| {
                assert!(sample >= last_sample);
                last_sample = sample;
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(last_sample, req.samples);
        assert!(alpha.iter().any(|&value| value > 0));
        (image, alpha, linear)
    };
    let whole = render(&req, &[&first]);
    assert_eq!(whole, render(&req, &[&first, &second]));

    let region = Rect {
        x: 7,
        y: 4,
        width: 22,
        height: 21,
    };
    req.region = Some(region);
    let (image, alpha, linear) = render(&req, &[&first, &second]);
    assert_eq!(region.crop_image(image), region.crop_image(whole.0));
    assert_eq!(region.crop(req.size, alpha), region.crop(req.size, whole.1));
    assert_eq!(
        region.crop(req.size, linear),
        region.crop(req.size, whole.2)
    );
}

fn snapshot_environment_axes(settings: &serde_json::Value) -> [crate::document::V3; 3] {
    use crate::document::{cross, dot, mul, sub, unit};
    let matrix = &settings["sceneEnvironmentTransform"];
    let mut axes = crate::viewport::IDENTITY_AXES;
    if matrix.as_array().is_some_and(|array| array.len() == 16) {
        let row = |r: usize| -> crate::document::V3 {
            std::array::from_fn(|c| matrix[c * 4 + r].as_f64().unwrap_or(0.) as f32)
        };
        let x = unit(row(0));
        let raw_y = row(1);
        let y = unit(sub(raw_y, mul(x, dot(x, raw_y))));
        let z = unit(cross(x, y));
        let sign = if dot(z, row(2)) < 0. { -1. } else { 1. };
        axes = [x, y, mul(z, sign)];
    }
    axes
}

/// CPU reference render of a converted USD snapshot with the Playground final
/// display preset, for comparison with an external reference image.
/// `BEAVER_RENDER_WIDTH`, `BEAVER_RENDER_SAMPLES`, `BEAVER_RENDER_BOUNCES` and
/// `BEAVER_RENDER_OUTPUT` configure it; `BEAVER_RENDER_LINEAR` also writes the
/// raw linear RGBA accumulation as little-endian f32.
#[test]
#[ignore = "Requires BEAVER_USD_SNAPSHOT pointing to a converted USD scene"]
fn cpu_large_usd_scene_reference() {
    let path = std::env::var_os("BEAVER_USD_SNAPSHOT").expect("Set BEAVER_USD_SNAPSHOT");
    let scene = crate::usd::load_snapshot(Path::new(&path), "Import.json", true).unwrap();
    let settings = scene.settings.clone();
    let mut req = request(scene.doc);
    req.assets = scene.assets;
    let env = |name: &str, default: f32| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(default)
    };
    let width = env("BEAVER_RENDER_WIDTH", 320.) as usize;
    req.size = [width, (width as f32 * 9. / 16.).round() as usize];
    req.samples = env("BEAVER_RENDER_SAMPLES", 16.) as u32;
    req.bounces = env("BEAVER_RENDER_BOUNCES", 12.) as u32;
    req.options.transport.depth = [8, 12, 24];
    req.options.transport.alpha_shadows = true;
    req.options.key = 0.;
    req.options.fill = 0.;
    req.options.ambient = settings["sceneEnvironmentIntensity"].as_f64().unwrap_or(1.) as f32;
    req.options.environment_axes = snapshot_environment_axes(&settings);
    req.options.environment_background = true;
    req.options.transparent = false;
    let preset: serde_json::Value =
        serde_json::from_str(include_str!("../../presets/OpenPBR-Playground-Final.json")).unwrap();
    req.options.display_transform =
        crate::imager::Cache::default().display(&preset["rustOcioDisplay"]);
    if let Some((camera, focal, scale)) = Camera::preferred_usd(&req.document) {
        req.camera = camera;
        req.options.focal = focal * scale * (req.size[0] as f32 / req.size[1] as f32);
    }
    let start = Instant::now();
    let cancel = AtomicBool::new(false);
    let scene = crate::render_job::prepare_scene(&req, &cancel)
        .unwrap()
        .unwrap();
    let mut film = Film::new(req.size[0], req.size[1]);
    // Optional "x,y,width,height" pixel region, to examine details at full resolution.
    if let Ok(region) = std::env::var("BEAVER_RENDER_REGION") {
        let v: Vec<usize> = region
            .split(',')
            .filter_map(|v| v.trim().parse().ok())
            .collect();
        if let [x, y, width, height] = v[..] {
            film.set_trace_region(crate::denoise::Rect {
                x,
                y,
                width,
                height,
            });
        }
    }
    for _ in 0..req.samples {
        assert!(film.add_sample(&scene, &req.camera, &req.options, req.bounces, &cancel));
    }
    if let Some(path) = std::env::var_os("BEAVER_RENDER_LINEAR") {
        let values: Vec<f32> = (0..req.size[0] * req.size[1])
            .flat_map(|i| film.linear_pixel(i, &req.options))
            .collect();
        std::fs::write(path, bytemuck::cast_slice(&values)).unwrap();
    }
    let image = film.image(&req.options);
    let bytes: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
    image::save_buffer(
        std::env::var_os("BEAVER_RENDER_OUTPUT").map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("target/playground-cpu.png"),
            std::path::PathBuf::from,
        ),
        &bytes,
        req.size[0] as u32,
        req.size[1] as u32,
        image::ColorType::Rgba8,
    )
    .unwrap();
    println!(
        "CPU USD reference render completed in {:.2}s",
        start.elapsed().as_secs_f64()
    );
}

const PROBE: Shader = Shader {
    label: "Beaver traversal probe",
    source: include_str!(concat!(env!("OUT_DIR"), "/probe.wgsl")),
    entry: "probe_hits",
};
const PROBE_HARDWARE: Shader = Shader {
    label: "Beaver traversal probe (ray tracing hardware)",
    source: include_str!(concat!(env!("OUT_DIR"), "/probe_rt.wgsl")),
    entry: "probe_hits",
};
/// A ray for the traversal probe, in the packed scene's normalized space.
#[derive(Clone, Copy)]
struct ProbeRay {
    origin: V3,
    direction: V3,
    shadow: bool,
}
/// A cluttered interior: large wall and floor triangles, dense props of very
/// different sizes, thin slats, and a cutout material (1) that rays pass.
fn traversal_scene(props: usize, detail: usize) -> Document {
    let mut doc = Document::sphere();
    doc.triangles.clear();
    doc.materials = vec![
        material("Solid", [0.6; 3], 0., 0.5),
        material("Cutout", [0.6; 3], 0., 0.5),
    ];
    doc.materials[1]["inputs"]["geometry_opacity"] = serde_json::json!({"value":[0.25,0.25,0.25]});
    let mut push = |p: [V3; 3], material: usize| {
        doc.triangles.push(Triangle {
            positions: p,
            normals: [[0., 1., 0.]; 3],
            uv: [[0.; 2]; 3],
            uv1: None,
            colors: None,
            material,
        })
    };
    let quad =
        |push: &mut dyn FnMut([V3; 3], usize), o: V3, u: V3, v: V3, n: usize, material: usize| {
            for i in 0..n {
                for j in 0..n {
                    let p = |a: usize, b: usize| {
                        add(
                            o,
                            add(mul(u, a as f32 / n as f32), mul(v, b as f32 / n as f32)),
                        )
                    };
                    push([p(i, j), p(i + 1, j), p(i + 1, j + 1)], material);
                    push([p(i, j), p(i + 1, j + 1), p(i, j + 1)], material);
                }
            }
        };
    quad(&mut push, [-4., 0., -3.], [8., 0., 0.], [0., 0., 6.], 1, 0);
    quad(&mut push, [-4., 0., -3.], [0., 3., 0.], [8., 0., 0.], 1, 0);
    quad(&mut push, [-4., 0., -3.], [0., 0., 6.], [0., 3., 0.], 1, 0);
    let mut state = 0x2545_f491_u32;
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as f32 / u32::MAX as f32
    };
    for k in 0..props {
        let center = [
            random() * 7. - 3.5,
            random() * 2.5 + 0.1,
            random() * 5. - 2.5,
        ];
        let radius = if k % 5 == 0 {
            0.3
        } else {
            0.02 + random() * 0.08
        };
        let (rings, sides) = (detail, detail * 2);
        let material = usize::from(k % 7 == 3);
        for i in 0..rings {
            for j in 0..sides {
                let p = |i: usize, j: usize| {
                    let theta = i as f32 / rings as f32 * std::f32::consts::PI;
                    let phi = j as f32 / sides as f32 * std::f32::consts::TAU;
                    add(
                        center,
                        mul(
                            [
                                theta.sin() * phi.cos(),
                                theta.cos(),
                                theta.sin() * phi.sin(),
                            ],
                            radius,
                        ),
                    )
                };
                push([p(i, j), p(i + 1, j), p(i + 1, j + 1)], material);
                push([p(i, j), p(i + 1, j + 1), p(i, j + 1)], material);
            }
        }
        if k % 9 == 0 {
            // A thin slat.
            let x = center[0];
            quad(
                &mut push,
                [x, 0., center[2]],
                [0.01, 0., 0.],
                [0., 1.2, 0.],
                8,
                0,
            );
        }
    }
    doc
}
/// Camera rays over the scene, plus a diffuse bounce and a shadow ray toward a
/// ceiling light from each camera hit found by the CPU BVH.
fn traversal_rays(
    bvh: &crate::pathtrace::bvh::Bvh,
    triangles: &[Triangle],
    edge: usize,
) -> Vec<ProbeRay> {
    use crate::pathtrace::bvh::Ray;
    let eye = [0.1, 0.3, 0.9];
    let target = [0., 0., -0.2];
    let forward = unit(sub(target, eye));
    let right = unit(cross(forward, [0., 1., 0.]));
    let up = cross(right, forward);
    let mut state = 99_u32;
    let mut random = move || {
        state = state.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
        (state >> 8) as f32 / (1 << 24) as f32
    };
    let mut rays = vec![];
    let mut secondary = vec![];
    for y in 0..edge {
        for x in 0..edge {
            let sx = (x as f32 + 0.5) / edge as f32 * 2. - 1.;
            let sy = 1. - (y as f32 + 0.5) / edge as f32 * 2.;
            let direction = unit(add(forward, add(mul(right, sx * 0.8), mul(up, sy * 0.8))));
            rays.push(ProbeRay {
                origin: eye,
                direction,
                shadow: false,
            });
            let Some(hit) = bvh.closest(
                triangles,
                Ray {
                    origin: eye,
                    direction,
                },
                f32::INFINITY,
                |h| triangles[h.triangle].material == 0,
            ) else {
                continue;
            };
            let t = &triangles[hit.triangle];
            let mut normal = unit(cross(
                sub(t.positions[1], t.positions[0]),
                sub(t.positions[2], t.positions[0]),
            ));
            if dot(normal, direction) > 0. {
                normal = mul(normal, -1.);
            }
            let point = add(add(eye, mul(direction, hit.distance)), mul(normal, 1e-4));
            let (u, v) = (random(), random());
            let tangent = unit(cross(
                if normal[0].abs() > 0.5 {
                    [0., 1., 0.]
                } else {
                    [1., 0., 0.]
                },
                normal,
            ));
            let bitangent = cross(normal, tangent);
            let (r, phi) = (u.sqrt(), std::f32::consts::TAU * v);
            let bounce = unit(add(
                add(mul(tangent, r * phi.cos()), mul(bitangent, r * phi.sin())),
                mul(normal, (1. - u).sqrt()),
            ));
            secondary.push(ProbeRay {
                origin: point,
                direction: bounce,
                shadow: false,
            });
            let light = [random() * 0.4 - 0.2, 0.95, random() * 0.4 - 0.2];
            secondary.push(ProbeRay {
                origin: point,
                direction: unit(sub(light, point)),
                shadow: true,
            });
        }
    }
    rays.extend(secondary);
    rays
}
/// Traces `rays` with the GPU traversal of `layout_entries` / `shader` and
/// returns each hit (distance, packed triangle) with the dispatch time.
fn probe_hits(
    context: &GpuContext,
    scene: &PackedScene,
    shader: &Shader,
    rays: &[ProbeRay],
    acceleration: Option<&wgpu::Tlas>,
) -> (Vec<Option<(f32, u32)>>, f64) {
    let device = &context.device;
    let entries: Vec<wgpu::BindGroupLayoutEntry> = TRACE_BINDINGS
        .iter()
        .copied()
        .chain(acceleration.map(|_| ACCELERATION_BINDING))
        .collect();
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &entries,
    });
    let pipeline = context.compute_pipeline(shader, &layout).unwrap();
    let mut parameters = Parameters::zeroed();
    parameters.tile[0] = rays.len() as u32;
    parameters.scene[1] = scene.traversal_count();
    let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::bytes_of(&parameters),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let records: Vec<FilmPixel> = rays
        .iter()
        .map(|r| FilmPixel {
            beauty: [
                r.origin[0],
                r.origin[1],
                r.origin[2],
                f32::from(u8::from(r.shadow)),
            ],
            transmission: [
                r.direction[0],
                r.direction[1],
                r.direction[2],
                f32::from_bits(u32::MAX),
            ],
            base_moments: [0.; 4],
        })
        .collect();
    let film = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(&records),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: film.size(),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let luts = storage(
        device,
        "LUTs",
        &vec![0u8; 16 * (paging::TABLE_START as usize / 16 + 16)],
    );
    let buffers = [
        storage(device, "Triangles", bytemuck::cast_slice(&scene.triangles)),
        storage(device, "BVH", bytemuck::cast_slice(&scene.nodes)),
        storage(device, "Materials", bytemuck::cast_slice(&scene.materials)),
        storage(device, "Images", &[0u8; 16]),
    ];
    let emitters = storage(device, "Emitters", bytemuck::cast_slice(&scene.emitters));
    let environment = storage(
        device,
        "Environment",
        bytemuck::cast_slice(&scene.environment_cdf),
    );
    let mut bindings = vec![
        wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &uniform,
                offset: 0,
                size: std::num::NonZeroU64::new(size_of::<Parameters>() as u64),
            }),
        },
        wgpu::BindGroupEntry {
            binding: 1,
            resource: buffers[0].as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 2,
            resource: buffers[1].as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 3,
            resource: buffers[2].as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 4,
            resource: buffers[3].as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 5,
            resource: film.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 6,
            resource: emitters.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 7,
            resource: environment.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 8,
            resource: luts.as_entire_binding(),
        },
    ];
    if let Some(tlas) = acceleration {
        bindings.push(wgpu::BindGroupEntry {
            binding: ACCELERATION_BINDING.binding,
            resource: tlas.as_binding(),
        });
    }
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &layout,
        entries: &bindings,
    });
    let dispatch = |copy: bool| {
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind, &[0]);
            pass.dispatch_workgroups((rays.len() as u32).div_ceil(64), 1, 1);
        }
        if copy {
            encoder.copy_buffer_to_buffer(&film, 0, &readback, 0, film.size());
        }
        let index = context.queue.submit([encoder.finish()]);
        device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(index),
                timeout: None,
            })
            .unwrap();
    };
    // The first dispatch includes any deferred driver compilation.
    dispatch(false);
    let start = Instant::now();
    dispatch(true);
    let seconds = start.elapsed().as_secs_f64();
    readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        })
        .unwrap();
    let hits = bytemuck::cast_slice::<u8, FilmPixel>(&readback.slice(..).get_mapped_range())
        .iter()
        .map(|p| {
            let index = p.base_moments[1].to_bits();
            (index != u32::MAX).then_some((p.base_moments[0], index))
        })
        .collect();
    (hits, seconds)
}
fn packed_triangles(scene: &PackedScene) -> Vec<Triangle> {
    scene
        .triangles
        .iter()
        .map(|t| Triangle {
            positions: [t.p0, t.p1, t.p2].map(|p| [p[0], p[1], p[2]]),
            normals: [[0., 1., 0.]; 3],
            uv: [[0.; 2]; 3],
            uv1: None,
            colors: None,
            material: t.p0[3] as usize,
        })
        .collect()
}
/// GPU traversal finds the same closest accepted triangle as the CPU BVH for
/// camera, bounce and shadow rays, skipping cutouts, with the software BVH and,
/// where available, ray tracing hardware. With BEAVER_TRAVERSAL_PROPS,
/// BEAVER_TRAVERSAL_DETAIL and BEAVER_TRAVERSAL_EDGE it reports throughput on
/// larger scenes.
#[test]
#[ignore = "Requires a native compute GPU"]
fn native_traversal_matches_cpu_bvh() {
    let instance = wgpu::Instance::new(&instance_descriptor());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let context = device(super::device_limits(&adapter));
    let setting = |name: &str, default: usize| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let doc = traversal_scene(
        setting("BEAVER_TRAVERSAL_PROPS", 60),
        setting("BEAVER_TRAVERSAL_DETAIL", 24),
    );
    let assets = SceneAssets::new(&doc);
    let cancel = AtomicBool::new(false);
    let scene = PackedScene::new(&doc, &assets, None, false, false, &cancel)
        .unwrap()
        .unwrap();
    let triangles = packed_triangles(&scene);
    let bvh = crate::pathtrace::bvh::Bvh::build(&triangles, &cancel).unwrap();
    let rays = traversal_rays(&bvh, &triangles, setting("BEAVER_TRAVERSAL_EDGE", 96));
    let expected: Vec<Option<(f32, [V3; 3])>> = rays
        .iter()
        .map(|ray| {
            bvh.closest(
                &triangles,
                crate::pathtrace::bvh::Ray {
                    origin: ray.origin,
                    direction: ray.direction,
                },
                f32::INFINITY,
                |h| triangles[h.triangle].material == 0,
            )
            .map(|h| (h.distance, triangles[h.triangle].positions))
        })
        .collect();
    let mut runs = vec![("Software BVH", PROBE, scene, None::<Acceleration>)];
    if context.hardware.load(Ordering::Relaxed) {
        let hardware = PackedScene::new(&doc, &assets, None, false, true, &cancel)
            .unwrap()
            .unwrap();
        assert!(
            hardware.opaque_triangles > 0 && hardware.opaque_triangles < triangles.len() as u32
        );
        let start = Instant::now();
        let acceleration = context.build_acceleration(&hardware).unwrap();
        println!(
            "Acceleration structure built in {:.3} s",
            start.elapsed().as_secs_f64()
        );
        runs.push((
            "Ray tracing hardware",
            PROBE_HARDWARE,
            hardware,
            Some(acceleration),
        ));
    } else {
        println!("No ray tracing hardware on this device");
    }
    for (name, shader, packed, acceleration) in &runs {
        let (hits, seconds) = probe_hits(
            &context,
            packed,
            shader,
            &rays,
            acceleration.as_ref().map(|a| &a.tlas),
        );
        let mismatches = expected
            .iter()
            .zip(&hits)
            .filter(|(cpu, gpu)| match (cpu, gpu) {
                (None, None) => false,
                (Some((distance, positions)), Some((gpu_distance, index))) => {
                    let t = &packed.triangles[*index as usize];
                    let gpu_positions = [t.p0, t.p1, t.p2].map(|p| [p[0], p[1], p[2]]);
                    gpu_positions != *positions
                        && (distance - gpu_distance).abs() > 1e-5 * distance.max(1.)
                }
                _ => true,
            })
            .count();
        println!(
            "{name}: {} triangles, {} rays in {:.3} s ({:.2} Mrays/s), {mismatches} mismatches",
            triangles.len(),
            rays.len(),
            seconds,
            rays.len() as f64 / seconds / 1e6,
        );
        assert!(
            mismatches * 1000 <= rays.len(),
            "{name}: {mismatches} of {} rays differ",
            rays.len()
        );
    }
}

/// CPU path tracing of the cluttered traversal scene, writing linear RGBA to
/// BEAVER_RENDER_LINEAR for fixed-seed comparisons between BVH versions.
#[test]
#[ignore = "Benchmark; set BEAVER_RENDER_LINEAR to keep the image"]
fn cpu_traversal_scene_render() {
    let setting = |name: &str, default: usize| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let mut req = request(traversal_scene(
        setting("BEAVER_TRAVERSAL_PROPS", 60),
        setting("BEAVER_TRAVERSAL_DETAIL", 24),
    ));
    let size = setting("BEAVER_RENDER_WIDTH", 160);
    req.size = [size, size];
    req.samples = setting("BEAVER_RENDER_SAMPLES", 4) as u32;
    req.bounces = 4;
    req.options.key = 1.;
    req.options.fill = 0.3;
    req.options.ambient = 0.5;
    req.options.transparent = false;
    req.camera.distance = 1.2;
    let cancel = AtomicBool::new(false);
    let start = Instant::now();
    let scene = crate::render_job::prepare_scene(&req, &cancel)
        .unwrap()
        .unwrap();
    let prepare = start.elapsed().as_secs_f64();
    let mut film = Film::new(req.size[0], req.size[1]);
    let start = Instant::now();
    for _ in 0..req.samples {
        assert!(film.add_sample(&scene, &req.camera, &req.options, req.bounces, &cancel));
    }
    let trace = start.elapsed().as_secs_f64();
    println!(
        "CPU traversal scene: {} triangles, prepare {:.3} s, {} samples at {}x{} in {:.3} s",
        req.document.triangles.len(),
        prepare,
        req.samples,
        size,
        size,
        trace
    );
    if let Some(path) = std::env::var_os("BEAVER_RENDER_LINEAR") {
        let values: Vec<f32> = (0..req.size[0] * req.size[1])
            .flat_map(|i| film.linear_pixel(i, &req.options))
            .collect();
        std::fs::write(path, bytemuck::cast_slice(&values)).unwrap();
    }
}
