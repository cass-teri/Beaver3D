//! Portable wgpu compute path tracing. CPU material images are uploaded as
//! compact 8-bit or linear RGBA16F texels. GPUs with ray queries (Vulkan and
//! DX12 ray tracing hardware) traverse a hardware acceleration structure;
//! others, and paged scenes, use the shared software BVH.
use crate::pathtrace::fuzz_lut;
use crate::{
    assets::{ImageMap, SceneAssets},
    denoise::{self, Rect, RenderImages},
    document::*,
    pathtrace::{Film, FilmPixel, SceneGeometry, TraceScene, bvh::FlatNode, caustics},
    render_job::{PreviewCadence, export_preview_due, export_preview_region},
    viewport::{Camera, RenderOptions},
};
use bytemuck::{Pod, Zeroable};
use eframe::egui::{Color32, ColorImage};
use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use wgpu::util::DeviceExt;

mod paging;
#[cfg(target_os = "windows")]
mod shader_cache;
mod textures;
const SHADER: &str = include_str!(concat!(env!("OUT_DIR"), "/trace.wgsl"));
const PHOTON_SHADER: &str = include_str!(concat!(env!("OUT_DIR"), "/photons.wgsl"));
const HARDWARE_SHADER: &str = include_str!(concat!(env!("OUT_DIR"), "/trace_rt.wgsl"));
const HARDWARE_PHOTON_SHADER: &str = include_str!(concat!(env!("OUT_DIR"), "/photons_rt.wgsl"));
const RESOLVE_SHADER: &str = include_str!(concat!(env!("OUT_DIR"), "/resolve.wgsl"));
const ADAPTIVE_SHADER: &str = include_str!(concat!(env!("OUT_DIR"), "/adaptive.wgsl"));

/// A compute shader built against the shared trace bind group.
struct Shader {
    label: &'static str,
    source: &'static str,
    entry: &'static str,
}
const TRACE: Shader = Shader {
    label: "Beaver path tracer",
    source: SHADER,
    entry: "main",
};
const PHOTONS: Shader = Shader {
    label: "Beaver photon tracer",
    source: PHOTON_SHADER,
    entry: "trace_photons",
};
const TRACE_HARDWARE: Shader = Shader {
    label: "Beaver path tracer (ray tracing hardware)",
    source: HARDWARE_SHADER,
    entry: "main",
};
const PHOTONS_HARDWARE: Shader = Shader {
    label: "Beaver photon tracer (ray tracing hardware)",
    source: HARDWARE_PHOTON_SHADER,
    entry: "trace_photons",
};
const RESOLVE: Shader = Shader {
    label: "resolve_film",
    source: RESOLVE_SHADER,
    entry: "resolve_film",
};
const ADAPTIVE: Shader = Shader {
    label: "converge_groups",
    source: ADAPTIVE_SHADER,
    entry: "converge_groups",
};
#[derive(Clone, Copy)]
enum ShaderPhase {
    /// Creating the pipeline from cached DXIL; the driver finishes in seconds.
    Loading,
    /// Running the shader compiler; `cached` output is reused by later launches.
    Compiling { cached: bool },
}
struct ShaderBuildState {
    id: u64,
    label: &'static str,
    started: Instant,
    phase: ShaderPhase,
}
/// Pipeline builds in progress on any device, oldest first.
static SHADER_BUILDS: Mutex<Vec<ShaderBuildState>> = Mutex::new(Vec::new());

/// Reports a pipeline build through `shader_status` until dropped.
struct ShaderBuild(u64);
impl ShaderBuild {
    fn start(label: &'static str, phase: ShaderPhase) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut builds) = SHADER_BUILDS.lock() {
            builds.push(ShaderBuildState {
                id,
                label,
                started: Instant::now(),
                phase,
            });
        }
        Self(id)
    }
    fn set(&self, phase: ShaderPhase) {
        if let Ok(mut builds) = SHADER_BUILDS.lock()
            && let Some(build) = builds.iter_mut().find(|build| build.id == self.0)
        {
            build.phase = phase;
        }
    }
}
impl Drop for ShaderBuild {
    fn drop(&mut self) {
        if let Ok(mut builds) = SHADER_BUILDS.lock() {
            builds.retain(|build| build.id != self.0);
        }
    }
}

pub(crate) struct ShaderStatus {
    /// For example "Compiling GPU shaders · Beaver path tracer · 3:12".
    pub summary: String,
    pub detail: &'static str,
}
/// The oldest GPU pipeline build still running, if any. GPU renders wait for it.
pub(crate) fn shader_status() -> Option<ShaderStatus> {
    let builds = SHADER_BUILDS.lock().ok()?;
    let build = builds.first()?;
    let seconds = build.started.elapsed().as_secs();
    let (verb, detail) = match build.phase {
        ShaderPhase::Loading => ("Loading", "Loading the cached GPU shaders."),
        ShaderPhase::Compiling { cached: true } => (
            "Compiling",
            "GPU renders wait for the shader compiler after Beaver3D is installed or \
             updated. The compiled shaders are cached, so later launches skip this.",
        ),
        ShaderPhase::Compiling { cached: false } => (
            "Compiling",
            "GPU renders start when the shader compiler finishes.",
        ),
    };
    Some(ShaderStatus {
        summary: format!(
            "{verb} GPU shaders · {} · {}:{:02}",
            build.label,
            seconds / 60,
            seconds % 60
        ),
        detail,
    })
}

/// Camera/render state, scene storage and the read-write film, in binding order.
/// The DX12 shader cache derives its HLSL registers from this table.
const TRACE_BINDINGS: [wgpu::BindGroupLayoutEntry; 9] = {
    use wgpu::BufferBindingType::{Storage, Uniform};
    [
        buffer_entry(0, Uniform),
        buffer_entry(1, Storage { read_only: true }),
        buffer_entry(2, Storage { read_only: true }),
        buffer_entry(3, Storage { read_only: true }),
        buffer_entry(4, Storage { read_only: true }),
        buffer_entry(5, Storage { read_only: false }),
        buffer_entry(6, Storage { read_only: true }),
        buffer_entry(7, Storage { read_only: true }),
        buffer_entry(8, Storage { read_only: true }),
    ]
};
/// The trace bind group layout for the software BVH or ray tracing hardware.
fn trace_bindings(hardware: bool) -> Vec<wgpu::BindGroupLayoutEntry> {
    TRACE_BINDINGS
        .iter()
        .copied()
        .chain(hardware.then_some(ACCELERATION_BINDING))
        .collect()
}
/// Hardware traversal adds the scene's top-level acceleration structure to
/// the trace bind group, after `TRACE_BINDINGS`.
const ACCELERATION_BINDING: wgpu::BindGroupLayoutEntry = wgpu::BindGroupLayoutEntry {
    binding: 9,
    visibility: wgpu::ShaderStages::COMPUTE,
    ty: wgpu::BindingType::AccelerationStructure {
        vertex_return: false,
    },
    count: None,
};
const IN_FLIGHT: usize = 4;
/// Sample batches that take the GPU longer than this shrink, down to one sample
/// per submission. On the display GPU they share the UI's queue, so this also
/// keeps UI stalls short.
const GPU_BATCH_TARGET: Duration = Duration::from_millis(500);
/// Longest wait for any single GPU submission before treating the device as
/// stalled and falling back to the CPU. Paced sample batches stay far inside it,
/// so a slow but working device keeps rendering.
const GPU_WAIT_LIMIT: Duration = Duration::from_secs(30);
/// Video memory a hardware acceleration structure may need per triangle while it
/// is built: vertex input, the structure itself and build scratch, generously.
const ACCELERATION_BYTES_PER_TRIANGLE: u64 = 160;
const TILE: usize = 512;
/// Resident texture budget, also capped by the device's storage binding limit.
/// At 512 MiB the OpenPBR Playground's textures were resampled to about 43%
/// of their imported resolution on the GPU; 2 GiB keeps them close to the CPU
/// render. Scenes beyond it still shrink uniformly; a GPU budget pages instead.
const IMAGE_BUDGET: u64 = 2 * 1024 * 1024 * 1024;
use textures::WORD_BYTES;
const PHOTON_BATCH: u32 = 16_384;

pub(crate) fn instance_descriptor() -> wgpu::InstanceDescriptor {
    let descriptor = wgpu::InstanceDescriptor::from_env_or_default();
    #[cfg(target_os = "windows")]
    {
        let mut descriptor = descriptor;
        descriptor.backends = wgpu::Backends::DX12;
        // Keep API validation; shader debug output disables DXC optimization and
        // makes the full reference model prohibitively expensive to compile.
        descriptor.flags.remove(wgpu::InstanceFlags::DEBUG);
        descriptor.backend_options.dx12.shader_compiler = wgpu::Dx12Compiler::DynamicDxc {
            dxc_path: dxc_path().to_string_lossy().into_owned(),
            max_shader_model: wgpu::DxcShaderModel::V6_7,
        };
        descriptor
    }
    #[cfg(not(target_os = "windows"))]
    descriptor
}

/// The build script stages DXC beside the application. Cargo places test
/// binaries elsewhere, so they load the provisioned runtime; DXC 1.8.2505 uses
/// its internal validator and does not look for dxil.dll beside the binary.
#[cfg(target_os = "windows")]
fn dxc_path() -> std::path::PathBuf {
    let packaged = std::env::current_exe()
        .expect("Windows executable path")
        .with_file_name("dxcompiler.dll");
    #[cfg(test)]
    if !packaged.is_file() {
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else if cfg!(target_arch = "x86") {
            "x86"
        } else {
            "x64"
        };
        return std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".runtime/dxc/bin")
            .join(arch)
            .join("dxcompiler.dll");
    }
    packaged
}

/// Every Beaver3D device, including the display device eframe opens. DX12
/// devices also accept the trace pipelines as cached DXIL (see `shader_cache`).
pub fn device_descriptor(
    adapter: &wgpu::Adapter,
    label: &'static str,
) -> wgpu::DeviceDescriptor<'static> {
    let passthrough = wgpu::Features::EXPERIMENTAL_PASSTHROUGH_SHADERS;
    let cached_dxil = cfg!(target_os = "windows")
        && adapter.get_info().backend == wgpu::Backend::Dx12
        && adapter.features().contains(passthrough);
    let ray_queries = ray_queries(adapter);
    let mut required_features = wgpu::Features::empty();
    required_features.set(passthrough, cached_dxil);
    required_features.set(wgpu::Features::EXPERIMENTAL_RAY_QUERY, ray_queries);
    wgpu::DeviceDescriptor {
        label: Some(label),
        required_limits: device_limits(adapter),
        required_features,
        experimental_features: if cached_dxil || ray_queries {
            // SAFETY: the only passthrough shaders are DXIL that shader_cache
            // compiles from naga's HLSL for the matching pipeline layout. Ray
            // queries only read acceleration structures built here from the
            // packed scene triangles, and are used only after the build completes.
            unsafe { wgpu::ExperimentalFeatures::enabled() }
        } else {
            wgpu::ExperimentalFeatures::disabled()
        },
        ..Default::default()
    }
}

/// Whether devices on `adapter` trace with ray tracing hardware. Set
/// `BEAVER_RAY_TRACING=0` to keep the software BVH, for comparisons.
pub(crate) fn ray_queries(adapter: &wgpu::Adapter) -> bool {
    adapter
        .features()
        .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
        && std::env::var("BEAVER_RAY_TRACING").map_or(true, |value| value.trim() != "0")
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Parameters {
    resolution: [u32; 4],
    tile: [u32; 4],
    scene: [u32; 4], // record denoising moments, BVH node count, environment offset, has environment
    camera: [f32; 4],
    camera_target: [f32; 4],
    pan: [f32; 4],
    light: [f32; 4],
    key_direction: [f32; 4],
    fill_direction: [f32; 4],
    key_color: [f32; 4],
    fill_color: [f32; 4],
    rim_direction: [f32; 4],
    rim_color: [f32; 4],
    background: [f32; 4],
    environment: [f32; 4],
    environment_size: [u32; 4],
    atmosphere: [f32; 2],
    shader_style: u32,
    toon_shadow_ambient: f32,
    shader_ramp: [f32; 4],
    paint_shadows: [f32; 4],
    paint_highlights: [f32; 4],
    paint_weights: [[f32; 4]; 2],
    optics: [f32; 4],
    environment_axes: [[f32; 4]; 3],
    photon_state: [u32; 4], // launched, stored, depth limit, dispatch offset
    photon_settings: [f32; 4],
    photon_guide: [f32; 4],
    lobe_depth: [u32; 4],
    transport: [f32; 4],
    filter: [f32; 4],
    volume: [f32; 4],
    sampling: [u32; 4], // frame seed, coherent ratio bits, texture page table offset, replay flag
    dispatch: [u32; 4], // allocated lanes, active lanes, adaptive stats offset, resolved film offset
    adaptive: [f32; 4], // noise threshold, minimum samples, group size (zero disables), exposure
}
// Two FilmPixel slots store one photon. The map precedes tile radiance
// in the shared storage buffer, conserving a compute storage binding.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuPhoton {
    position_material: [f32; 4],
    normal_valid: [f32; 4],
    _position_padding: [f32; 4],
    incoming_key: [f32; 4],
    power: [f32; 4],
    _incoming_padding: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuTriangle {
    p0: [f32; 4],
    p1: [f32; 4],
    p2: [f32; 4],
    n0: [f32; 4],
    n1: [f32; 4],
    n2: [f32; 4],
    uv0: [f32; 4],
    uv1: [f32; 4],
    uv2: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuMap {
    info: [u32; 4],
    transform: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuMaterial {
    reference: [[f32; 4]; 21],
    base: [f32; 4],
    surface: [f32; 4],
    normal: [f32; 4],
    emission: [f32; 4],
    specular: [f32; 4],
    physical: [f32; 4],
    transmission: [f32; 4],
    volume: [f32; 4],
    coat: [f32; 4],
    coat_color: [f32; 4],
    fuzz: [f32; 4],
    fuzz_color: [f32; 4],
    subsurface: [f32; 4],
    subsurface_color: [f32; 4],
    optical: [f32; 4],
    scatter: [f32; 4],
    surface_tangent: [f32; 4],
    coat_normal: [f32; 4],
    coat_tangent: [f32; 4],
    photon: [u32; 4],
    paint: [f32; 4],
    maps: [GpuMap; crate::assets::SURFACE_MAPS.len()],
}
/// `photon[1]` bit 0: rays stop at this material without reading its maps (it is
/// neither a light nor a plate, and has full opacity with no opacity map). Bit 1:
/// it also has no transmission, so legacy alpha shadows stop there too.
const SOLID: u32 = 1;
const SOLID_FOR_ALPHA_SHADOWS: u32 = 2;
impl GpuMaterial {
    fn traversal_flags(&self) -> u32 {
        let opacity_map = self.maps[4].info[1] > 0 && self.maps[4].info[2] > 0;
        // Lights (1) and plates (2) have their own visibility rules. NaN is not solid.
        let kind = self.physical[2];
        let opaque = self.surface[1] >= 1.;
        if kind == 1. || kind == 2. || !opaque || opacity_map {
            return 0;
        }
        if self.transmission[0] == 0. {
            SOLID | SOLID_FOR_ALPHA_SHADOWS
        } else {
            SOLID
        }
    }
}
fn four(v: V3, w: f32) -> [f32; 4] {
    [v[0], v[1], v[2], w]
}
/// Light groups travel in the emitter buffer as three 16-byte records:
/// (first entry, centre), (entry count, radius, power), (planar flag, normal).
fn light_group_records(
    groups: &[crate::emitters::Group],
) -> impl Iterator<Item = crate::emitters::Emitter> + '_ {
    use crate::emitters::Emitter;
    groups.iter().flat_map(|g| {
        let planar = dot(g.normal, g.normal) > 0.5;
        [
            Emitter {
                triangle: g.first,
                cdf: g.center[0],
                area_pdf: g.center[1],
                padding: g.center[2],
            },
            Emitter {
                triangle: g.count,
                cdf: g.radius,
                area_pdf: g.power,
                padding: 0.,
            },
            Emitter {
                triangle: u32::from(planar),
                cdf: g.normal[0],
                area_pdf: g.normal[1],
                padding: g.normal[2],
            },
        ]
    })
}
struct PackedScene<'a> {
    triangles: Vec<GpuTriangle>,
    /// Global power-ordered emitters, then the same emitters ordered by light
    /// group, then three records per group (see `light_group_records`).
    emitters: Vec<crate::emitters::Emitter>,
    emitter_count: u32,
    light_groups: u32,
    environment_cdf: Vec<crate::environment_sampling::Cell>,
    environment_grid: [u32; 2],
    /// Software BVH nodes; empty with hardware traversal.
    nodes: Vec<FlatNode>,
    /// With hardware traversal, the leading triangles whose materials stop every ray.
    opaque_triangles: u32,
    hardware: bool,
    materials: Vec<GpuMaterial>,
    images: Vec<Cow<'a, ImageMap>>,
    image_formats: Vec<textures::Format>,
    environment: [u32; 4],
    image_bytes: u64,
    guide_scene: Option<TraceScene>,
}
impl<'a> PackedScene<'a> {
    fn new(
        doc: &Document,
        assets: &'a SceneAssets,
        image_budget: Option<u64>,
        prepare_guides: bool,
        hardware: bool,
        cancel: &AtomicBool,
    ) -> Result<Option<Self>, String> {
        doc.validate()?;
        let bounds = doc.bounds();
        let (_, extent) = bounds;
        let Some(geometry) = SceneGeometry::new(doc, assets, bounds, cancel) else {
            return Ok(None);
        };
        let (mut nodes, indices) = geometry.bvh.flattened();
        if hardware {
            // The acceleration structure replaces the BVH on the GPU.
            nodes = Vec::new();
        }
        let mut images = vec![];
        let mut identities = HashMap::new();
        let mut add_image = |image: &'a ImageMap| -> u32 {
            let identity = image as *const ImageMap as usize;
            *identities.entry(identity).or_insert_with(|| {
                images.push(Cow::Borrowed(image));
                images.len() as u32 - 1
            })
        };
        let default = GpuMap {
            info: [0, 0, 0, 4],
            transform: [1., 1., 0., 0.],
        };
        let mut materials: Vec<GpuMaterial> = doc
            .materials
            .iter()
            .enumerate()
            .map(|(index, m)| {
                let maps = std::array::from_fn(|slot| {
                    let key = crate::assets::SURFACE_MAPS[slot].0;
                    if let Some(map) = assets.materials.get(index).and_then(|m| m.get(key)) {
                        let (image, flags, transform) = map.gpu_binding();
                        let layer = add_image(image);
                        GpuMap {
                            info: [layer, image.width as u32, image.height as u32, flags],
                            transform,
                        }
                    } else {
                        default
                    }
                });
                let vector = |key: &str| {
                    four(
                        input(m, key, [1.; 3]),
                        if m["inputs"][key].is_object() { 1. } else { 0. },
                    )
                };
                GpuMaterial {
                    reference: crate::openpbr::Inputs::from_material(
                        m,
                        |_| [1.; 3],
                        [0., 0., 1.],
                        [1., 0., 0.],
                        [0., 0., 1.],
                        [1., 0., 0.],
                        extent * 50.,
                    )
                    .p,
                    base: four(
                        input(m, "base_color", [0.8; 3]),
                        input(m, "base_metalness", [0.; 3])[0],
                    ),
                    surface: [
                        input(m, "specular_roughness", [0.3; 3])[0],
                        input(m, "geometry_opacity", [1.; 3])[0],
                        if assets
                            .materials
                            .get(index)
                            .and_then(|m| m.get("geometry_normal"))
                            .is_some()
                        {
                            1.
                        } else {
                            0.
                        },
                        input(m, "specular_roughness_anisotropy", [0.; 3])[0],
                    ],
                    normal: four(
                        input(m, "geometry_normal", [1.; 3]),
                        input(m, "transmission_dispersion_abbe_number", [20.; 3])[0],
                    ),
                    emission: four(
                        input(m, "emission_color", [1.; 3]),
                        input(m, "emission_luminance", [0.; 3])[0].max(0.),
                    ),
                    specular: four(
                        input(m, "specular_color", [1.; 3]),
                        input(m, "specular_weight", [1.; 3])[0],
                    ),
                    physical: [
                        input(m, "specular_ior", [1.5; 3])[0],
                        input(m, "base_weight", [1.; 3])[0],
                        if crate::plates::is_plate(m) {
                            2.
                        } else if m["beaverAnalyticLight"].as_bool().unwrap_or(false) {
                            1.
                        } else {
                            0.
                        },
                        if m["inputs"]["geometry_normal"].is_object() {
                            1.
                        } else {
                            0.
                        },
                    ],
                    transmission: [
                        input(m, "transmission_weight", [0.; 3])[0],
                        input(m, "transmission_depth", [0.; 3])[0]
                            * doc
                                .usd
                                .as_ref()
                                .and_then(|u| u["metersPerUnit"].as_f64())
                                .unwrap_or(1.) as f32
                            * 2.
                            / extent,
                        input(m, "geometry_thin_walled", [0.; 3])[0],
                        doc.glass_frosting(m),
                    ],
                    volume: four(
                        input(m, "transmission_color", [1.; 3]),
                        input(m, "coat_weight", [0.; 3])[0],
                    ),
                    coat: [
                        input(m, "coat_ior", [1.6; 3])[0],
                        input(m, "coat_roughness", [0.; 3])[0],
                        input(m, "coat_roughness_anisotropy", [0.; 3])[0],
                        input(m, "coat_darkening", [1.; 3])[0],
                    ],
                    coat_color: four(input(m, "coat_color", [1.; 3]), 0.),
                    fuzz: [
                        input(m, "fuzz_weight", [0.; 3])[0],
                        input(m, "fuzz_roughness", [0.5; 3])[0],
                        input(m, "base_diffuse_roughness", [0.; 3])[0],
                        input(m, "subsurface_scatter_anisotropy", [0.; 3])[0],
                    ],
                    fuzz_color: four(input(m, "fuzz_color", [1.; 3]), 0.),
                    subsurface: four(
                        input(m, "subsurface_radius_scale", [1., 0.5, 0.25]),
                        input(m, "subsurface_radius", [1.; 3])[0] * 0.01 * (2. / extent),
                    ),
                    subsurface_color: four(
                        input(m, "subsurface_color", [0.8; 3]),
                        input(m, "subsurface_weight", [0.; 3])[0],
                    ),
                    scatter: four(
                        input(m, "transmission_scatter", [0.; 3]),
                        input(m, "transmission_scatter_anisotropy", [0.; 3])[0],
                    ),
                    optical: [
                        input(m, "thin_film_weight", [0.; 3])[0],
                        input(m, "thin_film_thickness", [0.5; 3])[0],
                        input(m, "thin_film_ior", [1.4; 3])[0],
                        input(m, "transmission_dispersion_scale", [0.; 3])[0],
                    ],
                    surface_tangent: vector("geometry_tangent"),
                    coat_normal: vector("geometry_coat_normal"),
                    coat_tangent: vector("geometry_coat_tangent"),
                    photon: [u32::from(caustics::participates(m)), 0, 0, 0],
                    paint: four(crate::shader_presets::paint_material(m), 0.),
                    maps,
                }
            })
            .collect();
        for material in &mut materials {
            material.photon[1] = material.traversal_flags();
        }
        let distribution = &geometry.emitters;
        // Hardware traversal commits triangles of materials that stop every ray
        // without running a shader: pack them first (BVH order within each
        // class keeps neighbours together), then the triangles it must offer
        // to accept_hit. The software BVH needs its own leaf order.
        let always_opaque = |index: &usize| {
            materials
                .get(geometry.triangles[*index].material)
                .is_some_and(|m| m.photon[1] == SOLID | SOLID_FOR_ALPHA_SHADOWS)
        };
        let order: Vec<usize> = if hardware {
            indices
                .iter()
                .copied()
                .filter(always_opaque)
                .chain(indices.iter().copied().filter(|i| !always_opaque(i)))
                .collect()
        } else {
            indices.to_vec()
        };
        let opaque_triangles = if hardware {
            indices.iter().filter(|i| always_opaque(i)).count() as u32
        } else {
            0
        };
        let mut reverse = vec![0u32; order.len()];
        for (new, old) in order.iter().enumerate() {
            reverse[*old] = new as u32;
        }
        let emitter_count = distribution.entries.len() as u32;
        let light_groups = distribution.groups.len() as u32;
        let emitters = distribution
            .entries
            .iter()
            .chain(&distribution.group_entries)
            .map(|e| crate::emitters::Emitter {
                triangle: reverse[e.triangle as usize],
                ..*e
            })
            .chain(light_group_records(&distribution.groups))
            .collect();
        let triangles = order
            .iter()
            .map(|index| {
                let t = &geometry.triangles[*index];
                let uv1 = t.uv1.unwrap_or(t.uv);
                let uv = |i: usize| [t.uv[i][0], t.uv[i][1], uv1[i][0], uv1[i][1]];
                let colors = t.colors.unwrap_or([0xffffff; 3]);
                GpuTriangle {
                    p0: four(t.positions[0], t.material as f32),
                    p1: four(t.positions[1], distribution.area_pdfs[*index]),
                    // Bit 0: vertex paint. Higher bits: light group + 1.
                    p2: four(
                        t.positions[2],
                        (u32::from(t.colors.is_some())
                            + 2 * distribution
                                .triangle_groups
                                .get(*index)
                                .map_or(0, |g| g.wrapping_add(1))) as f32,
                    ),
                    n0: four(t.normals[0], colors[0] as f32),
                    n1: four(t.normals[1], colors[1] as f32),
                    n2: four(t.normals[2], colors[2] as f32),
                    uv0: uv(0),
                    uv1: uv(1),
                    uv2: uv(2),
                }
            })
            .collect();
        let mut environment = assets.environment.as_ref().map_or([0, 1, 1, 0], |env| {
            let source = env.source();
            [
                add_image(source),
                source.width as u32,
                source.height as u32,
                1,
            ]
        });
        let image_formats: Vec<_> = images
            .iter()
            .enumerate()
            .map(|(index, image)| {
                if environment[3] > 0 && index == environment[0] as usize {
                    textures::Format::Float
                } else {
                    textures::Format::for_image(image)
                }
            })
            .collect();
        // Offsets and paging address u32 words. Account for each image's actual
        // format before deciding whether imported textures need downscaling.
        let word_budget = image_budget.map_or(u64::from(u32::MAX), |budget| {
            budget.min(IMAGE_BUDGET) / WORD_BYTES
        });
        if word_budget
            < image_formats
                .iter()
                .map(|format| format.words(1) as u64)
                .sum::<u64>()
                .max(1)
        {
            return Err("GPU image budget cannot fit one texel per image".into());
        }
        let words_at = |scale: f64| {
            images
                .iter()
                .zip(&image_formats)
                .map(|(image, format)| {
                    let [width, height] = image.scaled_dimensions(scale);
                    format.words(width * height) as u64
                })
                .sum::<u64>()
        };
        if words_at(1.) > word_budget {
            if image_budget.is_none() {
                return Err("GPU scene exceeds the virtual texture address space".into());
            }
            let (mut low, mut high) = (0., 1.);
            for _ in 0..24 {
                let scale = (low + high) * 0.5;
                if words_at(scale) <= word_budget {
                    low = scale;
                } else {
                    high = scale;
                }
            }
            for image in &mut images {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(None);
                }
                if image.scaled_dimensions(low) != [image.width, image.height] {
                    *image = Cow::Owned(image.resized(low));
                }
            }
        }
        let mut words = 0;
        let offsets: Vec<_> = images
            .iter()
            .zip(&image_formats)
            .map(|(image, format)| {
                let offset = words;
                words += format.words(image.texel_count()) as u32;
                offset
            })
            .collect();
        for material in &mut materials {
            for map in &mut material.maps {
                if map.info[1] > 0 {
                    let index = map.info[0] as usize;
                    let image = &images[index];
                    map.info[3] |= (image_formats[index] as u32) << 11;
                    map.info[..3].copy_from_slice(&[
                        offsets[index],
                        image.width as u32,
                        image.height as u32,
                    ]);
                }
            }
        }
        let environment_index = environment[0] as usize;
        if environment[3] > 0 {
            let image = &images[environment_index];
            environment[..3].copy_from_slice(&[
                offsets[environment_index],
                image.width as u32,
                image.height as u32,
            ]);
            environment[3] |= (image_formats[environment_index] as u32) << 11;
        }
        let image_bytes = u64::from(words.max(1)) * WORD_BYTES;
        let (environment_cdf, environment_grid) = if environment[3] > 0 {
            let distribution =
                crate::environment_sampling::Distribution::new(&images[environment_index]);
            let grid = [distribution.width as u32, distribution.height as u32];
            (distribution.cells, grid)
        } else {
            (Vec::new(), [1, 1])
        };
        let guide_scene =
            prepare_guides.then(|| TraceScene::from_geometry(doc, assets.clone(), geometry));
        Ok(Some(Self {
            environment_cdf,
            environment_grid,
            emitters,
            emitter_count,
            light_groups,
            triangles,
            nodes,
            opaque_triangles,
            hardware,
            materials,
            images,
            image_formats,
            environment,
            image_bytes,
            guide_scene,
        }))
    }
    /// `params.scene.y`: BVH nodes, or with hardware traversal the leading
    /// opaque triangles (see hardware_traversal.wgsl).
    fn traversal_count(&self) -> u32 {
        if self.hardware {
            self.opaque_triangles
        } else {
            self.nodes.len() as u32
        }
    }
    fn scene_storage_sizes(&self) -> [usize; 5] {
        [
            self.triangles.len() * std::mem::size_of::<GpuTriangle>(),
            self.nodes.len() * std::mem::size_of::<FlatNode>(),
            self.materials.len() * std::mem::size_of::<GpuMaterial>(),
            self.emitters.len() * std::mem::size_of::<crate::emitters::Emitter>(),
            self.environment_cdf.len() * std::mem::size_of::<crate::environment_sampling::Cell>(),
        ]
    }

    fn check_limits(&self, limits: &wgpu::Limits, paged: bool) -> Result<(), String> {
        let sizes = self.scene_storage_sizes();
        // Triangle data can be paged. The BVH and other scene buffers stay bound.
        for &bytes in &sizes[usize::from(paged)..] {
            if bytes as u64 > limits.max_storage_buffer_binding_size as u64
                || bytes as u64 > limits.max_buffer_size
            {
                return Err(format!(
                    "Scene buffer requires {:.1} MiB; GPU device permits {:.1} MiB",
                    bytes as f64 / 1048576.,
                    (limits.max_storage_buffer_binding_size as u64).min(limits.max_buffer_size)
                        as f64
                        / 1048576.
                ));
            }
        }
        Ok(())
    }
}
pub(crate) struct RenderDevice {
    pub id: String,
    pub name: String,
    adapter: wgpu::Adapter,
    context: Mutex<Option<Arc<GpuContext>>>,
}

impl RenderDevice {
    pub fn available(
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        adapters: &[wgpu::Adapter],
    ) -> Vec<Arc<Self>> {
        let mut devices = Vec::new();
        let mut occurrences = HashMap::new();
        let primary_info = adapter.get_info();
        let primary_index = adapters
            .iter()
            .position(|candidate| candidate == adapter)
            .or_else(|| {
                let mut matching = adapters
                    .iter()
                    .enumerate()
                    .filter(|(_, candidate)| candidate.get_info() == primary_info);
                let (index, _) = matching.next()?;
                matching.next().is_none().then_some(index)
            });
        let ambiguous_primary = primary_index.is_none()
            && adapters
                .iter()
                .any(|candidate| candidate.get_info() == primary_info);
        let enumerated = adapters
            .iter()
            .enumerate()
            .filter(|(index, _)| Some(*index) != primary_index)
            .map(|(_, adapter)| (adapter, false));
        for (candidate, primary) in std::iter::once((adapter, true)).chain(enumerated) {
            let info = candidate.get_info();
            if info.device_type == wgpu::DeviceType::Cpu
                || !candidate
                    .get_downlevel_capabilities()
                    .flags
                    .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
                || candidate.limits().max_storage_buffers_per_shader_stage < 8
            {
                continue;
            }
            let (id, name) = if primary && ambiguous_primary {
                (
                    "auto".to_owned(),
                    format!("{} ({:?})", info.name, info.backend),
                )
            } else {
                let key = format!(
                    "{:?}/{:x}/{:x}/{}",
                    info.backend, info.vendor, info.device, info.name
                );
                let number = occurrences.entry(key.clone()).or_insert(0);
                *number += 1;
                (
                    format!("gpu/{key}/{number}"),
                    format!("{} ({:?}, {})", info.name, info.backend, number),
                )
            };
            devices.push(Arc::new(Self {
                id,
                name,
                adapter: candidate.clone(),
                context: Mutex::new(
                    primary.then(|| Arc::new(GpuContext::new(device.clone(), queue.clone(), info))),
                ),
            }));
        }
        devices
    }

    pub fn context(&self) -> Result<Arc<GpuContext>, String> {
        let mut cached = self
            .context
            .lock()
            .map_err(|_| "GPU device lock is unavailable")?;
        if let Some(context) = cached.as_ref() {
            return Ok(context.clone());
        }
        let (device, queue) = pollster::block_on(
            self.adapter
                .request_device(&device_descriptor(&self.adapter, "Beaver3D render device")),
        )
        .map_err(|error| format!("Could not open {}: {error}", self.name))?;
        let context = Arc::new(GpuContext::new(device, queue, self.adapter.get_info()));
        *cached = Some(context.clone());
        Ok(context)
    }

    /// Builds render pipelines in the background so the first render after launch
    /// does not wait for shader compilation. Devices are warmed in order; on DX12
    /// later ones load the DXIL the first one cached.
    pub(crate) fn warm_pipelines(devices: Vec<Arc<Self>>, photons: bool) {
        if devices.is_empty() {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("beaver-pipeline-warmup".into())
            .spawn(move || {
                for device in devices {
                    if let Err(error) = device.context().and_then(|gpu| gpu.warm(photons)) {
                        eprintln!("GPU pipeline warm-up on {}: {error}", device.name);
                    }
                }
            });
        if let Err(error) = spawned {
            eprintln!("GPU pipeline warm-up: {error}");
        }
    }
}

struct TileOutput<'a, P> {
    image: ColorImage,
    raw_image: Option<ColorImage>,
    alpha: Option<&'a mut [u8]>,
    linear: Option<&'a mut [[f32; 4]]>,
    work: u64,
    last_publication: Option<Instant>,
    progress: P,
}

/// A scene's acceleration structure; the TLAS keeps its BLAS alive too.
struct Acceleration {
    _blas: wgpu::Blas,
    tlas: wgpu::Tlas,
}
/// The pipelines for one traversal: software BVH or ray tracing hardware.
/// Both share the trace bind group; hardware adds its acceleration structure.
#[derive(Default)]
struct Pipelines {
    trace: Mutex<Option<(wgpu::ComputePipeline, wgpu::BindGroupLayout)>>,
    photon: Mutex<Option<wgpu::ComputePipeline>>,
    resolve: Mutex<Option<wgpu::ComputePipeline>>,
    adaptive: Mutex<Option<wgpu::ComputePipeline>>,
}
pub struct GpuContext {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// Indexed by `usize::from(hardware)`.
    pipelines: [Pipelines; 2],
    /// Ray tracing hardware is available and has not failed on this device.
    hardware: AtomicBool,
    serial: Mutex<()>,
    /// Sample batches submitted without waiting, oldest first, with their sample
    /// counts. They live on the context so work left queued by a cancelled or
    /// failed job is settled by the next job one batch at a time, not inside a
    /// single longer wait.
    queued: Mutex<VecDeque<(wgpu::SubmissionIndex, u32)>>,
    pub name: String,
    /// Native tests stand in for a small video memory budget.
    #[cfg(test)]
    test_free_video_memory: Mutex<Option<u64>>,
}
impl GpuContext {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, info: wgpu::AdapterInfo) -> Self {
        let hardware = device
            .features()
            .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY);
        Self {
            device,
            queue,
            pipelines: Default::default(),
            hardware: AtomicBool::new(hardware),
            serial: Mutex::new(()),
            queued: Mutex::new(VecDeque::new()),
            #[cfg(test)]
            test_free_video_memory: Mutex::new(None),
            name: format!(
                "GPU / {:?} / {}{}",
                info.backend,
                info.name,
                if hardware {
                    " / ray tracing hardware"
                } else {
                    ""
                }
            ),
        }
    }
    /// Stop using ray tracing hardware after it failed, keeping the software BVH.
    fn disable_hardware(&self, error: &str) {
        if self.hardware.swap(false, Ordering::Relaxed) {
            eprintln!(
                "Ray tracing hardware unavailable on {}, using the software BVH: {error}",
                self.name
            );
        }
    }
    fn check<T>(&self, action: impl FnOnce() -> T) -> Result<T, String> {
        self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        self.device.push_error_scope(wgpu::ErrorFilter::Internal);
        self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let value = action();
        let mut errors = vec![];
        for _ in 0..3 {
            if let Some(error) = pollster::block_on(self.device.pop_error_scope()) {
                errors.push(error.to_string());
            }
        }
        if errors.is_empty() {
            Ok(value)
        } else {
            Err(errors.join("; "))
        }
    }
    fn pipeline(
        &self,
        hardware: bool,
    ) -> Result<(wgpu::ComputePipeline, wgpu::BindGroupLayout), String> {
        let mut cache = self.pipelines[usize::from(hardware)]
            .trace
            .lock()
            .map_err(|_| "GPU pipeline cache is unavailable")?;
        if let Some(pipeline) = cache.as_ref() {
            return Ok(pipeline.clone());
        }
        let entries = trace_bindings(hardware);
        let layout = self.check(|| {
            self.device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("Trace inputs"),
                    entries: &entries,
                })
        })?;
        let shader = if hardware { &TRACE_HARDWARE } else { &TRACE };
        let result = (self.compute_pipeline(shader, &layout)?, layout);
        *cache = Some(result.clone());
        Ok(result)
    }
    fn photon_pipeline(
        &self,
        hardware: bool,
        layout: &wgpu::BindGroupLayout,
    ) -> Result<wgpu::ComputePipeline, String> {
        let shader = if hardware {
            &PHOTONS_HARDWARE
        } else {
            &PHOTONS
        };
        self.cached_pipeline(
            shader,
            layout,
            &self.pipelines[usize::from(hardware)].photon,
        )
    }
    fn resolve_pipeline(
        &self,
        hardware: bool,
        layout: &wgpu::BindGroupLayout,
    ) -> Result<wgpu::ComputePipeline, String> {
        self.cached_pipeline(
            &RESOLVE,
            layout,
            &self.pipelines[usize::from(hardware)].resolve,
        )
    }
    fn adaptive_pipeline(
        &self,
        hardware: bool,
        layout: &wgpu::BindGroupLayout,
    ) -> Result<wgpu::ComputePipeline, String> {
        self.cached_pipeline(
            &ADAPTIVE,
            layout,
            &self.pipelines[usize::from(hardware)].adaptive,
        )
    }

    fn cached_pipeline(
        &self,
        shader: &Shader,
        layout: &wgpu::BindGroupLayout,
        cache: &Mutex<Option<wgpu::ComputePipeline>>,
    ) -> Result<wgpu::ComputePipeline, String> {
        let mut cached = cache
            .lock()
            .map_err(|_| "GPU pipeline cache is unavailable")?;
        if let Some(pipeline) = cached.as_ref() {
            return Ok(pipeline.clone());
        }
        let pipeline = self.compute_pipeline(shader, layout)?;
        *cached = Some(pipeline.clone());
        Ok(pipeline)
    }

    /// On DX12, prefer cached DXIL: wgpu would otherwise run the full DXC
    /// optimization of the shader again on every launch.
    fn compute_pipeline(
        &self,
        shader: &Shader,
        layout: &wgpu::BindGroupLayout,
    ) -> Result<wgpu::ComputePipeline, String> {
        let create = |module: &wgpu::ShaderModule| {
            let pipeline_layout =
                self.device
                    .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some(shader.label),
                        bind_group_layouts: &[layout],
                        push_constant_ranges: &[],
                    });
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(shader.label),
                    layout: Some(&pipeline_layout),
                    module,
                    entry_point: Some(shader.entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
        };
        let build = ShaderBuild::start(shader.label, ShaderPhase::Loading);
        #[cfg(target_os = "windows")]
        match self.check(|| shader_cache::load(&self.device, shader, &build)) {
            Ok(Ok(Some(cached))) => match self.check(|| create(&cached.module)) {
                Ok(pipeline) => return Ok(pipeline),
                Err(error) => {
                    cached.discard();
                    eprintln!("Cached DXIL for {} was rejected: {error}", shader.label);
                }
            },
            Ok(Ok(None)) => {}
            Ok(Err(error)) | Err(error) => {
                eprintln!("Cached DXIL for {} is unavailable: {error}", shader.label);
            }
        }
        build.set(ShaderPhase::Compiling { cached: false });
        self.check(|| {
            create(
                &self
                    .device
                    .create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some(shader.label),
                        source: wgpu::ShaderSource::Wgsl(shader.source.into()),
                    }),
            )
        })
    }

    /// The scene's acceleration structure for ray tracing hardware, built and
    /// complete before tracing. One geometry holds the leading triangles whose
    /// materials stop every ray, marked opaque; the other holds the rest, which
    /// the shader accepts or skips (hardware_traversal.wgsl).
    fn build_acceleration(&self, scene: &PackedScene) -> Result<Acceleration, String> {
        let count = scene.triangles.len() as u32;
        let opaque = scene.opaque_triangles;
        let classes: Vec<(u32, u32, wgpu::AccelerationStructureGeometryFlags)> = [
            (0, opaque, wgpu::AccelerationStructureGeometryFlags::OPAQUE),
            (
                opaque,
                count - opaque,
                // Stochastic opacity must draw once per triangle.
                wgpu::AccelerationStructureGeometryFlags::NO_DUPLICATE_ANY_HIT_INVOCATION,
            ),
        ]
        .into_iter()
        .filter(|class| class.1 > 0)
        .collect();
        let sizes: Vec<wgpu::BlasTriangleGeometrySizeDescriptor> = classes
            .iter()
            .map(
                |&(_, triangles, flags)| wgpu::BlasTriangleGeometrySizeDescriptor {
                    vertex_format: wgpu::VertexFormat::Float32x3,
                    vertex_count: 3 * triangles,
                    index_format: None,
                    index_count: None,
                    flags,
                },
            )
            .collect();
        let positions: Vec<[f32; 3]> = scene
            .triangles
            .iter()
            .flat_map(|t| [t.p0, t.p1, t.p2].map(|p| [p[0], p[1], p[2]]))
            .collect();
        let (acceleration, submission) = self.check(|| {
            let vertices = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Acceleration structure vertices"),
                    contents: bytemuck::cast_slice(&positions),
                    usage: wgpu::BufferUsages::BLAS_INPUT,
                });
            let blas = self.device.create_blas(
                &wgpu::CreateBlasDescriptor {
                    label: Some("Scene triangles"),
                    flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
                    update_mode: wgpu::AccelerationStructureUpdateMode::Build,
                },
                wgpu::BlasGeometrySizeDescriptors::Triangles {
                    descriptors: sizes.clone(),
                },
            );
            let mut tlas = self.device.create_tlas(&wgpu::CreateTlasDescriptor {
                label: Some("Scene"),
                max_instances: 1,
                flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
                update_mode: wgpu::AccelerationStructureUpdateMode::Build,
            });
            const IDENTITY: [f32; 12] = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.];
            tlas[0] = Some(wgpu::TlasInstance::new(&blas, IDENTITY, 0, 0xff));
            let geometries = classes
                .iter()
                .zip(&sizes)
                .map(|(&(first, _, _), size)| wgpu::BlasTriangleGeometry {
                    size,
                    vertex_buffer: &vertices,
                    first_vertex: 3 * first,
                    vertex_stride: size_of::<[f32; 3]>() as u64,
                    index_buffer: None,
                    first_index: None,
                    transform_buffer: None,
                    transform_buffer_offset: None,
                })
                .collect();
            let mut encoder = self.device.create_command_encoder(&Default::default());
            encoder.build_acceleration_structures(
                [&wgpu::BlasBuildEntry {
                    blas: &blas,
                    geometry: wgpu::BlasGeometries::TriangleGeometries(geometries),
                }],
                [&tlas],
            );
            let submission = self.queue.submit([encoder.finish()]);
            (Acceleration { _blas: blas, tlas }, submission)
        })?;
        self.wait(submission)?;
        Ok(acceleration)
    }

    /// Builds the pipelines every render uses, plus photon tracing on request.
    /// Each build holds `serial`: wgpu error scopes are shared by the whole
    /// device, so they must not interleave with a render job's.
    fn warm(&self, photons: bool) -> Result<(), String> {
        let serial = || {
            self.serial
                .lock()
                .map_err(|_| "GPU worker lock is unavailable")
        };
        let mut hardware = self.hardware.load(Ordering::Relaxed);
        let layout = {
            let _serial = serial()?;
            match self.pipeline(hardware) {
                Ok((_, layout)) => layout,
                Err(error) if hardware => {
                    self.disable_hardware(&error);
                    hardware = false;
                    self.pipeline(false)?.1
                }
                Err(error) => return Err(error),
            }
        };
        {
            let _serial = serial()?;
            self.resolve_pipeline(hardware, &layout)?;
        }
        {
            let _serial = serial()?;
            self.adaptive_pipeline(hardware, &layout)?;
        }
        if photons {
            let _serial = serial()?;
            self.photon_pipeline(hardware, &layout)?;
        }
        Ok(())
    }

    /// Waits for `index`, which must be the newest submission, after settling
    /// every queued batch before it.
    fn wait(&self, index: wgpu::SubmissionIndex) -> Result<(), String> {
        self.settle(0)?;
        self.wait_for(index)
    }

    /// The limit detects a stalled device. It applies to one submission at a
    /// time: a wait that also covered several queued sample batches could exceed
    /// it while every batch was still progressing normally.
    fn wait_for(&self, index: wgpu::SubmissionIndex) -> Result<(), String> {
        let started = Instant::now();
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(index),
                timeout: Some(GPU_WAIT_LIMIT),
            })
            .map(|_| ())
            .map_err(|e| {
                format!(
                    "GPU completion failed after {:.1} s: {e}",
                    started.elapsed().as_secs_f64()
                )
            })
    }

    /// Records a batch of `samples` that completes in the background.
    fn enqueue(&self, index: wgpu::SubmissionIndex, samples: u32) -> Result<(), String> {
        self.queued
            .lock()
            .map_err(|_| "GPU submission queue is unavailable")?
            .push_back((index, samples));
        Ok(())
    }

    /// Waits for queued batches, oldest first, until at most `keep` remain.
    /// Returns the sample count of the last batch waited for and how long that took.
    fn settle(&self, keep: usize) -> Result<Option<(u32, Duration)>, String> {
        let mut last = None;
        loop {
            let (oldest, samples) = {
                let mut queued = self
                    .queued
                    .lock()
                    .map_err(|_| "GPU submission queue is unavailable")?;
                if queued.len() <= keep {
                    return Ok(last);
                }
                queued.pop_front().unwrap()
            };
            let started = Instant::now();
            self.wait_for(oldest)?;
            last = Some((samples, started.elapsed()));
        }
    }

    fn free_video_memory(&self) -> Option<u64> {
        #[cfg(test)]
        if let Some(free) = *self.test_free_video_memory.lock().unwrap() {
            return Some(free);
        }
        free_video_memory(&self.device)
    }
    #[cfg(test)]
    pub fn render(
        &self,
        request: &crate::render_job::Request,
        cancel: &AtomicBool,
        progress: impl FnMut(u32, Option<RenderImages>) + Send,
    ) -> Result<Option<ColorImage>, String> {
        self.render_with_output(request, cancel, None, None, progress)
    }

    #[cfg(test)]
    pub fn render_with_output(
        &self,
        request: &crate::render_job::Request,
        cancel: &AtomicBool,
        alpha: Option<&mut [u8]>,
        linear: Option<&mut [[f32; 4]]>,
        progress: impl FnMut(u32, Option<RenderImages>) + Send,
    ) -> Result<Option<ColorImage>, String> {
        Self::render_on_devices(&[self], request, cancel, alpha, linear, progress)
    }

    pub(crate) fn render_on_devices(
        devices: &[&Self],
        request: &crate::render_job::Request,
        cancel: &AtomicBool,
        alpha: Option<&mut [u8]>,
        linear: Option<&mut [[f32; 4]]>,
        progress: impl FnMut(u32, Option<RenderImages>) + Send,
    ) -> Result<Option<ColorImage>, String> {
        let mut edge = if !request.full_render && request.size.iter().all(|n| *n <= 1024) {
            1024
        } else {
            TILE
        };
        if request.sampling.chunk_edge != 0 {
            edge = request.sampling.chunk_edge;
        }
        if devices.len() > 1 {
            // Keep small viewports divisible between devices, too.
            let longest = request.size[0].max(request.size[1]);
            edge = edge.min(longest.div_ceil(devices.len()).max(1));
        }
        Self::render_tiles(devices, request, cancel, edge, alpha, linear, progress)
    }

    #[cfg(test)]
    fn render_tiled(
        &self,
        request: &crate::render_job::Request,
        cancel: &AtomicBool,
        edge: usize,
        alpha: Option<&mut [u8]>,
        linear: Option<&mut [[f32; 4]]>,
        progress: impl FnMut(u32, Option<RenderImages>) + Send,
    ) -> Result<Option<ColorImage>, String> {
        Self::render_tiles(&[self], request, cancel, edge, alpha, linear, progress)
    }

    fn render_tiles(
        devices: &[&Self],
        request: &crate::render_job::Request,
        cancel: &AtomicBool,
        edge: usize,
        alpha: Option<&mut [u8]>,
        linear: Option<&mut [[f32; 4]]>,
        progress: impl FnMut(u32, Option<RenderImages>) + Send,
    ) -> Result<Option<ColorImage>, String> {
        assert!((1..=1024).contains(&edge));
        let region = request.output_rect();
        let columns = region.width.div_ceil(edge);
        let tile_count = columns * region.height.div_ceil(edge);
        let image = ColorImage::filled(request.size, Color32::TRANSPARENT);
        let output = Mutex::new(TileOutput {
            raw_image: (!request.full_render).then(|| image.clone()),
            image,
            alpha,
            linear,
            work: 0,
            last_publication: None,
            progress,
        });
        let count = devices.len().min(tile_count);
        let next_tile = AtomicUsize::new(count);
        let failed = AtomicBool::new(false);
        let worker = |initial_tile: usize, gpu: &Self| {
            let mut initial_tile = Some(initial_tile);
            let tiles = std::iter::from_fn(|| {
                if failed.load(Ordering::Relaxed) || !request.checkpoint(cancel) {
                    return None;
                }
                let index = initial_tile
                    .take()
                    .unwrap_or_else(|| next_tile.fetch_add(1, Ordering::Relaxed));
                if index >= tile_count {
                    return None;
                }
                let x = (index % columns) * edge;
                let y = (index / columns) * edge;
                Some(Rect {
                    x: region.x + x,
                    y: region.y + y,
                    width: (region.width - x).min(edge),
                    height: (region.height - y).min(edge),
                })
            });
            let result = gpu.trace_tiles(request, cancel, edge, tiles, &output);
            if result.is_err() {
                failed.store(true, Ordering::Relaxed);
            }
            result
        };
        if count == 1 {
            worker(0, devices[0])?;
        } else {
            std::thread::scope(|scope| {
                let workers: Vec<_> = devices[..count]
                    .iter()
                    .enumerate()
                    .map(|(index, gpu)| scope.spawn(move || worker(index, gpu)))
                    .collect();
                let mut result = Ok(());
                for worker in workers {
                    let completed = worker
                        .join()
                        .unwrap_or_else(|_| Err("GPU tile worker stopped unexpectedly".into()));
                    result = result.and(completed);
                }
                result
            })?;
        }
        if !request.checkpoint(cancel) {
            return Ok(None);
        }
        let output = output.into_inner().unwrap();
        let expected_work = (region.width * region.height) as u64 * u64::from(request.samples);
        if output.work != expected_work {
            return Err("GPU workers did not finish all tiles".into());
        }
        Ok(Some(output.image))
    }

    fn trace_tiles(
        &self,
        request: &crate::render_job::Request,
        cancel: &AtomicBool,
        tile_edge: usize,
        tiles: impl Iterator<Item = Rect>,
        output: &Mutex<TileOutput<'_, impl FnMut(u32, Option<RenderImages>)>>,
    ) -> Result<(), String> {
        // Serialize compute jobs on the shared UI device; never wait on the UI thread.
        let _guard = loop {
            if !request.checkpoint(cancel) {
                return Ok(());
            }
            match self.serial.try_lock() {
                Ok(lock) => break lock,
                Err(std::sync::TryLockError::WouldBlock) => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(_) => return Err("GPU worker lock is unavailable".into()),
            }
        };
        let limits = self.device.limits();
        let binding_limit = limits
            .max_buffer_size
            .min(u64::from(limits.max_storage_buffer_binding_size));
        let gpu_budget_mib = request.sampling.gpu_budget_mib;
        // Without a set budget, fit the video memory the OS lets this process use.
        // Beyond it, Windows moves buffers to system memory, where tracing slows
        // severely. Keep a tenth spare for allocations not counted here.
        let budget = if gpu_budget_mib == 0 {
            self.free_video_memory()
                .map_or(u64::MAX, |free| free - free / 10)
        } else {
            u64::from(gpu_budget_mib) * 1024 * 1024
        };
        let triangle_bytes = (request.document.triangles.len() * size_of::<GpuTriangle>()) as u64;
        // Preserve the existing automatic texture fit for ordinary resident renders.
        let pack_budget =
            (gpu_budget_mib == 0 && triangle_bytes <= binding_limit).then_some(binding_limit);
        let finish = request.options.style_finish();
        let style_halo = finish.halo(request.size);
        let pack = |hardware: bool| {
            PackedScene::new(
                &request.document,
                &request.assets,
                pack_budget,
                request.denoise.active() || style_halo > 0,
                hardware,
                cancel,
            )
        };
        // Ray tracing hardware needs the whole scene resident; set budgets and
        // paging keep the software BVH. A failed pipeline or build falls back.
        let mut hardware = self.hardware.load(Ordering::Relaxed)
            && gpu_budget_mib == 0
            && triangle_bytes <= binding_limit
            && !request.document.triangles.is_empty();
        let Some(mut scene) = pack(hardware)? else {
            return Ok(());
        };
        let halo = style_halo
            + request.options.post_process.halo(request.size)
            + if request.denoise.active() {
                denoise::HALO
            } else {
                0
            };
        let photon_config = request
            .caustics
            .filter(|_| !scene.emitters.is_empty())
            .and_then(|settings| {
                caustics::guide_bounds(&request.document, &request.assets, cancel)
                    .map(|guide| (settings, guide))
            });
        let photon_capacity = photon_config.map_or(0, |(settings, _)| u64::from(settings.count))
            * std::mem::size_of::<GpuPhoton>() as u64;
        let adaptive_group = request.adaptive.map_or(1, |s| s.group.clamp(1, 4));
        let lane_planes = if request.adaptive.is_some() { 2 } else { 1 };
        let minimum_planes = lane_planes + u64::from(request.adaptive.is_some());
        let expanded_edge = tile_edge + 2 * halo + 2 * (adaptive_group - 1);
        let plane_bytes = (request.size[0].min(expanded_edge)
            * request.size[1].min(expanded_edge)
            * std::mem::size_of::<FilmPixel>()) as u64;
        if plane_bytes * minimum_planes + photon_capacity > binding_limit {
            return Err("Tile and photon map exceed the GPU storage binding limit".into());
        }
        let photon_readback =
            photon_capacity.min(u64::from(PHOTON_BATCH) * std::mem::size_of::<GpuPhoton>() as u64);
        let readback_bytes = plane_bytes.max(photon_readback);
        let minimum = plane_bytes * minimum_planes + readback_bytes;
        let uniform_stride = (size_of::<Parameters>() as u64)
            .div_ceil(u64::from(limits.min_uniform_buffer_offset_alignment))
            * u64::from(limits.min_uniform_buffer_offset_alignment);
        // Scene buffers other than triangles, which paging can stream.
        let auxiliary = |scene: &PackedScene<'_>| {
            scene.scene_storage_sizes()[1..]
                .iter()
                .map(|&bytes| bytes.max(16) as u64)
                .sum::<u64>()
                + uniform_stride * IN_FLIGHT as u64
                + paging::TABLE_START
                + photon_capacity
        };
        let resident = |scene: &PackedScene<'_>, hardware: bool| {
            auxiliary(scene)
                + triangle_bytes.max(16)
                + scene.image_bytes
                + u64::from(hardware)
                    * request.document.triangles.len() as u64
                    * ACCELERATION_BYTES_PER_TRIANGLE
        };
        if hardware && resident(&scene, true) + minimum > budget {
            // The acceleration structure would not fit beside the scene; page
            // it with the software BVH instead.
            hardware = false;
            let Some(software) = pack(false)? else {
                return Ok(());
            };
            scene = software;
        }
        let (pipeline, layout, acceleration) = loop {
            let attempt = self.pipeline(hardware).and_then(|(pipeline, layout)| {
                let acceleration = if hardware {
                    Some(self.build_acceleration(&scene)?)
                } else {
                    None
                };
                Ok((pipeline, layout, acceleration))
            });
            match attempt {
                Ok(ready) => break ready,
                Err(error) if hardware => {
                    self.disable_hardware(&error);
                    hardware = false;
                    let Some(software) = pack(false)? else {
                        return Ok(());
                    };
                    scene = software;
                }
                Err(error) => return Err(error),
            }
        };
        let adaptive_pipeline = request
            .adaptive
            .map(|_| self.adaptive_pipeline(hardware, &layout))
            .transpose()?;
        if !request.checkpoint(cancel) {
            return Ok(());
        }
        let flush_samples = request.sampling.flush_samples;
        let custom_flush = flush_samples > 1;
        let mut budget_lanes = (((binding_limit - photon_capacity) / plane_bytes - 1) / lane_planes)
            .max(1)
            .min(u64::from(limits.max_compute_workgroups_per_dimension))
            as u32;
        let auxiliary_bytes = auxiliary(&scene);
        let fixed_bytes = resident(&scene, hardware);
        let paged = triangle_bytes > binding_limit
            || scene.image_bytes > binding_limit
            || fixed_bytes + minimum > budget;
        scene.check_limits(&limits, paged)?;
        if paged && hardware {
            // Unreachable: hardware is only kept for scenes that fit the budget
            // and their bindings.
            return Err("GPU scene paging requires the software BVH".into());
        }
        let mut pages = if paged {
            if photon_capacity > 0 {
                return Err("GPU scene paging requires CPU fallback for photon caustics".into());
            }
            // Accumulation, optional statistics, faults and resolve share one
            // binding; only a single plane crosses the readback boundary.
            let trace_bytes = plane_bytes * (minimum_planes + 1);
            if trace_bytes > binding_limit
                || auxiliary_bytes + trace_bytes + readback_bytes >= budget
            {
                let limit = if gpu_budget_mib == 0 {
                    format!(
                        "auto budget: {:.1} MiB of free video memory",
                        budget as f64 / 1048576.
                    )
                } else {
                    format!("budget: {gpu_budget_mib} MiB")
                };
                return Err(format!(
                    "GPU trace buffers need {:.1} MiB on {} ({limit}); tile leaves no room for paging",
                    (fixed_bytes + minimum) as f64 / 1048576.,
                    self.name
                ));
            }
            let cache_budget = (budget - auxiliary_bytes - trace_bytes - readback_bytes).min(
                if gpu_budget_mib == 0 {
                    IMAGE_BUDGET
                } else {
                    budget
                },
            );
            budget_lanes = 1;
            Some(paging::Pages::new(&scene, cache_budget, binding_limit)?)
        } else {
            let available = budget - fixed_bytes - readback_bytes;
            budget_lanes = budget_lanes.min(
                (((available / plane_bytes).saturating_sub(1) / lane_planes)
                    .max(1)
                    .min(u64::from(u32::MAX))) as u32,
            );
            None
        };
        let mut lanes = request
            .sampling
            .parallel_samples
            .max(1)
            .min(request.samples)
            .min(budget_lanes);
        if custom_flush {
            lanes = lanes.min(flush_samples);
        }
        if lanes == 0 {
            return Err("GPU budget cannot fit a sample lane and resolved film".into());
        }
        let resolve_planes = u64::from(lanes > 1 || request.adaptive.is_some());
        let film_planes = u64::from(lanes) * lane_planes + resolve_planes + u64::from(paged);
        let film_bytes = plane_bytes * film_planes;
        let resolve_pipeline = if resolve_planes != 0 {
            Some(self.resolve_pipeline(hardware, &layout)?)
        } else {
            None
        };
        let frame_seed = request.sampling.frame_seed(&request.document);
        let resources = self.check(|| {
            let triangles = if let Some(pages) = &pages {
                self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Triangle pages"),
                    size: pages.triangle_bytes(),
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            } else {
                storage(
                    &self.device,
                    "Triangles",
                    bytemuck::cast_slice(&scene.triangles),
                )
            };
            let nodes = storage(&self.device, "BVH", bytemuck::cast_slice(&scene.nodes));
            let emitters = storage(
                &self.device,
                "Emissive triangles",
                bytemuck::cast_slice(&scene.emitters),
            );
            let environment_cdf = storage(
                &self.device,
                "HDR importance distribution",
                bytemuck::cast_slice(&scene.environment_cdf),
            );
            let mut fuzz_values: Vec<[f32; 4]> =
                fuzz_lut::LUT.iter().map(|v| four(*v, 0.)).collect();
            fuzz_values.extend(
                crate::openpbr::ENERGY_LUT
                    .iter()
                    .map(|v| [f32::from(*v), 0., 0., 0.]),
            );
            fuzz_values.extend(textures::decode_table());
            fuzz_values.resize(
                fuzz_values.len() + pages.as_ref().map_or(0, |p| p.table_len()),
                [0.; 4],
            );
            let fuzz_table = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("OpenPBR reference LUTs and scene page table"),
                    contents: bytemuck::cast_slice(&fuzz_values),
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                });
            let materials = storage(
                &self.device,
                "Materials",
                bytemuck::cast_slice(&scene.materials),
            );
            let uniform = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Camera and render state"),
                size: uniform_stride * IN_FLIGHT as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let accumulation = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Tile radiance"),
                size: film_bytes + photon_capacity,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Tile readback"),
                size: readback_bytes,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let images = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Packed linear material and environment texels"),
                size: pages
                    .as_ref()
                    .map_or(scene.image_bytes, |p| p.image_bytes()),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Trace scene"),
                layout: &layout,
                entries: &[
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
                        resource: triangles.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: nodes.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: materials.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: images.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: accumulation.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: emitters.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: environment_cdf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 8,
                        resource: fuzz_table.as_entire_binding(),
                    },
                ]
                .into_iter()
                .chain(acceleration.as_ref().map(|a| wgpu::BindGroupEntry {
                    binding: ACCELERATION_BINDING.binding,
                    resource: a.tlas.as_binding(),
                }))
                .collect::<Vec<_>>(),
            });
            (
                uniform,
                accumulation,
                readback,
                images,
                triangles,
                fuzz_table,
                bind,
            )
        })?;
        let (uniform, accumulation, readback, images, triangles, fuzz_table, bind) = resources;
        let mut image_offset = 0;
        let mut staged_bytes = 0;
        for (image, format) in scene
            .images
            .iter()
            .zip(&scene.image_formats)
            .filter(|_| !paged)
        {
            let count = format.words(image.texel_count());
            for start in (0..count).step_by(64 * 1024) {
                if !request.checkpoint(cancel) {
                    return Ok(());
                }
                let words = format.pack(image, start..(start + 64 * 1024).min(count));
                self.check(|| {
                    self.queue
                        .write_buffer(&images, image_offset, bytemuck::cast_slice(&words))
                })?;
                let bytes = words.len() as u64 * WORD_BYTES;
                image_offset += bytes;
                staged_bytes += bytes;
                // Bound upload staging, batching small images instead of waiting
                // after every image. The final uploads precede tracing in queue order.
                if staged_bytes >= 16 * 1024 * 1024 {
                    self.wait(self.queue.submit([]))?;
                    staged_bytes = 0;
                }
            }
        }
        let mut photon_state = [0; 4];
        let mut photon_settings = [0.; 4];
        let mut film_offset = 0;
        if let Some((settings, guide)) = photon_config {
            let pipeline = self.photon_pipeline(hardware, &layout)?;
            let mut params = parameters(request, &scene, [0; 4], 0);
            params.sampling[0] = frame_seed;
            params.photon_settings = [settings.radius, settings.thickness, settings.guiding, 0.];
            params.photon_guide = guide;
            params.photon_state = [settings.count, 0, settings.depth, 0];
            let mut photons = Vec::new();
            for start in (0..settings.count).step_by(PHOTON_BATCH as usize) {
                if !request.checkpoint(cancel) {
                    return Ok(());
                }
                let count = (settings.count - start).min(PHOTON_BATCH);
                params.tile[0] = count;
                params.photon_state[3] = start;
                self.queue
                    .write_buffer(&uniform, 0, bytemuck::bytes_of(&params));
                self.check(|| {
                    let mut encoder = self.device.create_command_encoder(&Default::default());
                    {
                        let mut pass = encoder.begin_compute_pass(&Default::default());
                        pass.set_pipeline(&pipeline);
                        pass.set_bind_group(0, &bind, &[0]);
                        pass.dispatch_workgroups(count.div_ceil(64), 1, 1);
                    }
                    self.queue.submit([encoder.finish()])
                })
                .and_then(|index| self.wait(index))?;
                photons.extend(
                    self.read_storage::<GpuPhoton>(&accumulation, &readback, 0, count as usize)?
                        .into_iter()
                        .filter(|photon| photon.normal_valid[3] == 1.),
                );
            }
            photons.sort_unstable_by_key(|photon| photon.incoming_key[3] as u32);
            if !photons.is_empty() {
                self.queue
                    .write_buffer(&accumulation, 0, bytemuck::cast_slice(&photons));
                photon_state = [settings.count, photons.len() as u32, settings.depth, 0];
                photon_settings = params.photon_settings;
                film_offset = (photons.len() * std::mem::size_of::<GpuPhoton>()) as u64;
            }
        }
        let mut last_preview = None;
        let mut cadence = PreviewCadence::default();
        let mut batch_limit = lanes;
        let region = request.output_rect();
        let full_pixels = (region.width * region.height) as u64;
        for core in tiles {
            let rendered = core
                .expanded(request.size, halo)
                .aligned(request.size, adaptive_group);
            let [width, height] = rendered.size();
            let tile_pixels = width * height;
            let used_film_bytes = tile_pixels as u64 * size_of::<FilmPixel>() as u64 * film_planes;
            self.check(|| {
                let mut encoder = self.device.create_command_encoder(&Default::default());
                encoder.clear_buffer(&accumulation, film_offset, Some(used_film_bytes));
                self.queue.submit([encoder.finish()])
            })?;
            if let Some(pages) = &mut pages {
                pages.reset(&self.queue, &fuzz_table);
            }
            let mut guides = None;
            let mut sample = 0;
            let mut next_slot = 0;
            while sample < request.samples {
                let until_flush = if custom_flush {
                    flush_samples - sample % flush_samples
                } else {
                    lanes
                };
                let until_convergence = request.adaptive.map_or(lanes, |settings| {
                    let minimum = settings.minimum.max(2);
                    if sample < minimum {
                        minimum - sample
                    } else {
                        4 - (sample - minimum) % 4
                    }
                });
                let batch = batch_limit
                    .min(until_flush)
                    .min(until_convergence)
                    .min(request.samples - sample);
                let check_convergence = request.adaptive.is_some_and(|settings| {
                    let minimum = settings.minimum.max(2);
                    sample + batch >= minimum && (sample + batch - minimum).is_multiple_of(4)
                });
                if !request.checkpoint(cancel) {
                    return Ok(());
                }
                let mut params = parameters(
                    request,
                    &scene,
                    [rendered.x, rendered.y, width, height],
                    sample,
                );
                params.sampling[0] = frame_seed;
                params.photon_state = photon_state;
                params.photon_settings = photon_settings;
                let film_start = photon_state[1] * 2;
                params.dispatch = [
                    lanes,
                    batch,
                    film_start + lanes * tile_pixels as u32,
                    film_start
                        + (lanes * lane_planes as u32 + u32::from(paged)) * tile_pixels as u32,
                ];
                if let Some(pages) = &pages {
                    params.sampling[2] = pages.texture_table_offset();
                }
                let mut submission = loop {
                    // A slot cannot be overwritten until its earlier dispatch has
                    // completed. Keep three more submissions queued while waiting.
                    if let Some((samples, waited)) = self.settle(IN_FLIGHT - 1)? {
                        batch_limit = paced_batch(batch_limit, lanes, samples, waited);
                    }
                    if !request.checkpoint(cancel) {
                        return Ok(());
                    }
                    let dynamic_offset = next_slot as u64 * uniform_stride;
                    self.queue
                        .write_buffer(&uniform, dynamic_offset, bytemuck::bytes_of(&params));
                    let index = self.check(|| {
                        let mut encoder =
                            self.device
                                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                                    label: Some("Path sample"),
                                });
                        {
                            let mut pass =
                                encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                                    label: Some("Trace tile"),
                                    timestamp_writes: None,
                                });
                            pass.set_pipeline(&pipeline);
                            pass.set_bind_group(0, &bind, &[dynamic_offset as u32]);
                            pass.dispatch_workgroups(
                                (width as u32).div_ceil(8),
                                (height as u32).div_ceil(8),
                                batch,
                            );
                        }
                        if !paged && check_convergence {
                            let mut pass = encoder.begin_compute_pass(&Default::default());
                            pass.set_pipeline(adaptive_pipeline.as_ref().unwrap());
                            pass.set_bind_group(0, &bind, &[dynamic_offset as u32]);
                            pass.dispatch_workgroups(
                                (width as u32).div_ceil(adaptive_group as u32).div_ceil(8),
                                (height as u32).div_ceil(adaptive_group as u32).div_ceil(8),
                                1,
                            );
                        }
                        self.queue.submit([encoder.finish()])
                    })?;
                    let Some(pages) = &mut pages else { break index };
                    self.wait(index.clone())?;
                    if !request.checkpoint(cancel) {
                        return Ok(());
                    }
                    let fault_count = width * height;
                    let faults = self.read_storage::<FilmPixel>(
                        &accumulation,
                        &readback,
                        u64::from(params.dispatch[3] - fault_count as u32)
                            * size_of::<FilmPixel>() as u64,
                        fault_count,
                    )?;
                    if !self.check(|| {
                        pages.load(
                            &faults,
                            &scene,
                            &self.queue,
                            &triangles,
                            &images,
                            &fuzz_table,
                        )
                    })?? {
                        break index;
                    }
                    params.sampling[3] = 1;
                };
                // The resident dispatch was submitted from the current ring slot.
                // Paged replay synchronizes explicitly; resident work stays queued.
                if paged && check_convergence {
                    submission = self.check(|| {
                        let mut encoder = self.device.create_command_encoder(&Default::default());
                        let mut pass = encoder.begin_compute_pass(&Default::default());
                        pass.set_pipeline(adaptive_pipeline.as_ref().unwrap());
                        pass.set_bind_group(
                            0,
                            &bind,
                            &[(next_slot as u64 * uniform_stride) as u32],
                        );
                        pass.dispatch_workgroups(
                            (width as u32).div_ceil(adaptive_group as u32).div_ceil(8),
                            (height as u32).div_ceil(adaptive_group as u32).div_ceil(8),
                            1,
                        );
                        drop(pass);
                        self.queue.submit([encoder.finish()])
                    })?;
                }
                self.enqueue(submission, batch)?;
                let dynamic_offset = (next_slot as u64 * uniform_stride) as u32;
                next_slot = (next_slot + 1) % IN_FLIGHT;
                let previous_sample = sample;
                sample += batch;
                let mut batch_work = (core.width * core.height) as u64 * u64::from(batch);
                let mut final_sample = sample == request.samples;
                let flush = !custom_flush || sample % flush_samples == 0;
                let previous_flush = if custom_flush {
                    previous_sample / flush_samples * flush_samples
                } else {
                    previous_sample
                };
                let mut filter = (!request.full_render || final_sample)
                    && request
                        .denoise
                        .update_between(previous_flush, sample, final_sample);
                let publish_export_preview =
                    request.full_render && export_preview_due(last_preview);
                let reached_milestone = (previous_sample + 1).next_power_of_two() <= sample;
                let mut update_viewport = !request.full_render
                    && (final_sample
                        || flush
                            && (custom_flush
                                || (style_halo == 0 && cadence.due())
                                || reached_milestone
                                || filter));
                if update_viewport || final_sample || publish_export_preview {
                    let started = Instant::now();
                    let pixels = self.read_tile(
                        &accumulation,
                        &readback,
                        &bind,
                        dynamic_offset,
                        &params,
                        resolve_pipeline.as_ref(),
                    )?;
                    if request.adaptive.is_some() && pixels.iter().all(|p| p.base_moments[3] < 0.) {
                        // All groups stopped. Credit the unused sample budget as
                        // completed tile work, retaining actual per-pixel counts.
                        sample = request.samples;
                        batch_work =
                            (core.width * core.height) as u64 * u64::from(sample - previous_sample);
                        final_sample = true;
                        update_viewport |= !request.full_render;
                        filter = request.denoise.update_between(previous_flush, sample, true);
                    }
                    let mut film = Film::from_tile(request.size, rendered, sample, pixels);
                    if request.adaptive.is_some() {
                        film.import_gpu_sample_counts();
                    }
                    let finish_now = finish.active() && (update_viewport || final_sample);
                    if guides.is_none() && (filter || finish_now) {
                        guides = scene.guide_scene.as_ref().unwrap().guide_tile(
                            &request.camera,
                            &request.options,
                            request.size,
                            rendered,
                            cancel,
                        );
                        if guides.is_none() {
                            return Ok(());
                        }
                    }
                    let apply_finish = |image| {
                        if finish_now {
                            crate::style_finish::from_guides(
                                image,
                                finish,
                                request.size,
                                rendered,
                                guides.as_deref(),
                                cancel,
                            )
                        } else {
                            Some(image)
                        }
                    };
                    let raw = if update_viewport || !filter {
                        let Some(image) = apply_finish(film.image(&request.options)) else {
                            return Ok(());
                        };
                        Some(image)
                    } else {
                        None
                    };
                    let filtered_pixels = if filter {
                        let Some(pixels) = denoise::reconstruct_pixels(
                            &film,
                            guides.as_deref().unwrap(),
                            request.denoise,
                            cancel,
                        ) else {
                            return Ok(());
                        };
                        Some(pixels)
                    } else {
                        None
                    };
                    let filtered = if let Some(pixels) = &filtered_pixels {
                        let Some(image) = apply_finish(film.image_from(
                            film.size,
                            pixels.iter().copied().enumerate(),
                            &request.options,
                        )) else {
                            return Ok(());
                        };
                        Some(image)
                    } else {
                        None
                    };
                    let mut output = output.lock().unwrap();
                    if final_sample && let Some(alpha) = output.alpha.as_deref_mut() {
                        for y in core.y..core.y + core.height {
                            for x in core.x..core.x + core.width {
                                let index = (y - rendered.y) * width + x - rendered.x;
                                alpha[y * request.size[0] + x] = film.alpha(index);
                            }
                        }
                    }
                    if final_sample && let Some(linear) = output.linear.as_deref_mut() {
                        for y in core.y..core.y + core.height {
                            for x in core.x..core.x + core.width {
                                let index = (y - rendered.y) * width + x - rendered.x;
                                let value = if request.denoise.passes
                                    && let Some(pixels) = &filtered_pixels
                                {
                                    film.linear_from(index, pixels[index], &request.options)
                                } else {
                                    film.linear_pixel(index, &request.options)
                                };
                                linear[y * request.size[0] + x] = value;
                            }
                        }
                    }
                    if let Some(raw_image) = &mut output.raw_image {
                        denoise::copy_core(raw_image, raw.as_ref().unwrap(), rendered, core);
                    }
                    denoise::copy_core(
                        &mut output.image,
                        filtered.as_ref().or(raw.as_ref()).unwrap(),
                        rendered,
                        core,
                    );
                    let completed =
                        output.work + batch_work == full_pixels * u64::from(request.samples);
                    let interval =
                        Duration::from_millis(if request.full_render { 250 } else { 33 });
                    let publish = completed
                        || output
                            .last_publication
                            .is_none_or(|last| last.elapsed() >= interval);
                    // Coalesce tile/device updates before cloning a full image.
                    let update = if !publish {
                        None
                    } else if let Some(raw_image) = &output.raw_image {
                        Some(RenderImages {
                            raw: raw_image.clone(),
                            filtered: filtered.map(|_| output.image.clone()),
                        })
                    } else if publish_export_preview || completed {
                        last_preview = Some(Instant::now());
                        Some(RenderImages::raw(export_preview_region(
                            &output.image,
                            region,
                        )))
                    } else {
                        None
                    };
                    if update.is_some() {
                        output.last_publication = Some(Instant::now());
                    }
                    if publish_export_preview {
                        // A coalesced image still consumed this worker's readback
                        // cadence; do not resolve it again on every following batch.
                        last_preview = Some(Instant::now());
                    }
                    output.work += batch_work;
                    let samples = (output.work / full_pixels) as u32;
                    (output.progress)(samples, update);
                    cadence.published(started);
                } else {
                    let mut output = output.lock().unwrap();
                    output.work += batch_work;
                    let samples = (output.work / full_pixels) as u32;
                    (output.progress)(samples, None);
                }
            }
        }
        Ok(())
    }
    fn read_tile(
        &self,
        source: &wgpu::Buffer,
        readback: &wgpu::Buffer,
        bind: &wgpu::BindGroup,
        dynamic_offset: u32,
        params: &Parameters,
        pipeline: Option<&wgpu::ComputePipeline>,
    ) -> Result<Vec<FilmPixel>, String> {
        let pixels = params.tile[0] as usize * params.tile[1] as usize;
        let Some(pipeline) = pipeline else {
            return self
                .read_storage::<FilmPixel>(
                    source,
                    readback,
                    u64::from(params.photon_state[1]) * size_of::<GpuPhoton>() as u64,
                    pixels,
                )
                .map(|mut pixels| {
                    for pixel in &mut pixels {
                        for value in pixel
                            .beauty
                            .iter_mut()
                            .chain(&mut pixel.transmission)
                            .chain(&mut pixel.base_moments)
                        {
                            if !value.is_finite() {
                                *value = 0.;
                            }
                        }
                    }
                    pixels
                });
        };
        self.check(|| {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind, &[dynamic_offset]);
            pass.dispatch_workgroups(params.tile[0].div_ceil(8), params.tile[1].div_ceil(8), 1);
            drop(pass);
            self.queue.submit([encoder.finish()])
        })?;
        // Queue order makes the resolve see every preceding sample, and the
        // staged copy waits for resolve. The copy's wait settles queued sample
        // batches first, one at a time. Transfer one plane regardless of lanes.
        self.read_storage::<FilmPixel>(
            source,
            readback,
            u64::from(params.dispatch[3]) * size_of::<FilmPixel>() as u64,
            pixels,
        )
    }

    fn read_storage<T: Pod>(
        &self,
        source: &wgpu::Buffer,
        readback: &wgpu::Buffer,
        offset: u64,
        count: usize,
    ) -> Result<Vec<T>, String> {
        let bytes = (count * std::mem::size_of::<T>()) as u64;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(source, offset, readback, 0, bytes);
        let index = self.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(0..bytes)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = tx.send(result);
            });
        self.wait(index)?;
        rx.recv_timeout(Duration::from_secs(1))
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let mapped = readback.slice(0..bytes).get_mapped_range();
        let result = bytemuck::cast_slice::<u8, T>(&mapped).to_vec();
        drop(mapped);
        readback.unmap();
        Ok(result)
    }
}
/// The next sample batch limit, given that waiting for the last batch of
/// `samples` took `waited`. With the queue full, that wait is about the batch's
/// GPU time. Slow batches shrink in proportion, down to one sample; quick ones
/// double back toward `lanes`.
fn paced_batch(limit: u32, lanes: u32, samples: u32, waited: Duration) -> u32 {
    if waited > GPU_BATCH_TARGET {
        let fitting = GPU_BATCH_TARGET.as_secs_f64() / waited.as_secs_f64() * f64::from(samples);
        limit.min(fitting as u32).max(1)
    } else if waited * 4 < GPU_BATCH_TARGET {
        limit.saturating_mul(2).min(lanes)
    } else {
        limit
    }
}
/// Video memory the OS lets this process use on the device before it moves
/// buffers to system memory (its DXGI budget), less what the process already
/// uses. The OS lowers the budget as other applications compete for memory, but
/// may instead evict an idle application's allocations. `None` where the
/// platform does not say.
#[cfg(target_os = "windows")]
fn free_video_memory(device: &wgpu::Device) -> Option<u64> {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO,
        IDXGIAdapter3, IDXGIFactory4,
    };
    let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    unsafe {
        let luid = device
            .as_hal::<wgpu::hal::api::Dx12>()?
            .raw_device()
            .GetAdapterLuid();
        let factory: IDXGIFactory4 = CreateDXGIFactory1().ok()?;
        let adapter: IDXGIAdapter3 = factory.EnumAdapterByLuid(luid).ok()?;
        adapter
            .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)
            .ok()?;
    }
    Some(info.Budget.saturating_sub(info.CurrentUsage))
}

#[cfg(not(target_os = "windows"))]
fn free_video_memory(_: &wgpu::Device) -> Option<u64> {
    None
}
fn parameters(
    request: &crate::render_job::Request,
    scene: &PackedScene<'_>,
    tile: [usize; 4],
    sample: u32,
) -> Parameters {
    let Camera {
        yaw,
        pitch,
        roll,
        distance,
        pan,
        target,
    } = request.camera;
    let RenderOptions {
        ortho,
        transparent,
        key,
        fill,
        ambient,
        focal,
        background,
        environment_rotation,
        environment_tint,
        environment_background,
        ..
    } = request.options;
    let transport = request.options.transport;
    Parameters {
        lobe_depth: [
            transport.depth[0],
            transport.depth[1],
            transport.depth[2],
            scene.light_groups,
        ],
        transport: [
            transport.termination,
            transport.gi_clamp,
            transport.firefly_clamp,
            transport.ray_epsilon,
        ],
        filter: [
            transport.filter_width,
            f32::from(u8::from(transport.alpha_shadows)),
            f32::from(u8::from(request.options.environment_reflections)),
            f32::from(u8::from(
                transport.translucent_shadows && request.caustics.is_none(),
            )),
        ],
        resolution: [
            request.size[0] as u32,
            request.size[1] as u32,
            tile[0] as u32,
            tile[1] as u32,
        ],
        tile: [tile[2] as u32, tile[3] as u32, sample, request.bounces],
        scene: [
            u32::from(request.denoise.active()),
            scene.traversal_count(),
            scene.environment[0],
            scene.environment[3],
        ],
        camera: [yaw, pitch, distance, focal],
        camera_target: four(target, 0.),
        pan: [
            pan[0],
            pan[1],
            if ortho { 1. } else { 0. },
            if transparent { 1. } else { 0. },
        ],
        light: [key, fill, ambient, roll],
        key_direction: four(
            request.options.directions()[0],
            request.options.shadow_softness,
        ),
        fill_direction: four(request.options.directions()[1], 0.),
        key_color: four(request.options.studio_colors[0], 0.),
        fill_color: four(request.options.studio_colors[1], 0.),
        rim_direction: four(request.options.directions()[2], request.options.rim),
        rim_color: four(request.options.studio_colors[2], 0.),
        background: [
            background[0],
            background[1],
            background[2],
            if environment_background { 1. } else { 0. },
        ],
        environment: [
            environment_rotation,
            environment_tint[0],
            environment_tint[1],
            environment_tint[2],
        ],
        atmosphere: [request.options.atmosphere, request.options.glass_softness],
        volume: [
            transport.volume.distance,
            transport.volume.step,
            transport.volume.light_samples as f32,
            if transport.denoise_volume { 1. } else { 0. },
        ],
        sampling: [0, request.sampling.coherent_ratio.to_bits(), 0, 0],
        dispatch: [1, 1, 0, 0],
        adaptive: request.adaptive.map_or([0.; 4], |settings| {
            [
                settings.threshold,
                settings.minimum.max(2) as f32,
                settings.group.clamp(1, 4) as f32,
                settings.exposure,
            ]
        }),
        photon_state: [0; 4],
        photon_settings: [0.; 4],
        photon_guide: [0.; 4],
        shader_style: request.options.shader as u32,
        toon_shadow_ambient: transport.toon_shadow_ambient,
        shader_ramp: request.options.shader.ramp(),
        paint_shadows: {
            let [r, g, b] = request.options.painted_cinema.shadows;
            [r, g, b, request.options.painted_cinema.pigment]
        },
        paint_highlights: {
            let [r, g, b] = request.options.painted_cinema.highlights;
            [
                r,
                g,
                b,
                request
                    .options
                    .paint_layers()
                    .map_or(0., |paint| paint.pass as f32),
            ]
        },
        paint_weights: {
            let [key, fill, rim, ambient, mesh, specular, emission, other] = request
                .options
                .paint_layers()
                .map_or([1.; 8], crate::shader_presets::PaintedCinema::weights);
            [[key, fill, rim, ambient], [mesh, specular, emission, other]]
        },
        environment_axes: request.options.environment_axes.map(|axis| four(axis, 0.)),
        optics: [
            request.options.lens.unwrap_or_default()[0],
            request.options.lens.unwrap_or_default()[1],
            request.options.ground.unwrap_or_default(),
            if request.options.ground.is_some() {
                1.
            } else {
                0.
            },
        ],
        environment_size: [
            scene.environment[1],
            scene.environment[2],
            scene.emitter_count,
            scene.environment_grid[0] | (scene.environment_grid[1] << 16),
        ],
    }
}
const fn buffer_entry(binding: u32, ty: wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: matches!(ty, wgpu::BufferBindingType::Uniform),
            min_binding_size: None,
        },
        count: None,
    }
}
fn storage(device: &wgpu::Device, label: &str, data: &[u8]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: if data.is_empty() { &[0u8; 16] } else { data },
        usage: wgpu::BufferUsages::STORAGE,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(target_os = "windows")]
    fn windows_uses_packaged_dxc_without_system_sdk_or_shader_debug_output() {
        let descriptor = instance_descriptor();
        assert_eq!(descriptor.backends, wgpu::Backends::DX12);
        assert!(!descriptor.flags.contains(wgpu::InstanceFlags::DEBUG));
        let wgpu::Dx12Compiler::DynamicDxc { dxc_path, .. } =
            descriptor.backend_options.dx12.shader_compiler
        else {
            panic!("Windows must use the packaged DXC compiler");
        };
        let compiler = std::path::Path::new(&dxc_path);
        assert!(compiler.is_absolute());
        assert!(compiler.is_file(), "Pinned DXC runtime must be provisioned");
        assert!(compiler.with_file_name("dxil.dll").is_file());
    }
    #[test]
    fn slow_sample_batches_shrink_and_recover_without_reaching_the_stall_limit() {
        let ms = Duration::from_millis;
        // Eight samples that took over 10 s once failed the whole GPU render.
        assert_eq!(paced_batch(8, 8, 8, ms(10_000)), 1);
        assert_eq!(paced_batch(8, 8, 8, ms(1_000)), 4);
        // A batch measured before an earlier shrink does not grow the limit.
        assert_eq!(paced_batch(2, 8, 8, ms(1_000)), 2);
        // One sample is the floor, however slow; quick batches grow back.
        assert_eq!(paced_batch(1, 8, 1, ms(25_000)), 1);
        assert_eq!(paced_batch(1, 8, 1, ms(100)), 2);
        assert_eq!(paced_batch(5, 8, 5, ms(10)), 8);
        assert_eq!(paced_batch(8, 8, 8, Duration::ZERO), 8);
        // Batches near the target keep their size.
        assert_eq!(paced_batch(4, 8, 4, ms(300)), 4);
        // Paced batches leave a single sample sixty times the target before the
        // device counts as stalled.
        assert!(GPU_BATCH_TARGET * 60 <= GPU_WAIT_LIMIT);
    }
    #[test]
    fn shader_status_follows_the_oldest_build_until_it_finishes() {
        assert!(shader_status().is_none());
        let trace = ShaderBuild::start("Beaver path tracer", ShaderPhase::Loading);
        let film = ShaderBuild::start("resolve_film", ShaderPhase::Loading);
        let status = shader_status().unwrap();
        assert_eq!(
            status.summary,
            "Loading GPU shaders · Beaver path tracer · 0:00"
        );
        trace.set(ShaderPhase::Compiling { cached: true });
        let status = shader_status().unwrap();
        assert!(
            status
                .summary
                .starts_with("Compiling GPU shaders · Beaver path tracer")
        );
        assert!(status.detail.contains("later launches"));
        drop(trace);
        assert!(shader_status().unwrap().summary.contains("resolve_film"));
        drop(film);
        assert!(shader_status().is_none());
    }
    #[test]
    fn shader_parses_and_validates_without_a_gpu() {
        for source in [SHADER, PHOTON_SHADER, RESOLVE_SHADER, ADAPTIVE_SHADER] {
            let module = naga::front::wgsl::parse_str(source)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap();
        }
    }
    #[test]
    fn traversal_flags_mark_only_map_free_opaque_materials() {
        let material = |kind: f32, opacity: f32, transmission: f32, opacity_map: u32| {
            let mut m: GpuMaterial = Zeroable::zeroed();
            m.physical[2] = kind;
            m.surface[1] = opacity;
            m.transmission[0] = transmission;
            m.maps[4].info = [0, opacity_map, opacity_map, 0];
            m.traversal_flags()
        };
        assert_eq!(material(0., 1., 0., 0), SOLID | SOLID_FOR_ALPHA_SHADOWS);
        assert_eq!(material(0., 1., 1., 0), SOLID);
        for (kind, opacity, map) in [
            (1., 1., 0),
            (2., 1., 0),
            (0., 0.99, 0),
            (0., f32::NAN, 0),
            (0., 1., 64),
        ] {
            assert_eq!(material(kind, opacity, 0., map), 0);
        }
    }
    #[test]
    fn storage_layouts_match_wgsl_and_uv1_is_packed() {
        assert_eq!(std::mem::size_of::<Parameters>(), 576);
        assert_eq!(std::mem::size_of::<FilmPixel>(), 48);
        assert_eq!(
            std::mem::size_of::<GpuPhoton>(),
            2 * std::mem::size_of::<FilmPixel>()
        );
        assert_eq!(std::mem::size_of::<GpuTriangle>(), 144);
        assert_eq!(std::mem::size_of::<FlatNode>(), 32);
        assert_eq!(std::mem::size_of::<GpuMaterial>(), 2016);
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/TexturedTriangle.beaver");
        let (mut doc, _) = Document::load(&path).unwrap();
        let texture = doc.materials[0]["inputs"]["base_color"]["texture"].clone();
        doc.materials[0]["inputs"]["specular_roughness_anisotropy"] =
            serde_json::json!({"value": [0.5, 0.5, 0.5], "texture": texture});
        let assets = SceneAssets::new(&doc);
        assert!(assets.warnings.is_empty(), "{:?}", assets.warnings);
        let packed = PackedScene::new(
            &doc,
            &assets,
            Some(IMAGE_BUDGET),
            false,
            false,
            &AtomicBool::new(false),
        )
        .unwrap()
        .unwrap();
        assert_eq!(packed.triangles[0].uv0[2..], [0.25, 0.75]);
        assert_eq!((packed.materials[0].maps[0].info[3] >> 8) & 1, 1);
        assert_eq!(
            packed.environment[3],
            1 | (textures::Format::Float as u32) << 11
        );
        assert!(packed.environment[0] > 0);
        assert!(packed.materials[0].maps[0].info[1] > 0);
        assert_eq!(packed.materials[0].maps[1].info[1], 0);
        assert_eq!(packed.materials[0].surface[3], 0.5);
        assert_eq!(
            packed.materials[0].maps[25].info,
            packed.materials[0].maps[0].info
        );
    }
    #[test]
    fn texture_budget_fits_mixed_dimensions_without_changing_sources() {
        use base64::Engine;
        let mut doc = Document::sphere();
        doc.materials=(0..130).map(|i| {
            let (w,h)=if i%2==0 {(1024,1)} else {(1,1024)};
            let image=image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(w,h,image::Rgba([i as u8,100,200,255])));
            let mut bytes=std::io::Cursor::new(Vec::new());image.write_to(&mut bytes,image::ImageFormat::Png).unwrap();
            let mut m=crate::document::material("budget",[1.;3],0.,0.5);
            m["inputs"]["base_color"]=serde_json::json!({"value":[1,1,1],"texture":{"data":base64::engine::general_purpose::STANDARD.encode(bytes.into_inner()),"filename":"test.png","colorSpace":"linear","channel":4}});m
        }).collect();
        let assets = SceneAssets::new(&doc);
        let packed = PackedScene::new(
            &doc,
            &assets,
            Some(IMAGE_BUDGET),
            false,
            false,
            &AtomicBool::new(false),
        )
        .unwrap()
        .unwrap();
        assert_eq!(packed.images.len(), 130);
        assert_eq!(packed.image_bytes, 130 * 1024 * WORD_BYTES);
        for (index, material) in packed.materials.iter().enumerate() {
            let info = material.maps[0].info;
            assert_eq!(info[0], index as u32 * 1024);
            assert_eq!(
                [info[1], info[2]],
                if index % 2 == 0 { [1024, 1] } else { [1, 1024] }
            );
        }
        let budget = packed.image_bytes / 2;
        let reduced = PackedScene::new(
            &doc,
            &assets,
            Some(budget),
            false,
            false,
            &AtomicBool::new(false),
        )
        .unwrap()
        .unwrap();
        assert_eq!(reduced.image_bytes, budget);
        let last = reduced.materials.last().unwrap().maps[0].info;
        assert_eq!(&last[..3], &[129 * 512, 1, 512]);
        assert_eq!(
            assets.materials[0]
                .get("base_color")
                .unwrap()
                .gpu_binding()
                .0
                .width,
            1024
        );
    }
    #[test]
    fn scene_limits_trigger_a_recoverable_error() {
        let doc = Document::sphere();
        let assets = SceneAssets::new(&doc);
        let packed = PackedScene::new(
            &doc,
            &assets,
            Some(IMAGE_BUDGET),
            false,
            false,
            &AtomicBool::new(false),
        )
        .unwrap()
        .unwrap();
        let limits = wgpu::Limits {
            max_storage_buffer_binding_size: 16,
            ..Default::default()
        };
        assert!(
            packed
                .check_limits(&limits, false)
                .unwrap_err()
                .contains("Scene buffer")
        );
    }
}

#[cfg(test)]
mod native_tests;

/// Request capacities the selected adapter actually exposes, rather than the
/// portable 128 MiB baseline. This does not allocate those capacities upfront.
pub fn device_limits(adapter: &wgpu::Adapter) -> wgpu::Limits {
    let supported = adapter.limits();
    let baseline = if adapter.get_info().backend == wgpu::Backend::Gl {
        wgpu::Limits::downlevel_webgl2_defaults()
    } else {
        wgpu::Limits::default()
    };
    let limits = wgpu::Limits {
        max_storage_buffer_binding_size: supported.max_storage_buffer_binding_size,
        max_buffer_size: supported.max_buffer_size,
        max_texture_array_layers: supported.max_texture_array_layers,
        max_texture_dimension_2d: supported.max_texture_dimension_2d.min(8192),
        ..baseline
    };
    if ray_queries(adapter) {
        limits.using_acceleration_structure_values(supported)
    } else {
        limits
    }
}
