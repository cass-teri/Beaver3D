# Third-party notices

The root [MIT License](LICENSE) covers Beaver3D's original code and project-owned assets. The following code, numerical data, and artwork retain their upstream licenses. Preserve these notices when redistributing the corresponding components.

## Adobe OpenPBR BSDF

`rust/vendor/openpbr/` contains Adobe's reference OpenPBR implementation, pinned to commit `c91aad1d1ce1693e803f039d7c92c2965c4eb013`. It is licensed under Apache-2.0; see its [license](rust/vendor/openpbr/LICENSE), the distributed [license copy](rust/licenses/Adobe-OpenPBR.txt), and [vendor notes](rust/vendor/README.md).

The fitted sheen table in `rust/src/pathtrace/fuzz_lut.rs` and the corresponding GPU sheen implementation are derived from this reference. The table credits Tizian Zeltner, Brent Burley, and Matt Jen-Yuan Chiang. Beaver3D supplies the CPU bridge and build-time shader translation described in the vendor notes.

## OpenGL Mathematics (GLM)

`rust/vendor/glm/` contains GLM 1.0.1 headers, pinned to commit `0af55ccecd98d4e5a8d1fad7de25ba429d60e863`. Copyright (c) 2005 G-Truc Creation. Upstream offers MIT or the Happy Bunny License; Beaver3D uses the MIT option. Preserve the complete [upstream license](rust/vendor/glm/LICENSE).

## Tabler panel icons

`rust/assets/tabler-icons.ttf` is the unmodified outline font from the official [`@tabler/icons-webfont` v3.53.0 package](https://www.npmjs.com/package/@tabler/icons-webfont/v/3.53.0), from [Tabler Icons](https://github.com/tabler/tabler-icons).

Copyright (c) 2020-2026 Paweł Kuna. Licensed under MIT; see the complete [upstream license copy](rust/licenses/Tabler-Icons.txt).

Beaver3D embeds this font for its ten panel and toolbar symbols. The selected icons, codepoints, package integrity, and update procedure are documented in [rust/assets/README.md](rust/assets/README.md).

## OpenColorIO and the ACES display preset

`rust/presets/OpenPBR-Playground-Final.json` contains a sampled display transform generated with OpenColorIO 2.5.2 from `cg-config-v2.2.0_aces-v1.3_ocio-v2.4`. The project stores the resulting lookup table rather than the external Playground scene.

Copyright Contributors to the OpenColorIO Project. OpenColorIO and its ACES configuration project use BSD-3-Clause; the [license copy](rust/licenses/OpenColorIO.txt) accompanies the preset. Upstream sources: [OpenColorIO 2.5.2 license](https://github.com/AcademySoftwareFoundation/OpenColorIO/blob/v2.5.2/LICENSE) and [OpenColorIO-Config-ACES license](https://github.com/AcademySoftwareFoundation/OpenColorIO-Config-ACES/blob/main/LICENSE).

## CIE spectral data

The numeric `OBSERVER` table in `rust/src/pathtrace/spectral.rs` adapts the CIE 1931 2-degree colour-matching functions and standard illuminant D65 datasets. The International Commission on Illumination (CIE) publishes these under [Creative Commons Attribution-ShareAlike 4.0 International](https://creativecommons.org/licenses/by-sa/4.0/).

The adapted numeric table is distributed under the same CC BY-SA 4.0 license. Beaver3D samples 380–780 nm in 10 nm steps and scales D65 to 1 at 560 nm. This data exception does not change the license of the surrounding original renderer code. See [CIE-Data.txt](rust/licenses/CIE-Data.txt) for citations, metadata sources, and license details.

## Downloaded runtimes and package dependencies

Image-sequence encoding uses FFmpeg as a separate executable, provisioned from
the checksum-pinned imageio-ffmpeg 0.6.0 wheels by
`rust/tools/setup_ffmpeg_runtime.py`. Windows and macOS use FFmpeg 7.1; Linux
uses 7.0.2. These builds include GPL components such as libx264; the ImageIO
wrapper's BSD license does not replace the encoder's license. Builds and
packages retain the encoder's `COPYING` files, `LICENSE.md`, credits, the ImageIO
license, configuration, checksums, source archive, and provider links in
`runtime/ffmpeg/` (macOS: `Contents/Resources/FFmpeg/`). Keep these with the
executable. The bundled FFmpeg source archive excludes external libraries;
before publicly distributing the encoder, supply complete corresponding source
for its exact linked libraries and build scripts as well. See each runtime's
`NOTICE.txt` and `provenance.json` for its source and binary provenance.

FBX animation, skinning and blend-shape evaluation uses [ufbx-rust 0.11.5](https://github.com/ufbx/ufbx-rust), including its native ufbx evaluator, under the MIT alternative. Copyright (c) 2020 Samuli Raivio. The exact dependency is pinned in `rust/Cargo.lock`; its [retained license](rust/licenses/rust-supplemental/ufbx/LICENSE.txt) is included by Windows and macOS packaging.

Windows builds use Microsoft DXC v1.8.2505.1, downloaded by `rust/tools/setup_dxc_runtime.py` with a pinned archive checksum. DXC is not vendored in this source tree. Distribute its `dxcompiler.dll`, `dxil.dll`, and complete `dxc-licenses/` directory together; the included release notes identify component-specific licenses.

The bundled OpenUSD runtime includes CPython, OpenUSD, OpenColorIO, NumPy, Pillow, PyPNG, and their dependencies. Runtime setup retains the packages' license metadata; macOS and Windows packaging copy the selected runtime tree. Retain that metadata and the Python distribution's license files in binary packages.

The Windows installer includes app-local Microsoft Visual C++ runtime DLLs from the Visual Studio redistributable directory, with the accompanying redistributable information in `licenses/Microsoft-VisualStudio-Redist.txt`.

Rust crates and their dependencies are recorded in `rust/Cargo.lock`. Each retains its own package license and copyright notices. The Windows packager generates `licenses/rust/inventory.json` and collects notice texts from the exact resolved Cargo sources, supplemented with revision-specific upstream notices from `rust/licenses/rust-supplemental/`. This document identifies the directly bundled assets and reference implementations; it is not a complete inventory of every transitive Rust or Python dependency. Before distributing binaries, collect the applicable license texts and notices from the exact resolved dependencies, as described in [RELEASING.md](docs/RELEASING.md).

## Sample scenes and external applications

The Studio Robot fixture and its generation script, reference renders, and checker texture are project-owned assets covered by the root MIT License. The application icons were generated for Beaver3D; the original app icon's generation prompt is retained in `rust/assets/beaver-app-icon-v1.prompt.txt`.

`docs/images/openpbr-goal.jpg` and `docs/images/beaver3d-best.png` show the OpenPBR Shader Playground Arnold reference alongside Beaver3D's best result so far for renderer comparison. Scene and reference artwork by Nikie Monteleone. OpenPBR Shader Playground Copyright 2024 Adobe. All rights reserved. The underlying asset and its image outputs retain the [ASWF Digital Assets License v1.1](docs/images/OpenPBR-Shader-Playground-LICENSE.md), rather than the project's MIT License. Source: [OpenPBR Shader Playground](https://github.com/DigitalProductionExampleLibrary/OpenPBRShaderPlayground).

The reference image is copied unchanged. The Beaver3D image is extracted without resampling from the ACES 1.0, +1 EV panel of the existing comparison; the README places the images side by side. The external scene files are not included; obtain them from the original distributor. The optional camera override contains Beaver3D-authored opinions and requires a separate copy of the original scene.

Blender, Substance 3D Painter, ZBrush, and SpaceMouse software are separate applications or products. Their names describe optional integrations; their software is not distributed under Beaver3D's license.
