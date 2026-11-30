use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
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
    stage_ffmpeg()?;
    embed_windows_icon()?;
    build_openpbr()?;
    let mut hash = DefaultHasher::new();
    for path in ["src", "vendor", "Cargo.lock", "Cargo.toml", "build.rs"] {
        println!("cargo:rerun-if-changed={path}");
        fingerprint(Path::new(path), &mut hash)?;
    }
    println!("cargo:rustc-env=BEAVER_RENDER_BUILD={:016x}", hash.finish());
    Ok(())
}

fn stage_ffmpeg() -> io::Result<()> {
    let root = Path::new(".runtime/ffmpeg");
    println!("cargo:rerun-if-changed=.runtime/ffmpeg");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let os = match target_os.as_str() {
        "windows" => "Windows",
        "macos" => "Darwin",
        "linux" => "Linux",
        _ => return Err(io::Error::other("Unsupported FFmpeg target OS")),
    };
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").expect("Cargo target arch");
    let expected = format!("ffmpeg-runtime-7.1.5-1/{os}/{arch}");
    let version = root.join("VERSION");
    // The setup script fetches the FFmpeg for the machine it runs on, which is
    // this build script's platform, so it cannot supply a cross-compiled copy.
    if (std::env::consts::OS, std::env::consts::ARCH) != (target_os.as_str(), arch.as_str())
        && !runtime_is_current(&version, &expected)
    {
        return Err(io::Error::other(format!(
            "Pinned FFmpeg runtime for {os}/{arch} missing. rust/tools/setup_ffmpeg_runtime.py only provisions the FFmpeg for the machine it runs on: run it on a {os}/{arch} machine and copy rust/.runtime/ffmpeg here."
        )));
    }
    provision_runtime("FFmpeg", &version, &expected, "setup_ffmpeg_runtime.py")?;
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let destination = out
        .ancestors()
        .nth(3)
        .expect("Cargo profile directory")
        .join("runtime/ffmpeg");
    fs::create_dir_all(&destination)?;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            let target = destination.join(entry.file_name());
            copy_if_changed(&entry.path(), &target)?;
            fs::set_permissions(target, entry.metadata()?.permissions())?;
        }
    }
    // Packages copy this folder, so drop files an older runtime staged here.
    for entry in fs::read_dir(&destination)? {
        let entry = entry?;
        if entry.file_type()?.is_file() && !root.join(entry.file_name()).is_file() {
            fs::remove_file(entry.path())?;
        }
    }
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
    // The DXC archive carries every Windows architecture, so the setup script
    // can provision it from any host.
    provision_runtime(
        "Windows DXC",
        &root.join("VERSION"),
        "v1.8.2505.1",
        "setup_dxc_runtime.py",
    )?;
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

fn runtime_is_current(version: &Path, expected: &str) -> bool {
    fs::read_to_string(version).ok().as_deref() == Some(expected)
}

// Pinned runtimes live in the git-ignored .runtime/ folder, so a fresh checkout
// has none, and a folder copied from another platform has the wrong one. Run
// the runtime's checksum-verifying setup script whenever its VERSION stamp is
// missing or different, so a plain `cargo build` works on every platform.
fn provision_runtime(name: &str, version: &Path, expected: &str, script: &str) -> io::Result<()> {
    if runtime_is_current(version, expected) {
        return Ok(());
    }
    let Some(python) = find_python() else {
        return Err(io::Error::other(format!(
            "Pinned {name} runtime missing and no Python 3 was found to provision it. Install Python 3, or run rust/tools/{script} with Python 3 from the repository root."
        )));
    };
    let status = Command::new(python[0])
        .args(&python[1..])
        .arg(Path::new("tools").join(script))
        // Keep the script's progress out of stdout, which Cargo reads for directives.
        .stdout(io::stderr())
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "rust/tools/{script} could not provision the pinned {name} runtime ({status}); its output is above. The first build needs network access to download it."
        )));
    }
    if !runtime_is_current(version, expected) {
        return Err(io::Error::other(format!(
            "rust/tools/{script} finished, but {} does not read {expected}.",
            version.display()
        )));
    }
    println!(
        "cargo:warning=Provisioned the pinned {name} runtime ({expected}) with rust/tools/{script}; later builds reuse it."
    );
    Ok(())
}

// The first working Python 3. Unix installs `python3`; Windows installs `python`
// and the `py` launcher, and its `python3` may be the Microsoft Store stub,
// which fails this check like a missing interpreter.
fn find_python() -> Option<&'static [&'static str]> {
    let candidates: &[&[&str]] = if cfg!(windows) {
        &[&["python"], &["py", "-3"], &["python3"]]
    } else {
        &[&["python3"], &["python"]]
    };
    candidates.iter().copied().find(|candidate| {
        Command::new(candidate[0])
            .args(&candidate[1..])
            .args(["-c", "import sys; sys.exit(sys.version_info < (3, 8))"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    })
}

// Explorer, Start menu shortcuts and the uninstall entry show the icon stored in
// Beaver3D.exe; the window icon set in main.rs only appears while the app runs.
// Embed the artwork the macOS bundle uses (build-macos.sh), and stage the same
// icon as an .ico beside the executable for the installer.
const APP_ICON: &str = "assets/beaver-app-icon-v1.png";
const ICON_SIZES: [u32; 9] = [256, 128, 96, 64, 48, 40, 32, 24, 16];

fn embed_windows_icon() -> io::Result<()> {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return Ok(());
    }
    println!("cargo:rerun-if-changed={APP_ICON}");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let (ico, res, stamp) = (
        out.join("Beaver3D.ico"),
        out.join("Beaver3D.res"),
        out.join("Beaver3D.icon-stamp"),
    );
    // This script reruns on every source edit; only re-encode when the artwork
    // or this script changes, since build scripts run unoptimized.
    let artwork = fs::read(APP_ICON)?;
    let mut hash = DefaultHasher::new();
    artwork.hash(&mut hash);
    include_bytes!("build.rs").hash(&mut hash);
    let key = format!("{:016x}", hash.finish());
    if fs::read_to_string(&stamp).ok().as_deref() != Some(key.as_str())
        || !ico.is_file()
        || !res.is_file()
    {
        let images = icon_images(&artwork)?;
        fs::write(&ico, ico_file(&images))?;
        fs::write(&res, res_file(&images))?;
        fs::write(&stamp, key)?;
    }
    let profile = out.ancestors().nth(3).expect("Cargo profile directory");
    copy_if_changed(&ico, &profile.join("Beaver3D.ico"))?;
    // link.exe and lld-link accept compiled .res files directly.
    println!("cargo:rustc-link-arg-bins={}", res.display());
    Ok(())
}

// Each image is ready to store in an .ico or RT_ICON resource: PNG at 256 px,
// 32-bit DIBs below that, matching what Windows' own tools emit.
fn icon_images(artwork: &[u8]) -> io::Result<Vec<(u32, Vec<u8>)>> {
    use image::imageops::{FilterType, resize};
    let artwork = image::load_from_memory(artwork)
        .map_err(io::Error::other)?
        .into_rgba8();
    let large = resize(&artwork, 256, 256, FilterType::Lanczos3);
    ICON_SIZES
        .iter()
        .map(|&size| {
            if size == 256 {
                let mut png = Vec::new();
                large
                    .write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)
                    .map_err(io::Error::other)?;
                Ok((size, png))
            } else {
                Ok((size, dib(&resize(&large, size, size, FilterType::Lanczos3))))
            }
        })
        .collect()
}

fn dib(image: &image::RgbaImage) -> Vec<u8> {
    let (width, height) = image.dimensions();
    let mask_stride = width.div_ceil(32) as usize * 4;
    let mut data = Vec::new();
    // BITMAPINFOHEADER; icon height counts the colour rows and the mask rows.
    for value in [40, width, height * 2] {
        data.extend(value.to_le_bytes());
    }
    data.extend(1_u16.to_le_bytes());
    data.extend(32_u16.to_le_bytes());
    data.extend([0; 24]);
    for y in (0..height).rev() {
        for x in 0..width {
            let [r, g, b, a] = image.get_pixel(x, y).0;
            data.extend([b, g, r, a]);
        }
    }
    for y in (0..height).rev() {
        let mut row = vec![0_u8; mask_stride];
        for x in 0..width {
            if image.get_pixel(x, y).0[3] == 0 {
                row[x as usize / 8] |= 0x80 >> (x % 8);
            }
        }
        data.extend(row);
    }
    data
}

fn icon_directory(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    [0_u16, 1, images.len() as u16]
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

fn icon_entry(size: u32, bytes: usize) -> Vec<u8> {
    // A stored width or height of 0 means 256 px.
    let size = (size % 256) as u8;
    let mut entry = vec![size, size, 0, 0];
    entry.extend(1_u16.to_le_bytes());
    entry.extend(32_u16.to_le_bytes());
    entry.extend((bytes as u32).to_le_bytes());
    entry
}

fn ico_file(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut file = icon_directory(images);
    let mut offset = 6 + 16 * images.len();
    for (size, data) in images {
        file.extend(icon_entry(*size, data.len()));
        file.extend((offset as u32).to_le_bytes());
        offset += data.len();
    }
    for (_, data) in images {
        file.extend(data);
    }
    file
}

fn res_file(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;
    // A 32-bit .res file starts with an empty resource entry.
    let mut file = resource(0, 0, 0, &[]);
    let mut group = icon_directory(images);
    for (index, (size, data)) in images.iter().enumerate() {
        let id = index as u16 + 1;
        file.extend(resource(RT_ICON, id, 0x1010, data));
        group.extend(icon_entry(*size, data.len()));
        group.extend(id.to_le_bytes());
    }
    // Explorer uses the first icon group, so this is the only one.
    file.extend(resource(RT_GROUP_ICON, 1, 0x1030, &group));
    file
}

fn resource(kind: u16, id: u16, memory_flags: u16, data: &[u8]) -> Vec<u8> {
    let mut entry = Vec::new();
    entry.extend((data.len() as u32).to_le_bytes());
    entry.extend(32_u32.to_le_bytes());
    for value in [0xFFFF, kind, 0xFFFF, id] {
        entry.extend(value.to_le_bytes());
    }
    entry.extend(0_u32.to_le_bytes());
    entry.extend(memory_flags.to_le_bytes());
    entry.extend(0_u16.to_le_bytes()); // LANG_NEUTRAL
    entry.extend([0; 8]);
    entry.extend(data);
    entry.resize(entry.len().next_multiple_of(4), 0);
    entry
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
    // Ray-query GPUs trace with the hardware traversal instead of the BVH loop.
    // Naga 27 cannot write ray queries as WGSL, so the reachable-function
    // pruning below runs with a stand-in for closest_hit that calls what the
    // hardware traversal calls; the stand-in is then swapped for it and the
    // result validated with ray queries.
    let (begin, end) = ("// BEGIN SOFTWARE TRAVERSAL", "// END SOFTWARE TRAVERSAL");
    let software = shader.find(begin).expect("software traversal start")
        ..shader.find(end).expect("software traversal end") + end.len();
    let mut stand_in = shader.clone();
    stand_in.replace_range(
        software,
        "fn closest_hit(ray:Ray,primary:bool,shadow:bool,plates:bool,presence:bool,target_index:u32,rng:ptr<function,u32>)->Hit {\n\
         let index=params.scene.y;let h=Hit(ray.origin.x,index,ray.direction);\n\
         if accept_hit(triangle_at(index),index,h,primary,shadow,plates,presence,target_index,rng) {return h;}\n\
         return Hit(1e30,MISS,vec3f(0.0));\n}",
    );
    let hardware_traversal = fs::read_to_string("src/gpu/hardware_traversal.wgsl")?;
    for (entry, file, source, hardware) in [
        ("main", "trace.wgsl", &shader, false),
        ("trace_photons", "photons.wgsl", &shader, false),
        ("resolve_film", "resolve.wgsl", &shader, false),
        ("converge_groups", "adaptive.wgsl", &shader, false),
        ("probe_hits", "probe.wgsl", &shader, false),
        ("main", "trace_rt.wgsl", &stand_in, true),
        ("trace_photons", "photons_rt.wgsl", &stand_in, true),
        ("probe_hits", "probe_rt.wgsl", &stand_in, true),
    ] {
        let mut module = naga::front::wgsl::parse_str(source)
            .map_err(|e| io::Error::other(e.emit_to_string(source)))?;
        module.entry_points.retain(|e| e.name == entry);
        naga::compact::compact(&mut module, naga::compact::KeepUnused::No);
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .map_err(|e| io::Error::other(format!("OpenPBR {entry} shader ({file}): {e:?}")))?;
        let mut wgsl = naga::back::wgsl::write_string(
            &module,
            &info,
            naga::back::wgsl::WriterFlags::EXPLICIT_TYPES,
        )
        .map_err(|e| io::Error::other(e.to_string()))?;
        if hardware {
            let start = wgsl
                .find("fn closest_hit(")
                .expect("closest_hit stand-in in the pruned shader");
            let mut depth = 0;
            let mut close = None;
            for (offset, character) in wgsl[start..].char_indices() {
                match character {
                    '{' => depth += 1,
                    '}' if depth == 1 => {
                        close = Some(start + offset + 1);
                        break;
                    }
                    '}' => depth -= 1,
                    _ => {}
                }
            }
            wgsl.replace_range(start..close.expect("closest_hit body"), &hardware_traversal);
            let module = naga::front::wgsl::parse_str(&wgsl)
                .map_err(|e| io::Error::other(e.emit_to_string(&wgsl)))?;
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::RAY_QUERY,
            )
            .validate(&module)
            .map_err(|e| io::Error::other(format!("OpenPBR {entry} shader ({file}): {e:?}")))?;
        }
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
