use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::{Path, PathBuf},
};

fn fingerprint(path: &Path, hash: &mut DefaultHasher) -> io::Result<()> {
    path.hash(hash);
    if path.is_dir() {
        let mut entries = fs::read_dir(path)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()?;
        entries.sort();
        for entry in entries {
            fingerprint(&entry, hash)?;
        }
    } else {
        fs::read(path)?.hash(hash);
    }
    Ok(())
}

fn main() -> io::Result<()> {
    stage_dxc()?;
    build_openpbr()?;
    let mut hash = DefaultHasher::new();
    for path in ["src", "vendor", "Cargo.lock", "Cargo.toml", "build.rs"] {
        println!("cargo:rerun-if-changed={path}");
        fingerprint(Path::new(path), &mut hash)?;
    }
    println!("cargo:rustc-env=BEAVER_RENDER_BUILD={:016x}", hash.finish());
    Ok(())
}

// Windows uses DX12 + DXC. Stage both runtime libraries and their licenses for
// the app and native tests, without relying on a globally installed Windows SDK.
fn stage_dxc() -> io::Result<()> {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return Ok(());
    }
    let root = Path::new(".runtime/dxc");
    println!("cargo:rerun-if-changed=.runtime/dxc");
    if fs::read_to_string(root.join("VERSION")).ok().as_deref() != Some("v1.8.2505.1") {
        return Err(io::Error::other(
            "Pinned Windows DXC runtime missing. Run python rust/tools/setup_dxc_runtime.py from the repository root.",
        ));
    }
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => return Err(io::Error::other("Unsupported Windows DXC architecture")),
    };
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let profile = out.ancestors().nth(3).expect("Cargo profile directory");
    for destination in [profile.to_owned(), profile.join("deps")] {
        fs::create_dir_all(&destination)?;
        for name in ["dxcompiler.dll", "dxil.dll"] {
            copy_if_changed(
                &root.join("bin").join(arch).join(name),
                &destination.join(name),
            )?;
        }
        for name in [
            "LICENSE-LLVM.txt",
            "LICENSE-MIT.txt",
            "LICENSE-MS.txt",
            "ReleaseNotes.md",
        ] {
            let target = destination.join("dxc-licenses").join(name);
            fs::create_dir_all(target.parent().unwrap())?;
            copy_if_changed(&root.join(name), &target)?;
        }
    }
    Ok(())
}

fn copy_if_changed(source: &Path, target: &Path) -> io::Result<()> {
    let data = fs::read(source)?;
    if fs::read(target).ok().as_deref() != Some(data.as_slice()) {
        fs::write(target, data)?;
    }
    Ok(())
}

fn build_openpbr() -> io::Result<()> {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let energy_tables = [
        (
            "IdealDielectricEnergyComplement",
            "openpbr_ideal_dielectric_energy_complement_data.h",
            32768,
        ),
        (
            "IdealDielectricAverageEnergyComplement",
            "openpbr_ideal_dielectric_avg_energy_complement_data.h",
            1024,
        ),
        (
            "IdealDielectricReflectionRatio",
            "openpbr_ideal_dielectric_reflection_ratio_data.h",
            1024,
        ),
        (
            "OpaqueDielectricEnergyComplement",
            "openpbr_opaque_dielectric_energy_complement_data.h",
            32768,
        ),
        (
            "OpaqueDielectricAverageEnergyComplement",
            "openpbr_opaque_dielectric_avg_energy_complement_data.h",
            1024,
        ),
        (
            "IdealMetalEnergyComplement",
            "openpbr_ideal_metal_energy_complement_data.h",
            1024,
        ),
        (
            "IdealMetalAverageEnergyComplement",
            "openpbr_ideal_metal_avg_energy_complement_data.h",
            32,
        ),
    ];
    let mut energy = Vec::<u16>::new();
    for (_, file, count) in energy_tables {
        let data = fs::read_to_string(Path::new("vendor/openpbr/impl/data").join(file))?;
        let values: Vec<u16> = data
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join(" ")
            .split(',')
            .filter_map(|v| v.trim().parse().ok())
            .collect();
        assert_eq!(values.len(), count, "OpenPBR LUT {file}");
        energy.extend(values);
    }
    let lut_len = 1024 + energy.len();
    fs::write(
        out.join("openpbr_luts.rs"),
        format!(
            "pub(crate) const GPU_LUT_LEN:usize={lut_len};\npub(crate) const ENERGY_LUT:&[u16]=&{energy:?};\n"
        ),
    )?;
    let mut native_hash = DefaultHasher::new();
    for path in [
        "vendor",
        "src/openpbr/native.cpp",
        "src/openpbr/bridge.h",
        "build.rs",
    ] {
        fingerprint(Path::new(path), &mut native_hash)?;
    }
    let native_key = format!("{:016x}", native_hash.finish());
    let target = std::env::var("TARGET").unwrap();
    let library_name = if target.contains("msvc") {
        "beaver_openpbr.lib"
    } else {
        "libbeaver_openpbr.a"
    };
    let mut native = cc::Build::new();
    native
        .cpp(true)
        .std("c++17")
        .warnings(false)
        .include("vendor/glm")
        .include("vendor/openpbr")
        .include("src/openpbr")
        .file("src/openpbr/native.cpp");
    native.flag_if_supported("/bigobj");
    if fs::read_to_string(out.join("openpbr-native.fingerprint"))
        .ok()
        .as_deref()
        == Some(&native_key)
        && out.join(library_name).is_file()
    {
        println!("cargo:rustc-link-search=native={}", out.display());
        println!("cargo:rustc-link-lib=static=beaver_openpbr");
        if target.contains("apple") {
            println!("cargo:rustc-link-lib=c++");
        } else if !target.contains("msvc") {
            println!("cargo:rustc-link-lib=stdc++");
        }
    } else {
        native.compile("beaver_openpbr");
        fs::write(out.join("openpbr-native.fingerprint"), native_key)?;
    }

    // Both backends consume the identical, pinned upstream BSDF, including every LUT.
    // Use the host preprocessor for includes/conditionals, then Naga for GLSL -> WGSL.
    let compiler = native.get_compiler();
    let mut command = compiler.to_command();
    if compiler.is_like_msvc() {
        command.args(["/EP", "/TP", "/Ivendor/openpbr", "/Isrc/openpbr"]);
    } else {
        command.args(["-E", "-P", "-x", "c++", "-Ivendor/openpbr", "-Isrc/openpbr"]);
    }
    let output = command.arg("src/openpbr/library.cpp").output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    let mut source = String::from_utf8_lossy(&output.stdout).into_owned();
    // Read the exact reference LUT samples from the shared storage buffer. Large
    // dynamically indexed constant arrays otherwise become per-invocation arrays
    // in GPU drivers. Upstream interpolation and integer decoding remain intact.
    for name in energy_tables
        .iter()
        .map(|t| t.0)
        .chain(std::iter::once("LTC"))
    {
        let token = format!("OpenPBR_{name}_Array[");
        let position = source.find(&token).expect("OpenPBR LUT declaration");
        let start = source[..position]
            .rfind("const")
            .expect("OpenPBR const LUT");
        let end = position + source[position..].find("};").expect("OpenPBR LUT end") + 2;
        source.replace_range(start..end, "");
    }
    while let Some(start) = source.find("OpenPBR_LTC_Array[") {
        let index = start + "OpenPBR_LTC_Array[".len();
        let end = index + source[index..].find(']').expect("LTC index");
        let replacement = format!("beaver_openpbr_luts.data[{}].xyz", &source[index..end]);
        source.replace_range(start..=end, &replacement);
    }
    // Naga's SPIR-V writer cannot pass a dynamically indexed array element as
    // an out argument. Use a temporary and copy back; the Fresnel calculation
    // and its order are unchanged.
    if let Some(start) = source.find("vec3 openpbr_compute_dielectric_reflectance(") {
        let end = start
            + source[start..]
                .find("vec3 openpbr_compute_metal_reflectance(")
                .expect("OpenPBR thin-film source layout");
        let mut function = source[start..end].replace(
            "r23[color_channel]);",
            "beaver_r23); r23[color_channel] = beaver_r23;",
        );
        let body = function.find('{').expect("OpenPBR function body") + 1;
        function.insert_str(body, "\nOpenPBR_PolarizedComplex beaver_r23;\n");
        source.replace_range(start..end, &function);
    }
    // Naga cannot write GLSL's return-terminated switch cases to WGSL. Express the
    // LUT dispatcher as equivalent if/return branches, with an explicitly typed zero.
    if let Some(start) = source.find("uint openpbr_fetch_lut_unorm(") {
        let tail = &source[start..];
        if let Some(end) = tail.find("float openpbr_fetch_lut_float(") {
            let mut fixed = String::from(
                "uint openpbr_fetch_lut_unorm(const int lut_id, const int flat_index) {\n",
            );
            let mut offset = 1024;
            for (id, (_, _, count)) in energy_tables.iter().enumerate() {
                fixed.push_str(&format!(
                    "if (lut_id == {id}) return uint(beaver_openpbr_luts.data[{offset}+flat_index].x);\n"
                ));
                offset += count;
            }
            fixed.push_str("return 0u; }\n");
            source.replace_range(start..start + end, &fixed);
        }
    }
    let glsl = format!(
        "#version 450\nlayout(set=0,binding=8,std430) readonly buffer BeaverOpenPbrLutBuffer {{vec4 data[];}} beaver_openpbr_luts;\n{source}\nlayout(local_size_x=1) in; void main() {{}}\n"
    );
    let mut frontend = naga::front::glsl::Frontend::default();
    let options = naga::front::glsl::Options::from(naga::ShaderStage::Compute);
    let mut module = frontend
        .parse(&options, &glsl)
        .map_err(|errors| io::Error::other(errors.emit_to_string(&glsl)))?;
    legalize_pointer_arguments(&mut module);
    module.entry_points.clear();
    for (_, function) in module.functions.iter_mut() {
        if function.name.as_deref() == Some("main") {
            function.name = Some("beaver_openpbr_library_main".into());
        }
    }
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .map_err(|error| io::Error::other(format!("OpenPBR GLSL validation: {error:?}")))?;
    let library = naga::back::wgsl::write_string(
        &module,
        &info,
        naga::back::wgsl::WriterFlags::EXPLICIT_TYPES,
    )
    .map_err(|error| io::Error::other(error.to_string()))?;
    let shader = format!("{library}\n{}", fs::read_to_string("src/gpu/trace.wgsl")?);
    fs::write(out.join("openpbr.wgsl"), &library)?;
    // Compile each entry point with only its reachable functions. Otherwise GPU
    // drivers also compile unused legacy lobes, volume helpers and the other
    // integrator, causing excessive pipeline compilation time and memory use.
    for (entry, file) in [("main", "trace.wgsl"), ("trace_photons", "photons.wgsl")] {
        let mut module = naga::front::wgsl::parse_str(&shader)
            .map_err(|e| io::Error::other(e.emit_to_string(&shader)))?;
        module.entry_points.retain(|e| e.name == entry);
        naga::compact::compact(&mut module, naga::compact::KeepUnused::No);
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .map_err(|e| io::Error::other(format!("OpenPBR {entry} shader: {e:?}")))?;
        let wgsl = naga::back::wgsl::write_string(
            &module,
            &info,
            naga::back::wgsl::WriterFlags::EXPLICIT_TYPES,
        )
        .map_err(|e| io::Error::other(e.to_string()))?;
        fs::write(out.join(file), wgsl)?;
    }
    Ok(())
}

// WGSL accepts subobject pointers, but Naga 27's SPIR-V function-call writer
// requires pointers to whole local variables. Copy in/out around those calls.
// This changes only parameter transport, not the reference's shading equations.
fn legalize_pointer_arguments(module: &mut naga::Module) {
    use naga::{Arena, Block, Expression as E, Handle, LocalVariable, Span, Statement as S, Type};
    let pointees: Vec<Vec<Option<Handle<Type>>>> = module
        .functions
        .iter()
        .map(|(_, f)| {
            f.arguments
                .iter()
                .map(|a| match module.types[a.ty].inner {
                    naga::TypeInner::Pointer { base, .. } => Some(base),
                    _ => None,
                })
                .collect()
        })
        .collect();
    fn visit(
        block: &mut Block,
        expressions: &mut Arena<E>,
        locals: &mut Arena<LocalVariable>,
        pointees: &[Vec<Option<Handle<Type>>>],
    ) {
        let previous = std::mem::take(block);
        for (mut statement, span) in previous.span_into_iter() {
            match &mut statement {
                S::Block(b) => visit(b, expressions, locals, pointees),
                S::If { accept, reject, .. } => {
                    visit(accept, expressions, locals, pointees);
                    visit(reject, expressions, locals, pointees);
                }
                S::Loop {
                    body, continuing, ..
                } => {
                    visit(body, expressions, locals, pointees);
                    visit(continuing, expressions, locals, pointees);
                }
                S::Switch { cases, .. } => {
                    for case in cases {
                        visit(&mut case.body, expressions, locals, pointees);
                    }
                }
                _ => {}
            }
            let mut copies = Vec::new();
            if let S::Call {
                function,
                arguments,
                ..
            } = &mut statement
            {
                for (index, argument) in arguments.iter_mut().enumerate() {
                    let Some(ty) = pointees[function.index()][index] else {
                        continue;
                    };
                    if !matches!(
                        expressions[*argument],
                        E::Access { .. } | E::AccessIndex { .. }
                    ) {
                        continue;
                    }
                    let original = *argument;
                    let local = locals.append(
                        LocalVariable {
                            name: None,
                            ty,
                            init: None,
                        },
                        Span::UNDEFINED,
                    );
                    let temporary = expressions.append(E::LocalVariable(local), Span::UNDEFINED);
                    let value = expressions.append(E::Load { pointer: original }, Span::UNDEFINED);
                    block.push(S::Emit(naga::Range::new_from_bounds(value, value)), span);
                    block.push(
                        S::Store {
                            pointer: temporary,
                            value,
                        },
                        span,
                    );
                    *argument = temporary;
                    copies.push((original, temporary));
                }
            }
            block.push(statement, span);
            for (pointer, temporary) in copies {
                let value = expressions.append(E::Load { pointer: temporary }, Span::UNDEFINED);
                block.push(S::Emit(naga::Range::new_from_bounds(value, value)), span);
                block.push(S::Store { pointer, value }, span);
            }
        }
    }
    for (_, function) in module.functions.iter_mut() {
        visit(
            &mut function.body,
            &mut function.expressions,
            &mut function.local_variables,
            &pointees,
        );
    }
}
