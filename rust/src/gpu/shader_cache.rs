//! DX12 compute pipelines from cached DXIL. DXC needs about nine minutes to
//! optimize the full OpenPBR path tracer on a fast desktop CPU, so generate the
//! HLSL wgpu would for the shared trace bind group, compile it once, and keep the
//! signed DXIL in the user's local cache. Later launches hand it straight to the
//! driver. Any mismatch or failure falls back to wgpu's own WGSL compilation.
use super::{ACCELERATION_BINDING, Shader, ShaderBuild, ShaderPhase, TRACE_BINDINGS};
use naga::back::hlsl;
use std::{
    borrow::Cow,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Instant,
};
use windows::{
    Win32::Graphics::{Direct3D::Dxc, Direct3D12},
    core::{GUID, HRESULT, Interface, PCWSTR},
};

/// Identifies the file layout and compile recipe; bump it when either changes.
const FORMAT: &[u8; 8] = b"BVDXIL01";

pub(super) struct Cached {
    pub module: wgpu::ShaderModule,
    path: Option<PathBuf>,
}

impl Cached {
    /// Forget a cache entry the driver rejected, so the next launch rebuilds it.
    pub fn discard(&self) {
        if let Some(path) = &self.path {
            let _ = fs::remove_file(path);
        }
    }
}

/// The shader as cached DXIL, compiling it first when no current entry exists.
/// `None` means this device cannot take DXIL; let wgpu compile the WGSL.
pub(super) fn load(
    device: &wgpu::Device,
    shader: &Shader,
    build: &ShaderBuild,
) -> Result<Option<Cached>, String> {
    if !device
        .features()
        .contains(wgpu::Features::EXPERIMENTAL_PASSTHROUGH_SHADERS)
    {
        return Ok(None);
    }
    let Some(shader_model) = shader_model(device) else {
        return Ok(None);
    };
    let (source, entry_point, workgroup) = hlsl(shader, shader_model)?;
    let profile = format!("cs_{}", shader_model.to_str());
    let mut arguments = vec![
        shader.label,
        "-E",
        &entry_point,
        "-T",
        &profile,
        "-HV",
        "2018",
        "-no-warnings",
        "-Ges",
    ];
    if device.features().contains(wgpu::Features::SHADER_F16) {
        arguments.push("-enable-16bit-types");
    }
    let mut key = DefaultHasher::new();
    (FORMAT, &source, &arguments, compiler_identity()?).hash(&mut key);
    // Name by shader and profile: devices with different shader models keep
    // separate entries instead of evicting each other.
    let name = format!(
        "{}-{profile}-{:016x}.dxil",
        slug(shader.label),
        key.finish()
    );
    let path = directory().map(|directory| directory.join(&name));
    let dxil = match path.as_deref().and_then(read) {
        Some(dxil) => dxil,
        None => {
            build.set(ShaderPhase::Compiling {
                cached: path.is_some(),
            });
            let started = Instant::now();
            let dxil = compile(&source, &arguments)?;
            eprintln!(
                "Compiled {} DXIL in {:.1} s",
                shader.label,
                started.elapsed().as_secs_f64()
            );
            if let Some(path) = &path
                && let Err(error) = write(path, &dxil)
            {
                eprintln!("Could not cache {}: {error}", path.display());
            }
            dxil
        }
    };
    // SAFETY: the DXIL comes from naga's HLSL for this exact bind group layout,
    // with the options wgpu-hal derives for it, compiled by the pinned DXC.
    let module = unsafe {
        device.create_shader_module_passthrough(wgpu::ShaderModuleDescriptorPassthrough {
            entry_point,
            label: Some(shader.label),
            num_workgroups: workgroup.into(),
            dxil: Some(Cow::Owned(dxil)),
            ..Default::default()
        })
    };
    Ok(Some(Cached { module, path }))
}

/// `%LOCALAPPDATA%\Beaver3D\ShaderCache`: machine-local, unlike the roaming preferences.
fn directory() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|base| PathBuf::from(base).join("Beaver3D").join("ShaderCache"))
}

fn slug(label: &str) -> String {
    label
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

fn checksum(bytes: &[u8]) -> u64 {
    let mut hash = DefaultHasher::new();
    bytes.hash(&mut hash);
    hash.finish()
}

fn read(path: &Path) -> Option<Vec<u8>> {
    let bytes = fs::read(path).ok()?;
    let (header, dxil) = bytes.split_at_checked(16)?;
    (header[..8] == *FORMAT && header[8..] == checksum(dxil).to_le_bytes()).then(|| dxil.to_vec())
}

/// Replace the entry atomically, then drop older builds of the same shader and profile.
fn write(path: &Path, dxil: &[u8]) -> io::Result<()> {
    let directory = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(directory)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(FORMAT)?;
    file.write_all(&checksum(dxil).to_le_bytes())?;
    file.write_all(dxil)?;
    file.persist(path).map_err(|error| error.error)?;
    let name = path.file_name().and_then(|name| name.to_str());
    let prefix = name
        .and_then(|name| name.rsplit_once('-'))
        .map(|(prefix, _)| prefix);
    for entry in fs::read_dir(directory)?.flatten() {
        let other = entry.file_name();
        let other = other.to_string_lossy();
        if Some(other.as_ref()) != name
            && other.ends_with(".dxil")
            && other.rsplit_once('-').map(|(prefix, _)| prefix) == prefix
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok(())
}

/// The shader model wgpu-hal selects: the device's highest, capped at the
/// `V6_7` maximum `instance_descriptor` gives DXC.
pub(super) fn shader_model(device: &wgpu::Device) -> Option<hlsl::ShaderModel> {
    use Direct3D12::*;
    use hlsl::ShaderModel as Model;
    let hal = unsafe { device.as_hal::<wgpu::hal::api::Dx12>() }?;
    let raw = hal.raw_device();
    let models = [
        (D3D_SHADER_MODEL_6_7, Model::V6_7),
        (D3D_SHADER_MODEL_6_6, Model::V6_6),
        (D3D_SHADER_MODEL_6_5, Model::V6_5),
        (D3D_SHADER_MODEL_6_4, Model::V6_4),
        (D3D_SHADER_MODEL_6_3, Model::V6_3),
        (D3D_SHADER_MODEL_6_2, Model::V6_2),
        (D3D_SHADER_MODEL_6_1, Model::V6_1),
        (D3D_SHADER_MODEL_6_0, Model::V6_0),
    ];
    for (request, _) in models {
        let mut data = D3D12_FEATURE_DATA_SHADER_MODEL {
            HighestShaderModel: request,
        };
        let supported = unsafe {
            raw.CheckFeatureSupport(
                D3D12_FEATURE_SHADER_MODEL,
                (&raw mut data).cast(),
                size_of_val(&data) as u32,
            )
        };
        if supported.is_ok() {
            return models
                .iter()
                .find(|(model, _)| *model == data.HighestShaderModel)
                .map(|(_, model)| *model);
        }
    }
    None
}

/// The HLSL wgpu-hal writes for `shader` in the trace pipeline layout, with its
/// entry-point name and workgroup size.
pub(super) fn hlsl(
    shader: &Shader,
    shader_model: hlsl::ShaderModel,
) -> Result<(String, String, [u32; 3]), String> {
    let module = naga::front::wgsl::parse_str(shader.source)
        .map_err(|error| error.emit_to_string(shader.source))?;
    // The ray tracing hardware pipelines use ray queries; the others ignore it.
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::RAY_QUERY,
    )
    .validate(&module)
    .map_err(|error| format!("{error:?}"))?;
    let stage = Some((naga::ShaderStage::Compute, shader.entry));
    let (module, info) = naga::back::pipeline_constants::process_overrides(
        &module,
        &info,
        stage,
        &Default::default(),
    )
    .map_err(|error| format!("{error:?}"))?;
    let workgroup = module
        .entry_points
        .iter()
        .find(|entry| entry.name == shader.entry)
        .ok_or_else(|| format!("{} has no {} entry point", shader.label, shader.entry))?
        .workgroup_size;
    let options = options(shader_model)?;
    let pipeline = hlsl::PipelineOptions {
        entry_point: Some((naga::ShaderStage::Compute, shader.entry.into())),
    };
    let mut source = String::new();
    let mut reflection = hlsl::Writer::new(&mut source, &options, &pipeline)
        .write(&module, &info, None)
        .map_err(|error| format!("HLSL: {error:?}"))?;
    let entry = reflection
        .entry_point_names
        .pop()
        .ok_or("HLSL writer produced no entry point")?
        .map_err(|error| error.to_string())?;
    Ok((source, entry, workgroup))
}

/// Mirrors wgpu-hal's DX12 `create_pipeline_layout` for one bind group of buffers:
/// static views fill a descriptor table (SRVs, UAVs and CBVs each from register 0),
/// dynamic uniforms become root CBVs after them, and wgpu-core always reserves the
/// next CBV for its special constants. The hardware traversal layout appends the
/// acceleration structure, an SRV after the buffers; shaders without it never
/// name its register, so both layouts share one map and cache entry.
fn options(shader_model: hlsl::ShaderModel) -> Result<hlsl::Options, String> {
    use wgpu::BufferBindingType as Ty;
    let [mut cbv, mut srv, mut uav] = [hlsl::BindTarget::default(); 3];
    let mut binding_map = hlsl::BindingMap::default();
    let mut dynamic_uniforms = Vec::new();
    for entry in TRACE_BINDINGS.iter().chain([&ACCELERATION_BINDING]) {
        if entry.count.is_some() {
            return Err("Cached DXIL does not support binding arrays".into());
        }
        let (ty, has_dynamic_offset) = match entry.ty {
            wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset,
                ..
            } => (ty, has_dynamic_offset),
            wgpu::BindingType::AccelerationStructure { .. } => {
                binding_map.insert(
                    naga::ResourceBinding {
                        group: 0,
                        binding: entry.binding,
                    },
                    srv,
                );
                srv.register += 1;
                continue;
            }
            _ => {
                return Err("Cached DXIL supports buffers and acceleration structures only".into());
            }
        };
        let target = match (ty, has_dynamic_offset) {
            (Ty::Uniform, true) => {
                dynamic_uniforms.push(entry.binding);
                continue;
            }
            (Ty::Uniform, false) => &mut cbv,
            (Ty::Storage { read_only: true }, false) => &mut srv,
            (Ty::Storage { read_only: false }, false) => &mut uav,
            (Ty::Storage { .. }, true) => {
                return Err("Cached DXIL does not support dynamic storage buffers".into());
            }
        };
        binding_map.insert(
            naga::ResourceBinding {
                group: 0,
                binding: entry.binding,
            },
            *target,
        );
        target.register += 1;
    }
    for binding in dynamic_uniforms {
        binding_map.insert(
            naga::ResourceBinding { group: 0, binding },
            hlsl::BindTarget {
                restrict_indexing: true,
                ..cbv
            },
        );
        cbv.register += 1;
    }
    Ok(hlsl::Options {
        shader_model,
        binding_map,
        fake_missing_bindings: false,
        special_constants_binding: Some(cbv),
        push_constants_target: None,
        dynamic_storage_buffer_offsets_targets: Default::default(),
        zero_initialize_workgroup_memory: true,
        restrict_indexing: true,
        sampler_heap_target: hlsl::SamplerHeapBindTargets {
            standard_samplers: hlsl::BindTarget::default(),
            comparison_samplers: hlsl::BindTarget {
                register: 2048,
                ..Default::default()
            },
        },
        sampler_buffer_binding_map: Default::default(),
        external_texture_binding_map: Default::default(),
        force_loop_bounding: true,
    })
}

type CreateInstance =
    unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut core::ffi::c_void) -> HRESULT;

fn compiler() -> Result<(libloading::Library, Dxc::IDxcCompiler3), String> {
    let path = super::dxc_path();
    // wgpu already holds this library; loading it again only adds a reference.
    let library = unsafe { libloading::Library::new(&path) }
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let create: libloading::Symbol<CreateInstance> =
        unsafe { library.get(b"DxcCreateInstance") }.map_err(|error| error.to_string())?;
    let mut compiler: Option<Dxc::IDxcCompiler3> = None;
    unsafe {
        create(
            &Dxc::CLSID_DxcCompiler,
            &Dxc::IDxcCompiler3::IID,
            (&raw mut compiler).cast(),
        )
    }
    .ok()
    .map_err(|error| format!("DxcCreateInstance: {error}"))?;
    let compiler = compiler.ok_or("DxcCreateInstance returned no compiler")?;
    Ok((library, compiler))
}

/// Hash of the DXC compiler and validator (which signs the DXIL), read once.
fn compiler_identity() -> Result<u64, String> {
    static IDENTITY: OnceLock<Result<u64, String>> = OnceLock::new();
    IDENTITY
        .get_or_init(|| {
            let compiler = super::dxc_path();
            let mut hash = DefaultHasher::new();
            for path in [compiler.clone(), compiler.with_file_name("dxil.dll")] {
                fs::read(&path)
                    .map_err(|error| format!("{}: {error}", path.display()))?
                    .hash(&mut hash);
            }
            Ok(hash.finish())
        })
        .clone()
}

/// Compile with the same DXC arguments wgpu-hal passes (see `compile_dxc`).
fn compile(source: &str, arguments: &[&str]) -> Result<Vec<u8>, String> {
    let (_library, compiler) = compiler()?;
    let wide: Vec<Vec<u16>> = arguments
        .iter()
        .map(|argument| argument.encode_utf16().chain([0]).collect())
        .collect();
    let pointers: Vec<PCWSTR> = wide
        .iter()
        .map(|argument| PCWSTR(argument.as_ptr()))
        .collect();
    let buffer = Dxc::DxcBuffer {
        Ptr: source.as_ptr().cast(),
        Size: source.len(),
        Encoding: Dxc::DXC_CP_UTF8.0,
    };
    let result: Dxc::IDxcResult = unsafe { compiler.Compile(&buffer, Some(&pointers), None) }
        .map_err(|error| format!("DXC: {error}"))?;
    let output = |kind| -> Result<Dxc::IDxcBlob, String> {
        let mut blob: Option<Dxc::IDxcBlob> = None;
        unsafe { result.GetOutput(kind, &mut None, &raw mut blob) }
            .map_err(|error| format!("DXC output: {error}"))?;
        blob.ok_or_else(|| "DXC produced no output".into())
    };
    let bytes = |blob: &Dxc::IDxcBlob| unsafe {
        let (pointer, size) = (blob.GetBufferPointer(), blob.GetBufferSize());
        // A clean compile's error blob is empty with a null buffer, which
        // from_raw_parts forbids even for zero bytes.
        if pointer.is_null() || size == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(pointer.cast::<u8>(), size).to_vec()
        }
    };
    let errors = bytes(&output(Dxc::DXC_OUT_ERRORS)?);
    let status = unsafe { result.GetStatus() }.map_err(|error| error.to_string())?;
    if status.is_err() || errors.iter().any(|byte| *byte != 0) {
        return Err(format!(
            "DXC compile error: {}",
            String::from_utf8_lossy(&errors).trim_end_matches('\0')
        ));
    }
    let dxil = bytes(&output(Dxc::DXC_OUT_OBJECT)?);
    if dxil.is_empty() {
        return Err("DXC produced empty DXIL".into());
    }
    Ok(dxil)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_entries_round_trip_reject_damage_and_replace_older_builds() {
        let directory = tempfile::tempdir().unwrap();
        let entry = |name: &str| directory.path().join(name);
        let older = entry("beaver-path-tracer-cs_6_7-0000000000000001.dxil");
        let other_model = entry("beaver-path-tracer-cs_6_6-0000000000000001.dxil");
        let other_shader = entry("resolve-film-cs_6_7-0000000000000001.dxil");
        let current = entry("beaver-path-tracer-cs_6_7-0000000000000002.dxil");
        write(&older, b"old").unwrap();
        write(&other_model, b"6.6").unwrap();
        write(&other_shader, b"film").unwrap();
        write(&current, b"DXBC body").unwrap();
        assert_eq!(read(&current).as_deref(), Some(&b"DXBC body"[..]));
        assert!(
            !older.exists(),
            "an older build of the same shader is pruned"
        );
        assert_eq!(read(&other_model).as_deref(), Some(&b"6.6"[..]));
        assert_eq!(read(&other_shader).as_deref(), Some(&b"film"[..]));

        let mut damaged = fs::read(&current).unwrap();
        *damaged.last_mut().unwrap() ^= 1;
        fs::write(&current, &damaged).unwrap();
        assert_eq!(read(&current), None);
        fs::write(&current, b"BVDXIL01").unwrap();
        assert_eq!(read(&current), None);
    }

    #[test]
    fn trace_bindings_map_to_wgpu_hal_registers() {
        let options = options(hlsl::ShaderModel::V6_7).unwrap();
        let target = |binding| options.binding_map[&naga::ResourceBinding { group: 0, binding }];
        let register = |binding| target(binding).register;
        // Read-only storage buffers are consecutive SRVs; the one read-write
        // accumulation buffer is u0; the dynamic camera uniform is a root CBV.
        assert_eq!([1, 2, 3, 4, 6, 7, 8].map(register), [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(register(5), 0);
        assert_eq!(register(0), 0);
        assert!(target(0).restrict_indexing && !target(1).restrict_indexing);
        assert_eq!(options.special_constants_binding.unwrap().register, 1);
    }

    #[test]
    fn every_trace_shader_writes_hlsl_without_a_gpu() {
        use super::super::{ADAPTIVE, PHOTONS, RESOLVE, TRACE};
        for shader in [&TRACE, &PHOTONS, &RESOLVE, &ADAPTIVE] {
            let (source, entry, workgroup) = hlsl(shader, hlsl::ShaderModel::V6_7).unwrap();
            assert!(
                source.contains(&format!("void {entry}(")),
                "{}",
                shader.label
            );
            assert!(workgroup.iter().all(|size| *size > 0));
        }
    }
}
