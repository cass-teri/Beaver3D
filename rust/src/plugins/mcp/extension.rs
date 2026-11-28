//! Claude Desktop extensions: a `.mcpb` bundle is a zip archive holding one
//! `manifest.json` that tells Claude Desktop how to start `Beaver3D --mcp`.
//!
//! A development build is not bundled directly. MCP clients keep the bridge
//! running while they are open, Windows locks a running executable, and
//! `cargo clean` deletes the target folder, so `rust/tools/setup_mcp_bridge.py`
//! copies the build to `rust/.runtime/mcp-bridge` and bundles that copy.

use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(super) const SETUP_SCRIPT: &str = "python rust/tools/setup_mcp_bridge.py --install";

/// Quote the executable for PowerShell on Windows or a POSIX shell elsewhere.
pub(super) fn codex_command(command: &str, development: bool) -> String {
    let command = if cfg!(windows) {
        command.replace('\'', "''")
    } else {
        command.replace('\'', "'\"'\"'")
    };
    let name = if development {
        "beaver3d-dev"
    } else {
        "beaver3d"
    };
    format!("codex mcp add {name} -- '{command}' --mcp")
}
const BRIDGE: &str = if cfg!(windows) {
    "Beaver3D-MCP.exe"
} else {
    "Beaver3D-MCP"
};
const PLATFORM: &str = if cfg!(windows) {
    "win32"
} else if cfg!(target_os = "macos") {
    "darwin"
} else {
    "linux"
};

/// For an executable inside a checkout's Cargo target folder, the stable
/// bridge copy that `setup_mcp_bridge.py` maintains for it.
pub(super) fn development_bridge(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .skip(1)
        .find(|dir| {
            dir.file_name().is_some_and(|name| name == "target")
                && dir
                    .parent()
                    .is_some_and(|crate_dir| crate_dir.join("Cargo.toml").is_file())
        })
        .and_then(Path::parent)
        .map(|crate_dir| crate_dir.join(".runtime/mcp-bridge").join(BRIDGE))
}

fn manifest(command: &str) -> Value {
    json!({
        "manifest_version": "0.3",
        "name": "beaver3d",
        "display_name": "Beaver3D",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Lets Claude read and change Beaver3D render settings, materials and the camera, render, and compare against a reference image.",
        "long_description": format!("Starts {command} --mcp, which forwards each tool call to the running Beaver3D app. Turn on Plugins > MCP Server there and keep the app open while Claude works."),
        "author": {"name": "Cassandra Thompson", "url": "https://github.com/cass-teri/Beaver3D"},
        "homepage": "https://github.com/cass-teri/Beaver3D",
        "license": "MIT",
        "server": {
            "type": "binary",
            "entry_point": command,
            "mcp_config": {"command": command, "args": ["--mcp"]},
        },
        "compatibility": {"platforms": [PLATFORM]},
    })
}

/// The `.mcpb` bundle that starts `command --mcp`.
pub(super) fn bundle(command: &str) -> Vec<u8> {
    let manifest = serde_json::to_vec_pretty(&manifest(command)).unwrap_or_default();
    zip_one("manifest.json", &manifest)
}

/// Write the bundle for `command` to `path` and ask the system to open it,
/// which hands it to Claude Desktop's installer. Returns whether it opened.
pub(super) fn write_and_open(command: &str, path: &Path) -> io::Result<bool> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, bundle(command))?;
    let opener = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    Ok(crate::process::background_command(opener)
        .arg(path)
        .spawn()
        .is_ok())
}

/// A zip archive holding one stored (uncompressed) file.
fn zip_one(name: &str, data: &[u8]) -> Vec<u8> {
    const VERSION: u16 = 20;
    const DOS_DATE: u16 = (1 << 5) | 1; // 1980-01-01, the earliest zip date.
    let (crc, size, name_len) = (crc32(data), data.len() as u32, name.len() as u16);
    let mut out = Vec::with_capacity(data.len() + 2 * name.len() + 98);
    let header = |out: &mut Vec<u8>| {
        for half in [0, 0, DOS_DATE] {
            out.extend(half.to_le_bytes()); // method, time, date
        }
        for word in [crc, size, size] {
            out.extend(word.to_le_bytes());
        }
        out.extend(name_len.to_le_bytes());
        out.extend(0_u16.to_le_bytes()); // extra field length
    };
    out.extend(0x0403_4b50_u32.to_le_bytes());
    out.extend(VERSION.to_le_bytes());
    out.extend(0_u16.to_le_bytes()); // flags
    header(&mut out);
    out.extend(name.as_bytes());
    out.extend(data);
    let directory = out.len() as u32;
    out.extend(0x0201_4b50_u32.to_le_bytes());
    out.extend(VERSION.to_le_bytes()); // made by
    out.extend(VERSION.to_le_bytes()); // needed
    out.extend(0_u16.to_le_bytes()); // flags
    header(&mut out);
    for half in [0_u16; 3] {
        out.extend(half.to_le_bytes()); // comment length, disk, internal attributes
    }
    out.extend(0_u32.to_le_bytes()); // external attributes
    out.extend(0_u32.to_le_bytes()); // local header offset
    out.extend(name.as_bytes());
    let directory_size = out.len() as u32 - directory;
    out.extend(0x0605_4b50_u32.to_le_bytes());
    for half in [0_u16, 0, 1, 1] {
        out.extend(half.to_le_bytes()); // disks, entries on this disk, entries
    }
    out.extend(directory_size.to_le_bytes());
    out.extend(directory.to_le_bytes());
    out.extend(0_u16.to_le_bytes()); // comment length
    out
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0_u32, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |crc, _| {
            (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_command_quotes_paths_and_separates_development_builds() {
        let path = "C:/Artist's Studio/Beaver3D.exe";
        let quoted = if cfg!(windows) {
            "'C:/Artist''s Studio/Beaver3D.exe'"
        } else {
            "'C:/Artist'\"'\"'s Studio/Beaver3D.exe'"
        };
        assert_eq!(
            codex_command(path, true),
            format!("codex mcp add beaver3d-dev -- {quoted} --mcp")
        );
        assert_eq!(
            codex_command(path, false),
            format!("codex mcp add beaver3d -- {quoted} --mcp")
        );
    }

    #[test]
    fn crc_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn bundle_is_a_zip_holding_the_manifest() {
        let bundle = bundle("C:\\Beaver3D\\Beaver3D.exe");
        assert_eq!(&bundle[..4], b"PK\x03\x04");
        let name_len = u16::from_le_bytes([bundle[26], bundle[27]]) as usize;
        let size = u32::from_le_bytes(bundle[22..26].try_into().unwrap()) as usize;
        assert_eq!(&bundle[30..30 + name_len], b"manifest.json");
        let data = &bundle[30 + name_len..30 + name_len + size];
        assert_eq!(
            u32::from_le_bytes(bundle[14..18].try_into().unwrap()),
            crc32(data)
        );
        let manifest: Value = serde_json::from_slice(data).unwrap();
        assert_eq!(
            manifest["server"]["mcp_config"]["command"],
            "C:\\Beaver3D\\Beaver3D.exe"
        );
        assert_eq!(manifest["server"]["mcp_config"]["args"], json!(["--mcp"]));
        let end = bundle.len() - 22;
        assert_eq!(&bundle[end..end + 4], b"PK\x05\x06");
    }

    #[test]
    fn development_builds_use_the_stable_bridge() {
        let checkout = tempfile::tempdir().unwrap();
        let crate_dir = checkout.path().join("rust");
        std::fs::create_dir_all(crate_dir.join("target/release")).unwrap();
        std::fs::write(crate_dir.join("Cargo.toml"), "").unwrap();
        let exe = crate_dir.join("target/x86_64-pc-windows-msvc/release/beaver3d-rust.exe");
        assert_eq!(
            development_bridge(&exe),
            Some(crate_dir.join(".runtime/mcp-bridge").join(BRIDGE))
        );
        let installed = checkout.path().join("Programs/Beaver3D/Beaver3D.exe");
        assert_eq!(development_bridge(&installed), None);
    }
}
