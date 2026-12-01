# Beaver3D

Beaver3D is an open-source desktop studio renderer for preparing, lighting, and rendering 3D assets. Built in Rust with egui and wgpu, it combines interactive navigation with progressive CPU and GPU path tracing.

**Status:** early development. Features, rendering results, and project formats may change. macOS, Windows, and Linux are targeted; the [CI workflow](.github/workflows/rust.yml) covers all three. GPU compatibility and visual results require testing on real hardware.

![Beaver3D workspace showing a character model, material controls, and the animation 
timeline](docs/images/Screenshot%202026-11-30%20183732.png)

## Rendering comparison

<table>
  <tr>
    <th width="50%">Arnold reference (goal)</th>
    <th width="50%">Beaver3D (best so far)</th>
  </tr>
  <tr>
    <td width="50%"><img src="docs/images/openpbr-goal.jpg" width="480" height="270" alt="OpenPBR Shader Playground rendered in Arnold: the reference goal"></td>
    <td width="50%"><img src="docs/images/Beaver3D.png" width="480" height="270" alt="Beaver3D's best comparison render, displayed with ACES 1.0 at +1 EV"></td>
  </tr>
</table>

The best Beaver3D result so far, displayed with ACES 1.0 at +1 EV, beside the Arnold goal. Material and lighting differences remain visible. See the [Playground preset](rust/presets/README.md) for settings and scope.

Scene and reference artwork by Nikie Monteleone, from the [OpenPBR Shader Playground](https://github.com/DigitalProductionExampleLibrary/OpenPBRShaderPlayground). OpenPBR Shader Playground Copyright 2024 Adobe. All rights reserved. Images are shown for renderer comparison under the [ASWF Digital Assets License v1.1](docs/images/OpenPBR-Shader-Playground-LICENSE.md).

## Features

- USD, OBJ and FBX import, with optional Blender and Substance 3D Painter bridges. Send edited models back to ZBrush (GoZ) and Painter.
- OpenPBR materials, HDR environment lighting, editable studio lights, and scene cameras.
- Progressive CPU/GPU path tracing, denoising, render regions, and renderer presets.
- PNG and OpenEXR output, rendering passes, and a Painted Cinema look.
- Model turntables and camera orbits with timeline playback, PNG/EXR sequences, and GIF/MP4 export.
- Portable `.beaver` projects and a dockable desktop workspace.
- Plugins: Auto Retopology rebuilds models as clean quads or triangles, Auto UV unwraps them into packed, low-stretch UV charts, and both export the result as USD or OBJ. MCP Server lets Claude and OpenAI Codex adjust settings, render and compare against a reference.

See the [application guide](rust/README.md) for feature details and limitations, the [MCP workflow guide](docs/MCP.md) for controlling the app without desktop input, the [roadmap](GOAL.md) for planned work, and the [changelog](CHANGELOG.md) for release notes.

## Build from source

Install stable Rust **1.88 or newer**, a C++17 compiler, and Python 3. Network access is needed to download dependencies and set up optional runtimes.

```sh
git clone https://github.com/cass-teri/Beaver3D.git
cd Beaver3D
```

Platform prerequisites:

| Platform | Requirements |
| --- | --- |
| Windows | Visual Studio Build Tools with Desktop development with C++, the Windows SDK, and the Rust MSVC toolchain. The first build provisions the pinned DirectX shader runtime. |
| macOS | Xcode Command Line Tools (`xcode-select --install`). The app packaging script also uses Swift and Apple's signing tools. Its legacy project converter targets macOS 14 or newer. |
| Linux | A C++ toolchain, graphical desktop, graphics drivers, X11/Wayland development libraries, and an XDG desktop portal for file dialogs. |

On Debian/Ubuntu, install the native build packages:

```sh
sudo apt-get update
sudo apt-get install -y build-essential pkg-config libxkbcommon-dev libwayland-dev libx11-dev libxi-dev libxcursor-dev libxrandr-dev libudev-dev
```

Run the desktop application from the repository root:

```sh
cargo run --release --locked --manifest-path rust/Cargo.toml
```

FFmpeg is bundled for image-sequence export to animated GIF or H.264 MP4. The
first build runs `rust/tools/setup_ffmpeg_runtime.py` with Python 3 to download
the project's checksum-pinned FFmpeg build with its notices and complete
corresponding source; later builds reuse it.
Packaged applications include it and do not require a separate FFmpeg
installation.

For USD import, provision the project-local OpenUSD/OpenColorIO runtime first:

```sh
python rust/tools/setup_usd_runtime.py
```

Use `python3` if that is your Python command. See [USD setup](rust/README.md#direct-usd-import-06) for an alternative Python installation. Blender and Substance 3D Painter integrations require those applications to be installed separately.

To build and package the macOS app, run from the repository root:

```sh
sh rust/build-macos.sh
```

The app is written to `dist/Beaver3D.app`. Local builds use ad-hoc signing; public macOS binaries need an appropriate signing and notarization process.

To build the Windows x64 installer, install [Inno Setup 7](https://jrsoftware.org/inno-setup/downloads), then run from PowerShell:

```powershell
./rust/build-windows.ps1
```

This produces `dist/Beaver3D-0.11.0-windows-x64-setup.exe` and a SHA-256 checksum. The installer includes DXC, a local Python/OpenUSD/OpenColorIO runtime, the Microsoft C++ runtime, presets, and dependency notices. It installs for the current user without administrator access. The preview installer is unsigned and still needs clean-machine GPU verification. See [the release guide](docs/RELEASING.md) for packaging and validation details. Linux packaging remains pending.

## Getting started

Open a scene through **Import scene**, or drop a supported file into the app. Left-drag to orbit, middle/right-drag to pan, scroll to dolly, and press **F** to frame the scene. Use the Materials, Lighting, and Output panels to prepare a render. Save a portable project with **Cmd/Ctrl-S**.

The [Studio Robot fixture](TestAssets/StudioRobot/README.md) provides a small scene for trying import and material rendering. The OpenPBR Playground settings in [presets](rust/presets/README.md) require the external Playground scene. This repository includes the credited comparison images above; the Playground scene files must be obtained separately.

## Contributing and support

Bug reports and focused pull requests are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) for setup, checks, and rendering bug reports. Use [GitHub Issues](https://github.com/cass-teri/Beaver3D/issues) for ordinary bugs and feature requests, and follow [SECURITY.md](SECURITY.md) for security reports.

## License and credits

Beaver3D's original code and project-owned assets are licensed under the [MIT License](LICENSE), copyright 2026 Cassandra Thompson. Third-party code, data, and artwork retain their own licenses; see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md), including the OpenPBR, GLM, Tabler Icons, OpenColorIO, and CIE attributions.
