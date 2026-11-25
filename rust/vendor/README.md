# Renderer reference dependencies

- `openpbr`: Adobe OpenPBR BSDF, commit `c91aad1d1ce1693e803f039d7c92c2965c4eb013`, Apache-2.0. Upstream headers and lookup tables are unmodified. Its API describes the 1.1.1 model; OpenPBR 1.1.2 is a compatible patch and its thin-wall subsurface-color correction is already present here. Beaver supplies explicit centimeter units as clarified by 1.1.2.
- `glm`: GLM 1.0.1, commit `0af55ccecd98d4e5a8d1fad7de25ba429d60e863`, MIT / Happy Bunny dual license. Only headers and the license are included.

`src/openpbr/bridge.h` maps resolved renderer inputs into the upstream API. C++ evaluates CPU materials; `build.rs` preprocesses the same headers as GLSL and translates them to WGSL using Naga for GPU materials. Shader-only lowering makes LUT dispatch and output arguments compatible with Naga without changing their calculations. No network fetch or shader compiler installation is needed at build time; a C++17 compiler is required.

The reference uses a small nonzero microfacet width for nominally smooth interfaces. Its documented camera-to-light transport convention is retained; photon tracing compensates the transmission radiance factor when transporting flux.

Windows also packages [Microsoft DXC v1.8.2505.1](https://github.com/microsoft/DirectXShaderCompiler/releases/tag/v1.8.2505.1). `tools/setup_dxc_runtime.py` downloads the official `dxc_2025_07_14.zip`, checks SHA-256 `9ad895a6b039e3a8f8c22a1009f866800b840a74b50db9218d13319e215ea8a4`, and extracts only the runtime libraries and accompanying license/release notes into the ignored `.runtime/dxc/` directory. The build copies the matching x64, ARM64, or x86 libraries beside executables. Original license files and release notes are distributed in `dxc-licenses/`; the release notes specify the license applicable to each component. No installed SDK is used at runtime.
