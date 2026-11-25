# Changelog

## 0.10.1 — 2026-11-25 (Windows Preview)

First public Windows preview, based on application version 0.10.1.

- Rust desktop application with an egui workspace and CPU/GPU rendering through wgpu.
- OpenPBR materials, USD/OBJ scene import, and optional Blender and Substance 3D Painter bridges.
- HDR lighting, renderer presets, denoising, PNG/OpenEXR output, and portable projects.
- MIT project license, third-party attributions, contributor documentation, and GitHub issue templates.
- MIT-licensed Tabler outline icons for the panel and toolbar controls.
- Windows x64 preview installer with bundled DXC, Python/OpenUSD/OpenColorIO, app-local Microsoft C++ runtime, presets, and resolved dependency notices.
- Relocatable Windows Python lookup beside the installed executable, avoiding dependence on the source checkout.

The installer and checksum are available in the [v0.10.1 prerelease](https://github.com/cass-teri/Beaver3D/releases/tag/v0.10.1). Windows validation and limitations are recorded in [the preview notes](docs/releases/0.10.1-windows-preview.md). Other platform release packaging remains pending. See the [release guide](docs/RELEASING.md).
