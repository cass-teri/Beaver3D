# Beaver3D

Beaver3D is a desktop studio renderer built with egui and wgpu. A CPU depth-buffer rasterizer handles navigation. A portable compute path tracer progressively refines the idle view and falls back to CPU rendering when needed. Both display through GPU textures.

## OpenPBR Playground parity fixes

A CPU reference render of the public OpenPBR Shader Playground (ASWF DPEL),
converted with Beaver's own USD bridge, showed five transport defects behind
the gap from the supplied Arnold goal image. CPU and GPU path tracing now share
these fixes:

- **Spec ranges.** Authored colours, weights, roughnesses and anisotropies are
  clamped to OpenPBR's [0, 1] ranges before they reach the reference BSDF.
  The Playground's paper and orange-juice foam use `colorcorrect gain=4`
  subsurface colours (up to 4), which made those thin walls reflect and
  transmit almost twice the light they received. Emission colour is not
  clamped, because finite USD lights encode their radiance there.
- **Media.** Free-flight sampling follows Adobe's
  `openpbr_homogeneous_volume.h` spectral MIS helpers, so chromatic subsurface
  and scattering media keep all three channels instead of collapsing each path
  to one colour (the rainbow speckle in the jar water, robot, pacifier and
  jelly toy). Scattering events sample lights, and they no longer consume the
  surface bounce budget; up to 256 events are traced per path, with Russian
  roulette after 32. The jar water's mean free path is about 0.01 cm.
- **Translucent shadows.** Shadow rays pass straight through smooth
  transmissive and subsurface surfaces using the reference
  `openpbr_translucent_shadow_weight_and_prob` (Fresnel, coat and transmission
  tint, probability from translucency and roughness), with interior media
  attenuating by extinction. This gives the bottle its soft green shadow and
  lights the jar water and other media through their boundaries. With glass
  caustics off, these shadow rays are the only way diffuse surfaces and media
  receive light through glass, as with caustics off in Arnold. Shadow rays from
  those points carry the whole translucent share, not only its smooth part.
  Paths from them that reach a light only by refracting through translucent
  surfaces or reflecting off mirror-smooth ones are left out, as are the lights
  sampled at such a surface through its refraction lobe. Before, light through
  slightly rough glass was counted twice and sparkled after denoising. Diffuse
  transmission through thin shells is unchanged, and paths seen from the camera
  through glass are unaffected. **Output → Path transport → Translucent
  shadows** turns it off and path traces those caustics; glass caustics replace
  it when enabled.
- **Light sampling.** Emitters are clustered per light and spatially, and each
  shading point chooses a cluster by power over distance (with a 15% share by
  power alone) before choosing a triangle. Previously the Playground's two
  distant window lights took about two thirds of all light samples, which left
  the lamp-lit table mostly unsampled. USD lights also no longer block the
  shadow rays of other lights.
- **Stability.** The C++ reference BSDF no longer compiles its assertions into
  the CPU renderer. A grazing fuzz-normal assertion previously aborted CPU
  renders of the Playground.

`cpu_large_usd_scene_reference` (ignored by default) renders a converted
snapshot on the CPU with the Playground display preset:

```sh
BEAVER_USD_SNAPSHOT=/path/to/snapshot BEAVER_RENDER_WIDTH=480 \
BEAVER_RENDER_SAMPLES=64 cargo test --release cpu_large_usd_scene_reference -- --ignored
```

`BEAVER_RENDER_REGION=x,y,width,height` traces part of the frame and
`BEAVER_RENDER_LINEAR` also writes the linear accumulation. The Playground
preset now enables translucent shadows, disables photon caustics and uses +1
stop of exposure: with ACES 1.0 SDR at 0 stops the corrected render is about one
stop darker than the Arnold title image, and +1 stop matches its luminance
distribution.

## OpenPBR 1.1.2 correction

CPU and GPU path tracing now use the same pinned Adobe OpenPBR BSDF, including
its diffuse, metallic edge-tint, dielectric, multiple-scattering, coat, fuzz,
thin-film, emission, and interior-volume calculations. The GPU version is
translated from the reference GLSL at build time. See [reference dependencies](vendor/README.md)
for revisions, licenses, shader compatibility lowering, and build requirements.

Material import preserves RGB texture channels, converts declared input primaries
with OpenColorIO, inherits MaterialX document color spaces, and defaults OpenPBR
lengths to centimeters independently of USD stage units. Missing OpenPBR color
metadata defaults to ACEScg; the renderer works in linear Rec.709. Unsupported
color spaces report an error instead of being treated as an approximate match.
Height-to-normal and four-corner ramps can be baked alongside the existing graph
subset. Source layers and textures remain unchanged.

USD opinions authored over a referenced MaterialX graph (at
`<material>/<node>.inputs:*`, as `materials/material_assignment.usda` does for 24
Playground materials) now apply to the recovered graph, including colour-space-only
opinions on texture files. Existing graph connections keep precedence, as in USD.
Material textures with 8 bits per channel are stored as 8-bit texels (4 bytes
instead of 16) and may be up to 16384 pixels per edge; float textures keep the
4096-pixel limit.

Automatic haze, automatic glass softening, and the filename-based playground
bottle frosting have been removed. Explicitly authored Beaver look settings
still apply. Re-import older USD snapshots to obtain corrected material data.
Raster navigation remains an approximate lighting preview; path tracing is the
material reference. Texture-resolution and subdivision budgets can still limit
USD scene fidelity, independently of the material model. Earlier version notes
below describe the previous implementation.

Windows uses DirectX 12 and a packaged Microsoft DXC runtime. The build stages
`dxcompiler.dll`, `dxil.dll`, and `dxc-licenses/` beside both the app and native
tests; distribute these companions with the executable. Shader debug output is
disabled to keep DXC optimization enabled; API validation remains available.
The runtime is pinned and downloaded only by the setup command below, with an
explicit SHA-256 check. The build itself works offline after setup.

DXC takes minutes to optimize the full reference path tracer (449 s, plus 109 s
in the NVIDIA driver, on an RTX 3080 Ti system). Beaver3D therefore builds the
GPU pipelines in the background at launch and caches the signed DXIL in
`%LOCALAPPDATA%\Beaver3D\ShaderCache`. It writes the same HLSL wgpu would for
the trace bind group (a native test compares the two), compiles it with the
bundled DXC and wgpu's arguments, and passes the result to the driver through
wgpu's DXIL passthrough. Later launches build the path-tracer pipeline in about
0.05 s. Entries are keyed by HLSL, shader model, compiler arguments and the DXC
DLLs, so shader, naga or DXC updates rebuild them. Damaged or rejected entries
fall back to wgpu's own compilation. While a pipeline builds, the status bar and
render pane show its progress, and MCP reports it as `gpuShaders`. Deleting the
folder is safe.

For the Windows x64 preview installer, run `./rust/build-windows.ps1` from the repository root with Inno Setup 7 installed. It bundles DXC and a relocatable Python/OpenUSD/OpenColorIO runtime, presets, Microsoft C++ runtime DLLs, and dependency notices. The installer and checksum are written to `dist/`; see [the release guide](../docs/RELEASING.md).

The material-model, texture-decoding, USD importer, and static GPU checks pass.
Native pipeline compilation is checked without dispatching work. Vulkan remains
unverified: its compile-only check was stopped after reaching roughly 20 GB of
host memory, prompting the Windows switch to DX12/DXC. First compilation of the
full reference shader takes several minutes; later launches use the DXIL cache. Visual parity remains pending
the user's test; no further playground render or automatic app launch was run.

## Run

A final-quality settings preset for the supplied Playground scene is available
in [presets/OpenPBR-Playground-Final.json](presets/OpenPBR-Playground-Final.json).
Load it through **Presets → Load studio preset…** after importing the USD. The
updated loader merges this preset's rendering/display settings while retaining
the scene camera, lighting, and environment. See [preset settings and scope](presets/README.md).

Install stable Rust (1.88 or newer) and Python 3, then from the repository root:

```sh
cargo run --release --locked --manifest-path rust/Cargo.toml
```

The first build provisions the pinned FFmpeg runtime, and on Windows the pinned DXC runtime, by running their setup scripts in `rust/tools/` (standard library only). It needs network access once; later builds reuse `rust/.runtime/`. A runtime copied from another platform is replaced automatically.

The code targets macOS, Windows, and Linux. Only macOS has been verified locally. The repository includes a three-OS CI build/test matrix. Linux needs a graphical desktop, graphics drivers, X11/Wayland libraries and an XDG desktop portal for native file dialogs; see the workflow for build packages.

To build a double-clickable macOS app:

```sh
sh rust/build-macos.sh
```

Output: `dist/Beaver3D.app`. The bundle is locally ad-hoc signed; distributing to other Macs requires developer signing/notarization. Windows/Linux run the executable produced by Cargo.

Windows builds open only the application window when launched directly or from
a shortcut. Background helpers also run without console windows. Command-line
benchmark and render-worker modes retain redirected input/output. In PowerShell,
pipe command-line invocations to `Out-Host` (for example,
`& ./rust/target/release/beaver3d-rust.exe --benchmark 100 | Out-Host`) to wait for
the GUI executable to finish and display its output.

## Render regions and renderer presets

Enable **Render region** in the Output panel and enter X, Y, width, and height
in output pixels. X and Y start at the top left. The viewport outlines the
region and the final image uses the region's dimensions. Tracing preserves
the full-frame camera and includes neighboring pixels needed by denoising and
the style finish. Raster output is cropped after rendering.

In the renderer controls, expand **Viewport refinement** or **Final render**
to set that target's kernel, backend, or surface-bounce override. Both targets
inherit the shared values by default. Each target's **Renderer presets** menu
saves and recalls its overrides, sample count, and output settings. Final
presets also include framing and the render region. Named presets are stored
in the project.

## Distributed final rendering

Install a build from the same Beaver3D source and lockfile on every worker. Make
the executable available as `beaver3d-rust` in the worker's noninteractive SSH
PATH. On macOS the packaged executable is `Beaver3D.app/Contents/MacOS/Beaver3D`.
Configure public-key authentication and verify each worker's host key before
launching the coordinator from a terminal.

```sh
BEAVER_RENDER_NODES=render-a,renderer@render-b \
BEAVER_RENDER_CACHE="$HOME/Library/Caches/Beaver3D/render-tiles" \
BEAVER_RENDER_KIB_PER_SEC=16384 \
./dist/Beaver3D.app/Contents/MacOS/Beaver3D
```

Start a final render from the Output panel. Each listed host or SSH alias runs
one CPU worker and requests another tile when it finishes its current one.
The coordinator sends the evaluated scene and embedded assets once per worker.
It assembles the linear accumulation and applies final denoising and display
settings. If a node disconnects or times out, the coordinator traces its
unfinished tiles locally. The status bar reports completed tiles. Adaptive
sampling, Info Channel, and the neural radiance cache continue to use local
rendering.

| Environment variable | Default | Effect |
| --- | --- | --- |
| `BEAVER_RENDER_NODES` | Unset | Enables distributed rendering for up to 32 comma-separated SSH hosts or aliases. Use SSH configuration for custom ports. |
| `BEAVER_RENDER_TILE_EDGE` | 64 | Tile edge in pixels, from 8 to 256. |
| `BEAVER_RENDER_KIB_PER_SEC` | 0 | Optional per-node application payload rate in KiB/s. Zero leaves transfers unpaced. |
| `BEAVER_RENDER_SNAPSHOT_MIB` | 512 | Maximum scene snapshot size per worker, from 1 to 512 MiB. Larger scenes use the local renderer. |
| `BEAVER_RENDER_TIMEOUT_SECS` | 300 | Maximum time without progress on a worker connection, from 10 to 86,400 seconds. Allow enough time for scene setup and a full tile. |
| `BEAVER_RENDER_CACHE` | Unset | Enables an on-disk cache of complete tiles keyed by renderer build and scene snapshot. Interrupted renders can reuse completed tiles on the next attempt. |

Use workers you trust with the scene and its embedded textures. A configured
cache retains the scene snapshot and render tiles until you remove them.

## Features restored from the Swift edition

- **Workspace** has eight independently dockable panels. Drag a header onto another
  panel to reorder it, or onto a dock's drop area. Use the header menu or the
  viewport **Panels** menu to float a panel in a native window or reset layout.
  Dock placement and ordering are saved. Closing a floating window returns the
  panel to its default dock.
- **Camera** offers scene-camera selection, Save/Restore View, and perspective
  depth of field with F-stop and focus distance. Imported USD cameras retain roll,
  projection, and authored optics. Shift snaps rotation rings to 15° steps.
  The Rotate inspector also offers a configurable step for its axis buttons.
- **Lighting** includes editable key, fill, and rim lights, key shadow softness,
  the imported-light switch, and the five Swift lighting looks. Custom lighting
  presets keep their environment image and appear in the Lighting panel. The
  macOS app can read the old custom library. Use **Presets** to save or load a
  full studio settings JSON file, including framing and camera.
- **Output** supports the export shadow catcher, the Filmic and legacy Reinhard
  view transforms, and up to 128 path-tracing bounces. Ground shadows are
  composited into PNG alpha or the chosen background. The optional sharp-glass
  caustics estimator uses the CPU and finite emitters. Its radius trades detail
  for noise.
- **Materials** expose the complete Swift parameter set. CPU and GPU path tracing
  evaluate rough diffuse, thin-film interference, RGB dispersion, transmission
  scattering, anisotropic subsurface walks, and separate coat normals and tangents.
  These implementations use Rust's layered RGB renderer and can differ from
  the former Swift Metal renderer. The navigation rasterizer approximates lighting
  and supported surface effects.
- **Asset** exposes subdivision levels 0–3 when a retained USD source is available.
  Apply the new level with the frame and variant controls. Meshes can fall back to
  a lower level when they exceed the refinement budget. This re-evaluates authored
  materials from the retained source.
- **Projects** save in place after a portable Rust project has been opened or saved.
  **Save as** creates a separate project. The packaged macOS app also reads
  native Swift `Asset.scn` and `Camera.scn` archives through a bundled SceneKit
  converter. Save a new portable copy from Rust to use the project on other OSes.

### ZBrush GoZ and SpaceMouse

Use **File → Import GoZ SubTools** or drop one or more `.GoZ` files. Imported
SubTools keep their PolyGroups, face-corner UVs, PolyPaint, and supported color
and normal maps. Later transfers replace matching source paths while preserving
the other SubTools and the studio rig.

Build the app and run `python rust/tools/install_goz.py --install` on Windows,
or `python3 rust/tools/install_goz.py --install` on macOS, to register it with an
initialized ZBrush installation. On Windows, first run
`python rust/tools/setup_mcp_bridge.py`; returns from ZBrush reuse the open app
through that stable bridge, with **MCP Server** enabled. They append/update linked
SubTools without saving the project. Errors are written to `Receive.log` in the
shared `GoZApps/Beaver3D` folder. Restart ZBrush after installing the entry.
**File → Import latest GoZ** and **Append latest GoZ** also read the shared transfer list.

**File → Send to ZBrush…** sends models back on Windows and macOS. Choose the
models in the dialog. Each becomes a GoZ file in ZBrush's shared
`GoZProjects/Default` folder (under `%PUBLIC%\Pixologic` on Windows and
`/Users/Shared/Pixologic` on macOS), and Beaver runs `GoZBrushFromApp` so ZBrush
loads them. Beaver checks its GoZ registration and selects itself as the sending
application before notifying ZBrush. Missing registration is reported before
launching the GoZ importer: ZBrush 2022 can crash when no valid GoZ application
is selected. Installing the entry while ZBrush is running requires a restart.

- A model imported from ZBrush rewrites the file it came from, so ZBrush updates
  that SubTool. If its triangles, PolyGroups and UVs are unchanged, as after
  moving, rotating or scaling it, only the vertex positions are rewritten and the
  rest of the file is kept, so ZBrush can keep its subdivision levels, masks and
  creases.
- Changed topology, such as an Auto Retopology rebuild, replaces the SubTool's
  mesh. Quads from the source or the rebuild are kept, with UVs, PolyPaint and one
  PolyGroup per material slot (imported PolyGroup numbers are reused).
- Other models become new SubTools. Beaver links them to their new files, so the
  next send updates the same SubTools and ZBrush's reply replaces them in place.
  As with any GoZ link, that reply replaces the model's materials with PolyGroups.
- Lights and image layers are not sent. Positions are sent as they appear in
  Beaver, in scene units; new SubTools use the axis layout of a ZBrush SubTool in
  the same send.

SpaceMouse uses Fermium-Ooze's camera-local free-flight directions on Windows
and macOS: slide the cap to strafe, lift/lower to move along the camera's up
axis, push/pull to fly forward/backward, and tilt/twist to look around in place.
Hold middle mouse to enable roll, as in the game. Pitch stops at ±89°.
Flight can pass through and beyond the subject without an orbit-distance
boundary; movement speed does not shrink as you approach it. The camera position
is saved with the project and shared by viewport, picking, and CPU/GPU rendering.
Navigation works while
Beaver3D is focused and the viewport is visible; it pauses during text entry,
model/light dragging, and geometry loading. Save your work and relaunch a newly
built app to activate updated device support.

Windows reads 3Dconnexion/Logitech multi-axis HID devices through Raw Input,
including split and combined six-axis reports and devices connected after
launch. Motion is scaled by elapsed time, with a small neutral dead zone and a
timeout for lost reports. Device buttons are not mapped on Windows; use the
viewport's framing controls. On macOS, install the 3Dconnexion driver; the Fit
button frames the current asset.

## Surface shader presets

Choose **Output → Surface shader** to apply a look to the whole scene.
The viewport and PNG export share the selection, which is saved with the
project. **Finish strength** adjusts the ink or paint applied over the
lighting and palette. Existing projects without a selection open in **OpenPBR**.

| Preset | Look |
| --- | --- |
| Toon | Clean lighting bands with restrained silhouette and crease lines |
| Anime Cel | Cooler cel shadows, a pale rim, and fine violet ink |
| Inked Comic | Bold contours, interior ink, and cross-hatched shadows |
| Soft Cartoon | Smooth lighting and lightly drawn silhouettes |
| Oil Paint | Two scales of contour-following paint with pigment variation and canvas weave |
| Watercolor | Transparent pigment washes, granulation, and pooling around edges |
| Gouache | Layered matte paint with simplified blocks of opaque color |
| Soft Pastel | Layered chalk streaks and paper tooth |
| Painted Cinema | UV-anchored pigment, soft shading, editable palette, and lighting passes |

A geometry-aware finish uses depth, normals, and material boundaries to keep
linework and paint on the intended surface. Brush marks and paper texture are
composed in the rendered frame. The finish supports transparent PNGs and
preserves emissive and transmissive surfaces. Path tracing adds cast shadows
from studio and area lights and uses the existing glass shading for transmission.

### Painted Cinema passes

Choose **Painted Cinema** and select a **Render pass** to isolate key, fill,
rim, ambient, mesh-light diffuse, specular accents, emission, or other
transport. Other transport carries the camera environment and paths outside
the painterly lighting model, including physical glass shading. The
**Material base color** pass shows the textured surface color before lighting.

Select **Composite** and open **Linear light mix** to grade the contributions before the
display transform. Mix gains preserve the palette derived from the original
lighting. Reset the mix to restore unity gains.

Enable **OpenEXR export**, render, and click **Save EXR…** to save the selected
pass or composite as a single RGBA float image. EXR uses the path tracer's
sample averages before denoising, the paint finish, exposure, and display
transforms. Render each pass with identical camera, lighting, and sample
settings for external compositing. Add the eight lighting and transport RGB
passes and use coverage alpha once. Base color is a utility pass.

### Matte paintings and 2D effects

In **Models → Add image layer**, choose **Matte painting** for a background
plate or **2D effect** for a smaller foreground card. Beaver3D fits the image to
the current camera on a planar proxy and embeds it in the project. Use a PNG
with an alpha channel for smoke, sparks, and other soft edges.

Select the layer in **Models** to move, rotate, scale, or adjust its opacity.
The proxy stays in world space when the camera moves. Nearby geometry
occludes it, and overlapping layers composite by depth. Cards contribute
camera color while scene lighting, shadows, and reflections trace through
them. Path tracing samples their alpha at render time, so soft edges converge
as samples accumulate.

## Reference framing and glossy convergence

The viewport now fits the selected output frame inside the workspace, using the
same crop and focal scale as PNG export. Changing **Output → Framing** updates
both raster navigation and path tracing. New USD imports default to 16:9 and 128
preview samples; existing saved project settings remain intact. **Restore scene
camera** returns to the supported authored USD camera after navigation. Both the
progressive and completed import paths apply that camera.

CPU and WGSL use visible-normal GGX sampling for base reflection, coat and rough
glass, with matching reflection/refraction PDFs for MIS. This reduces wasted
samples and large grazing-angle weights while retaining the existing BSDF.
Rough-glass events on the wrong macro-surface hemisphere are rejected rather
than interpreted as a different event. These changes improve convergence; full
OpenPBR lobe and color-management parity with the supplied goal remains pending.

## OpenPBR fuzz and reference validation

CPU and GPU path tracing now evaluate the Disney volume LTC fuzz layer using
the coefficients bundled with Adobe OpenPBR. Fuzz weight, color and roughness
support textures and material controls. The layer attenuates the underlying
coat/base and uses a matching LTC sampler and MIS PDF. Its sampling probability
is a bounded reflectance heuristic; this remains a layered renderer rather than
full OpenPBR conformance. Raster navigation does not evaluate fuzz.

GPU camera coverage now comes from the primary intersection, separately from
bounce termination, and the integrator reuses that intersection. Native tests
cover textured fuzz CPU/GPU agreement, partial-tile alpha and halo consistency.
An independent hemisphere integral checks sampled fuzz energy at multiple views
and roughness values. The lookup data retains its Apache-2.0 attribution.

The large playground check now requires a current snapshot with finite lights;
older snapshots were incorrectly usable with the test's studio lights disabled.
Re-import the source USD to refresh old snapshots. `BEAVER_RENDER_WIDTH` controls
the reference check width (default 512), alongside `BEAVER_RENDER_SAMPLES`.

## Glass convergence follow-up

CPU and WGSL now apply decoded normal-map variance to the rough dielectric lobe
as well as base reflection. Unmapped smooth glass retains its authored roughness.
Russian roulette compensates for the reversible radiance scaling at dielectric
interfaces, preserving more paths through nested glass without changing their
transport weights or clamping highlights. These changes target glass sparkle and
convergence; they do not implement missing OpenPBR lobes or reference OCIO color
management.

## Skin and subsurface scattering

Choose **Material → Apply material preset → Skin** to set up a dielectric
surface with subsurface scattering. The preset uses separate diffuse and
subsurface tints and lets red light travel farther than green or blue. If the
material already has a base color map, the preset uses it for subsurface color
unless a dedicated map is assigned.

Adjust **Subsurface weight** and open **Subsurface scattering** to edit the
color, radius in centimeters and RGB radius multipliers. Each input also accepts
a texture map. CPU and GPU path tracing use a bounded, isotropic random walk
with a diffuse exit. Closed geometry gives light a path through thin features
such as ears. The effect is visible in progressive path tracing and path-traced
exports. Raster navigation uses the surface color and roughness.

## Glass, authored lighting and presentation (0.10)

A TIFF decode correction removes the false rainbow/static color pattern from
RGB TIFFs carrying a fourth sample marked `ExtraSamples=Unspecified`, including
the playground wall textures. A private header copy lets the decoder reconstruct
all four stored samples correctly; the unspecified sample is then discarded as
opaque padding. Original source/project texture bytes are preserved. The
regression fixture covers LZW compression with horizontal prediction. Reopening
an existing project applies this texture fix without changing its materials.

The CPU and WGSL path tracers now render isotropic dielectric reflection and
refraction, exact dielectric Fresnel/TIR, smooth delta transmission, thin-wall
transmission, and colored Beer–Lambert absorption in up to eight nested closed
solids. Transmission weight/color/depth maps are evaluated at the hit. Imported
USD absorption depths are converted from stage units into the normalized render
scene. `rustCamera` remains the navigation model. This is a layered extension of
the existing BSDF, not the complete Adobe reference OpenPBR implementation.

A GGX coat lobe attenuates the underlying layer and supports coat weight,
roughness, IOR and color maps. **Material** now exposes transmission, absorption
color/depth, and coat controls. Closed surfaces require consistent outward
winding. Cameras starting inside media, intersecting/nonmanifold volumes, volume
scattering in transmissive glass, dispersion, thin film, anisotropy, and separate coat
normals remain unsupported. Thin-wall transmission is an ideal straight-through
sheet model. With translucent shadows off, rough-glass caustics converge through ordinary path sampling.

USD rectangle and sphere lights become finite emissive surfaces in the render
snapshot, with authored transforms, color, intensity, exposure and normalization.
They participate in the existing emitter MIS/BVH, reflections, refractions and
shadows, but are hidden from primary camera rays and raster navigation. Spheres
use a 12 × 24 tessellation. New imports with finite lights disable the extra
studio key/fill lights; those controls remain available. Textured lights,
color-temperature evaluation, non-unit diffuse/specular light multipliers and
other light types still need additional work. Light geometry does not enlarge
Fit bounds.

Smooth Catmull–Clark USD cages now receive one uniform subdivision level before
triangulation, including shared position topology, boundary rules, face-varying
UV seams (face-varying UVs are smoothed on their own topology according to
`faceVaryingLinearInterpolation`; `cornersOnly`/`cornersPlus2` follow `cornersPlus1`
and `all` stays linear), holes, material subsets, stage units/up axis and mirrored transforms.
The bridge accepts `subdivisionLevels` 0–3. **Output → Renderer → Max USD
subdivision level** caps that request for all USD meshes on import, append and
re-evaluation. The default cap is 3 and a cap of 0 uses the control cage. For an
already evaluated USD stage, use **Apply frame, variants and subdivision** in
the Scene panel to rebuild the geometry with the current output settings.
**Adaptive USD subdivision** optionally chooses the level separately for each
mesh using its root-mean-square cage edge length in world-space meters.
**Adaptive LOD bias** targets 10 cm edges at zero. Each +1 halves the target
length and each −1 doubles it. The requested subdivision level and renderer
cap still apply. Import, append and stage re-evaluation all use this setting.
Camera movement leaves the evaluated mesh intact. Animated transforms or points
can change the selected level when evaluating another USD frame.
Refinement is bounded to cages with at
most 50,000 faces and a 400,000-quad step budget. Creased/corner-tagged, Loop,
unsupported-boundary and larger cages retain the existing smooth control-cage
fallback with diagnostics. UVs interpolate linearly inside each face; adaptive
OpenSubdiv conformance and displacement are not implemented. Source USD cages
remain in the packaged source for re-evaluation.

Both raster and path-traced display use the same fitted filmic curve after
exposure and before sRGB encoding. This is a display approximation, not an OCIO
reference match. **Output → Framing** adds a 16:9 crop that preserves the square
frame's horizontal coverage, for both raster and path-traced PNGs. New USD imports
use 256 export samples and 12 bounces; existing explicit project settings remain
saved. The raw/denoised preview switch remains available.

Reconstruction now includes a robust local luminance-outlier pass and a local
variance estimate. Transmissive first hits avoid the widest spatial pass to
retain refracted detail. Raw accumulation and alpha are unchanged; strength zero
still bypasses reconstruction exactly. The combined reconstruction halo is 15
pixels. Filtering is biased and can soften detail; higher samples are still
useful.

Re-import the original USD, or re-evaluate its retained source, to recover the
new light geometry and subdivision in older snapshots. Build with
`sh rust/build-macos.sh`; the resulting **Beaver3D.app** is version 0.11.0.
The build refreshes the bundle's modification date as well as replacing its
executable atomically.

Validation includes Snell/Fresnel/TIR and rough-glass/coat sampled-energy tests,
colored-glass CPU/Metal agreement, finite-light import normalization, subdivision
cube positions and UV seams, raw-preserving firefly removal, and halo-tile export
checks. The playground snapshot contains 8,727,109 triangles, 54 recovered
MaterialX materials and five finite lights. The native comparison is saved as
`rust/target/playground-metal.png`.

## Render convergence and preview sharpness (0.9)

The path tracer now explicitly samples emissive mesh triangles on both CPU and GPU. Selection uses area and estimated texture emission, with nonzero support for small bright texels. Shadow rays respect geometry and cutout opacity. Light samples and BSDF-hit emission use matching solid-angle PDFs and MIS, reducing the rare, very bright contributions that previously appeared as colored speckles. Camera-visible emissive objects retain their brightness; no radiance clamp is applied to raw samples.

HDR environments now use a solid-angle-weighted importance distribution. Every source texel contributes to a bounded sampling grid, so small bright regions are retained; a uniform support floor covers dark regions and bilinear texture boundaries. Rotation and BSDF-miss MIS use the same proposal. The base-surface model also adds an approximate normal-map specular anti-aliasing term from filtered normal length. The original material values remain unchanged.

Default path previews are **800 pixels wide at 64 samples**, replacing the 384-pixel/32-sample default. **Output → Path Tracing → Preview width** offers 384, 512, 800 and 1024 pixels. The height follows the viewport aspect ratio, bounded to 1024. GPU previews render as one progressive frame up to 1024×1024; large PNG exports retain the existing 512-pixel halo-tiled path. Existing explicit sample settings are preserved. Higher resolution/sample targets require more work, and low-sample frames remain noisy while refining.

Tests verify emissive sampling reduces measured low-sample error, matches a BSDF-only energy reference, and respects blockers/cutouts. HDR tests verify PDF normalization, rotation, retained bright regions and variance reduction against cosine sampling. Native Metal tests compare CPU/GPU area-light estimates and cover the full 2.92-million-triangle scene. Raw/denoised comparison, alpha, export, cancellation and halo-tile regressions remain in place.

These are sampling and preview-quality improvements. At version 0.9, glass/transmission, coat, subsurface, and authored light rigs were still pending.

## Shader Playground material/GPU fix (0.8)

External `.mtlx` references attached to USD material prims now resolve without a `usdMtlx` file-format plugin. The bridge reads the explicitly referenced MaterialX material, reconstructs its graph in a private USD session, and keeps binding by USD path. Original layers and textures are never edited. MaterialX graph support includes color correction, 16-bit PNG sources, normal-map channel conversions and HDR results represented as a PNG16 texture plus a multiplier. Bakes keep their source resolution within a 32M-texel working budget (previously 1024 pixels for normal graphs and 2048 for other graphs) and are cached using graph values and image content. Results that are exact in 8 bits, such as the inverted-green channel shuffle of Substance normal maps, are stored as 8-bit PNG (sRGB for colours); other results remain lossless 16-bit linear PNG. Unsupported nodes still produce per-input diagnostics.

UDIM files form cached atlases at **Output → Renderer → UDIM texture resolution** pixels per tile (1024, 2048 or 4096; default 2048, previously a fixed 1024), never upscaled, limited to 16384 per atlas edge and Beaver's 512 MiB image-decode allocation. Atlas coordinates retain UDIM placement and V orientation. The saved USDZ includes an override layer containing the recovered graph, atlas image bindings and UV transforms. A relocation test hides the original source directory and re-evaluates the USDZ successfully. Cache files live in the OS temporary directory under `beaver-usd-atlases-v2` and `beaver-usd-graphs-v8`; changed source images/graph values invalidate their entries.

The editor requests the selected adapter's supported buffer capacities instead of wgpu's portable 128 MiB storage baseline. The Apple M5 exposes a 4096 MiB storage binding limit; the Shader Playground triangle buffer needs about 401 MiB. Texture arrays automatically fit a 2 GiB resident image budget (512 MiB before the Playground parity work), capped by the device's storage binding limit, updating every binding to the resized dimensions. This reduces resident texture resolution for large scenes in both GPU preview and GPU export, while retaining embedded source textures and CPU image data. Hardware or allocation failures still fall back to CPU with the actual requested/available buffer size in the reason.

Supported perspective cameras named `_mainCU` or `_main` now frame the imported scene when they have no roll. Position uses stage units/up axis; the authored focal length stays in the UI and the sensor aperture supplies a separate film-scale setting. Other cameras retain Fit framing. Full camera models and imported analytic-light rendering remain pending.

Verified against the user's Shader Playground asset: **2,916,653 triangles and 54 recovered MaterialX materials**, rendered directly on Metal. The explicit large-scene native test accepts a converted snapshot through `BEAVER_USD_SNAPSHOT` and writes `target/playground-metal.png`. At the time, layered material lobes, limit-surface subdivision and authored light rigs were still pending; `heighttonormal` and `ramp4` graphs currently report diagnostics.

## USD loading fix (0.7.1)

Geometry is now converted in array batches and appears before material textures, graph baking, environments and USD source packaging finish. On the StudioRobot regression asset, the release worker measured approximately 0.46 seconds to geometry and 0.62 seconds to full import on Apple M5, excluding the viewport's first raster frame. See [the profiling report](benchmarks/usd-import.md) for the original bottleneck, measurement limits, tests and a repeatable `--benchmark-usd FILE` command. Cancellation/failure restores the previous scene; saving, export and material editing wait for the completed material stage.

## Phase 7: USD OpenPBR material graphs

Version 0.7 follows `mtlx` USD surface terminals into OpenPBR shader networks, including NodeGraph outputs and material interface inputs. Materials retain USD prim paths and shader IDs, so similarly named materials remain separate. Resolved OpenPBR inputs remain in the portable material document, including parameters beyond the Rust shading model. The packaged USD source retains the original graphs, including unsupported connections.

The importer now evaluates common pointwise MaterialX nodes: multiply, add, subtract, divide, mix, invert, extract/separate, combine3, clamp, power, remap, constant, convert/dot, and normalmap. Image math runs in linear light; alpha remains raw. Result textures are lossless 16-bit linear PNGs, with named UV sets and placement retained. Direct high precision image bindings remain supported. Graph baking supports 8-bit images and 16-bit PNGs up to 4096×4096, with shared dimensions/UV placement for multiple images. Outputs are bounded previews; HDR results use a texture multiplier. Arbitrary procedural nodes, external MaterialX source-asset shaders, displacement and general procedural graphs remain unsupported and generate diagnostics where encountered. Version 0.8 adds explicitly referenced MaterialX documents and UDIM preview atlases. Supported inputs can still load when a different input fails.

Raster, CPU and GPU rendering now evaluate base weight, dielectric specular weight/color/IOR, and emission color/luminance, including their textures, alongside the existing base color, metalness, roughness, normal and cutout inputs. The Material panel exposes the added controls and texture slots. IOR-derived normal-incidence reflectivity follows the OpenPBR specular-weight convention; the renderers still use the existing approximate GGX/Schlick base model rather than the complete reference OpenPBR BSDF. Emission intensity is not a calibrated photometric pipeline.

Earlier builds warned about unsupported layered material and geometry inputs while retaining their authored values and textures.

Open [tests/fixtures/OpenPBRStudy/OpenPBRStudy.usda](tests/fixtures/OpenPBRStudy/OpenPBRStudy.usda) with **Import scene** for a four-sphere material study. The generator lives in `tools/create_openpbr_fixture.py`. Tests exercise context preference, interfaces, NodeGraphs, named UVs, packed alpha, linear graph math and 16-bit output, package reload, base reflection controls, textured emission, and native Metal/CPU agreement.

## Phase 5: guided denoising and raw comparison

Version 0.5 adds **Output → Denoising → Denoise render**, a **Strength** slider (default 0.50), and **Show raw preview**. Denoising is enabled by default for progressive path tracing and path-traced PNG export, on both CPU and GPU backends. The raw comparison is viewport-only: it switches between retained images immediately and does not restart the render or change export settings. Changing enable/strength settings restarts preview refinement. Strength zero bypasses reconstruction exactly.

The denoiser runs on CPU in linear light before the display transform. CPU and GPU tracing measure per-pixel luminance and chroma variance from the camera samples. Three edge-aware à-trous passes combine those estimates with center-ray normals, depth, textured albedo, roughness and material identity. Stable color and lighting detail resist smoothing, and firefly suppression requires both a local outlier and noisy samples. Refraction and optional atmospheric scattering use a separate transmission filter. Raw radiance, alpha, partial coverage, background and directly visible emitters are preserved.

Dark pixels with residual chroma variance get a local color correction guided by
geometric normals. Matching neighbor luminance before blending keeps shadow
brightness and contrast intact across normal-map detail.

Preview filtering updates at 4, 8, 16, … samples and at the final sample count. Raw frames continue updating between filtered frames. The viewport labels the selected image **RAW** or **DENOISED**. Exports reconstruct the final accumulated result when enabled and the start sample has been reached. CPU reconstruction uses bounded tiles; GPU export renders a 15-pixel overlap around each 512-pixel core tile, matching the filter's full support, then crops the result to avoid seams. Cancellation remains available during guide generation and filtering; PNG commit still happens only after reconstruction completes.

The enable switch uses the `denoise` boolean. Strength uses the `rustDenoiseStrength` field. Raster preview/export is unaffected. The macOS packager replaces the executable by rename so updating a bundle does not truncate a running executable. Save your work and relaunch the app to load a newly built version.

### Denoising, compositing, and camera output

- **Renderer → Denoising** has a starting sample and interval for viewport
  reconstruction. Automatic mode starts at four samples and updates at powers
  of two. Completion triggers a final reconstruction after the chosen minimum.
  Atmospheric scattering can use the transmission filter, and Painted Cinema
  passes can be denoised before PNG or linear EXR output. **2× AI upsampling**
  traces final images at half width and height and reconstructs them with
  trained, gradient-conditioned filters. The training script and inputs are
  listed in `tools/train_upsampler.py`.
- **Path Trace Post-Processing** applies bloom, glare and chromatic aberration
  to linear radiance before the display transform. Linear OpenEXR data remains
  scene-referred.
- **Render Layer** isolates a model or USD mesh in the path tracer with
  transparent coverage. Other objects still occlude and contribute to
  lighting. **Painted Cinema → Render pass** includes shadow loss and glossy
  reflection. **Linear light mix** composites the lighting AOVs before display.
- **Render EXR layers…** traces the Painted Cinema composite and individual
  passes into a floating-point multipart OpenEXR. It includes object and
  material Cryptomatte parts with two ranked IDs per pixel. The passes trace
  sequentially, so this takes longer than a single render.
- **Deep OpenEXR** exports CPU path-traced visible point samples with a
  per-pixel sample cap and merge tolerance in scene units. Render regions keep
  the full-frame display window. Ground shadows, background and atmospheric
  intervals are excluded from the deep sample geometry.
- **Camera → Path traced projection** offers equirectangular panorama and
  side-by-side stereo with eye separation and convergence. Depth of field
  supports aperture blades and aspect ratio. For motion blur, **Capture shutter
  start**, then move the camera, edit a model, or evaluate a USD frame with
  matching topology. Shutter open and close are fractions of the captured
  interval. Camera parameters persist in the project and geometry captures
  live in the current session. These camera effects use CPU path tracing.

## Phase 4: portable GPU compute

Version 0.4 adds **Output → Path Tracing → Auto / prefer GPU** (the default) and **CPU renderer**. Both preview refinement and PNG export use this preference. The viewport shows the renderer actually in use, including the backend/device name or a CPU fallback reason. The preference is stored as the Rust-specific `rustRenderBackend` project setting.

With multiple compute adapters, choose **All GPUs** in **Output → Renderer** to
distribute tiles across devices for viewport refinement and final renders.
Each device holds a copy of the render scene and takes another tile when it
finishes its current one. Progress counts completed pixel-samples across all
devices. If a GPU fails to initialize or render, the job restarts on the CPU.

For out-of-core tracing, set **GPU buffer budget (MiB)** in **Output → Renderer**.
If the scene exceeds the budget or the triangle or texture storage binding
limit, the GPU uploads triangle and full-resolution texture pages on demand
from host memory. The page cache is local to each tile. Samples replay with the
same seed after a page fault. Automatic budgeting retains the usual texture
resizing for resident scenes and can page oversized triangle buffers. On
Windows it also fits the video memory budget the OS gives Beaver3D, less what
Beaver3D already uses and a tenth spare: a scene that does not fit there, with
its ray tracing acceleration structure, pages with the software BVH rather than
spilling into system memory.
The BVH, materials and light tables must fit on the device. Paged tiles use one
sample lane, and an oversized tile working set or photon caustics that require
paging trigger CPU fallback.

GPU sample batches are paced to about half a second each. A batch that takes
longer shrinks the following ones, down to one sample per submission, and
faster batches grow back toward **Parallel samples (GPU)**. Only a single
submission that takes more than 30 seconds counts as a stalled GPU and
restarts the render on the CPU.

The WGSL compute shader runs BVH traversal, the existing base-surface BSDF, textures, UV0/UV1, tangent normals, cutout opacity, environment sampling, indirect lighting and emission on the wgpu device already used by the editor. It targets Metal, Vulkan and DirectX 12 without requiring hardware ray-tracing extensions. Native execution has been verified on Metal / Apple M5; Vulkan and DirectX runtime testing is still needed. The existing three-OS CI matrix validates Rust builds and the WGSL shader offline.

GPU export uses tiles of at most 512 × 512 pixels, with 32-bit floating-point radiance accumulation. Progress is weighted by completed pixel-samples across tiles. Cancellation is checked between bounded dispatches and during texture upload. Final PNG conversion, alpha encoding and atomic file commit use the same path as CPU export.

Decoded images are shared with the CPU renderer, then uploaded as linear RGBA16F texture-array layers. GPU values above 65,504 are clipped to the half-float range, and half precision plus different random sequences can produce small CPU/GPU differences. Original embedded image bytes and environment files remain unchanged in saved projects. Identical decoded material images share an array layer. Array layers use the largest source dimensions; scenes exceeding device storage/texture limits or the 512 MiB image-array budget use the CPU renderer instead. Recoverable shader/resource errors also select CPU and report the reason. Choosing **CPU renderer** bypasses GPU compute explicitly.

GPU acceleration does not add new OpenPBR layers; Phase 5 adds guided denoising for both backends. The material/rendering boundaries described below still apply.

## Phase 3: progressive path tracing

Version 0.3 enables **Progressive path tracing** in the viewport. Navigation and edits show the raster preview immediately, cancel old work and restart refinement after 400 ms of inactivity. The preview is bounded to 384 pixels wide and 512 pixels high, independent of display DPI, and defaults to 32 samples. Wireframe uses raster mode.

**Output → Path Tracing** controls preview samples, render samples and surface bounces. **Render** defaults to a path-traced snapshot at the output resolution, 64 samples and four surface bounces. Both renderers accept 1–2,048 render samples and 1–32 bounces; the UI offers common values. Sample/bounce values use the integer settings `pathTraceSamples` and `pathTraceBounces`. Preview engine and sample preferences are Rust-specific settings.

The background worker uses a triangle BVH. The CPU renderer uses up to eight CPU workers, leaving one logical CPU available where possible. Its textured base-surface model combines Fresnel-weighted diffuse reflection with isotropic GGX reflection, shadow rays, environment/BSDF multiple importance sampling, indirect bounces and Russian roulette. Untextured material emission is visible and can illuminate other geometry. Cutout opacity and both UV sets follow the raster texture conventions. Linear radiance accumulates before exposure, Reinhard display mapping and sRGB encoding. Transparent PNGs use antialiased coverage and straight alpha.

Click **Render** to preview the current viewport in the right pane. During path tracing, the status bar shows sample progress and **Cancel render**. The render uses the scene and camera as they were when you clicked **Render**. **Refine viewport while idle** is off by default and is a separate user preference: only its checkbox or settings-search control changes it. Scene/project loads, import failures, presets and MCP cannot change it. When enabled, idle viewport refinement pauses while rendering. Once the render is complete, click **Save PNG…** to the left of **Render** to choose a destination. The app saves the completed image at the configured output resolution and keeps the preview visible. PNG encoding writes to a temporary file beside the destination and renames it into place after encoding succeeds.

CPU and GPU modes share the same material model. Thin film, anisotropy and ground-shadow compositing remain pending. Guided denoising is available as described above. Key and fill are editable directional lights. Imported light rigs and their colors are not reproduced fully. Small bright HDR sources can need many samples, and large exports can be slow.

## Phase 2: textures and environments

Version 0.2 adds texture map controls to **Material**, HDR lighting to **Lighting**, and keeps environment files in Rust Save As projects. Choose **UV checker** to try texturing without an external image, then **Lighting → Studio dome** to try an embedded HDR environment. Both are stored in the same portable form as imported assets.

Texture maps support PNG, JPEG and TIFF, embedded as OpenPBR data. Each binding has RGB/R/G/B/alpha selection, sRGB or linear interpretation, UV0/UV1 selection, repeat and offset. OpenPBR input values multiply sampled texels. Loading a map resets its multiplier to one; base color becomes a tint. Surface looks replace base color/metallic/roughness maps with uniform values. Other material inputs remain intact.

Normal maps use tangent-space +Y. Opacity is an alpha cutout at 0.5, not blended translucency. Bilinear texture previews use up to 4K decoded maps.

Radiance `.hdr` environments retain floating-point values above one. PNG/JPEG/TIFF environments are interpreted as sRGB. Environment strength, rotation and optional background affect the viewport and PNG export; transparent export hides the background while keeping illumination. The raster preview approximates diffuse irradiance and blurred reflections; the progressive path tracer samples environment radiance directly. Neither mode provides reference color-management matching. Version 0.6 also decodes EXR environments as linear HDR.

## Working features

- Orbit, pan, dolly, frame asset, perspective/orthographic cameras, focal length, wire overlay and composition guides.
- OBJ and FBX import with materials and textures (see [OBJ and FBX import](#obj-and-fbx-import)), plus drag-and-drop of meshes and project folders.
- Material slots, search, editable base color/tint, metallic and roughness, texture maps, and quick material looks.
- Key/fill/environment lighting, exposure, HDR environment import/rotation, and a procedural studio dome.
- Progressive idle refinement and asynchronous path-traced PNG export at 512–4096 pixels, with square framing, transparent backgrounds, progress and cancellation.
- Portable project loading, Save, and Save As.

Left-drag to orbit, middle/right-drag to pan, scroll to dolly, F to frame, Cmd/Ctrl-S to Save.

## Portable projects

A `.beaver` project is a directory. It contains `Asset.mesh.json` for the renderable mesh and embedded materials and `Studio.json` for studio settings. Beaver3D retains unknown settings fields and copies any original `Environment.*` file into the new project directory. Projects with multiple environment files are reported as ambiguous.

Older portable meshes without UV1 use UV0 as a fallback. The packaged macOS app can also convert SceneKit-only projects.

## Direct USD import (0.6)

**Import scene** opens `.usd`, `.usda`, `.usdc`, `.usdz`, OBJ or FBX; dropping a file works too. OpenUSD 26.11 resolves composition, references, payloads, native and point instances, visibility, material bindings and face subsets. The selected frame becomes a world-space triangle snapshot, with inverse-transpose normals, polygon triangulation, stage units/up axis and two named UV slots. USD Preview Surface and simple OpenPBR/MaterialX image connections map into the existing renderer. Missing assets and unsupported graph nodes appear in **USD scene report** in Properties.

Imports run in an isolated, cancellable worker. Replacing a scene clears the viewport immediately. A neutral geometry preview appears while materials continue loading. Append keeps the current scene visible. Failure or cancellation restores the previous scene. A saved project contains its render snapshot and `Source.usdz`, packaged by OpenUSD with resolved dependencies. In the scene report, choose a frame or variant and click **Apply frame / variants** to re-evaluate the retained source. USD source data survives save and reload.

This is import/render support, not full USD rendering parity: subdivision uses a smooth control cage; curves, volumes and analytic primitives are reported as unsupported. Authored camera/light descriptions are retained in the report, but rendering uses Fit framing and studio/environment lighting. General procedural shader graphs, UDIMs and complete OpenPBR lobes are not evaluated; the supported pointwise graph subset is described above. There is no USD editing/export workflow.

For development on macOS, Windows or Linux, provision the local runtime once:

```sh
python3 rust/tools/setup_usd_runtime.py
```

Alternatively set `BEAVER_USD_PYTHON` to a Python 3.12 installation with `rust/tools/requirements-usd.txt` installed. `rust/build-macos.sh` provisions and bundles the relocatable runtime, including package licenses, so the Mac app requires no separate Python installation. Windows/Linux builds require the provisioned runtime or that environment variable; standalone installers for those platforms remain pending.

EXR environment maps are decoded to linear HDR alongside Radiance HDR. Run `python rust/tools/test_import_usd.py` with the SDK runtime for composition/instance/frame/variant/package tests. The Rust integration test imports StudioRobot (58,734 triangles, seven material slots), renders it, then saves and reopens the retained USD source.

## OBJ and FBX import

**Import scene** and **Append model** read Wavefront `.obj` and Autodesk `.fbx` files directly; neither needs Blender or the OpenUSD runtime. Each file becomes one model in Scene Collection, with a material slot per source material. Problems that do not stop the import, such as missing texture files, unsupported maps or skipped cameras, are listed under **Asset warnings** in Properties.

**OBJ.** Faces of any size are triangulated; concave polygons are ear-clipped in their own plane. Where the file has no normals, smoothing groups (`s 1`) give smooth normals and `s off` gives flat ones. Per-vertex colors (`v x y z r g b`) are imported. Lines, points and free-form curves are skipped. OBJ has no units, so coordinates are used as written.

MTL materials map to OpenPBR: `Kd`/`map_Kd` base color, `Pr`/`map_Pr` roughness, `Pm`/`map_Pm` metalness, `Ke`/`map_Ke` emission, `d`/`Tr`/`map_d` cutout opacity, `norm` and normal-map `map_Bump`/`bump`, `Ni` IOR, `Pc`/`Pcr` coat, `Ps` fuzz and `aniso`. Without `Pr`, roughness comes from `Ns`: files written by Blender use the inverse of Blender's conversion, others a Phong-to-microfacet conversion. Without `Pm`, `illum 3` materials take their metalness from `Ka`, as Blender writes them. Transparent materials with `illum` 4, 6, 7 or 9 become transmissive glass, tinted by `Tf`. A textured base color ignores `Kd`, as in Blender. Map `-o`, `-s` and `-imfchan` options apply; `-bm` strength does not. Grayscale bump (height) maps, `map_Ks`, `map_Ns` and `disp` are reported and skipped.

**FBX.** Binary and ASCII FBX 7.x files (FBX 2011 and newer) are read. Model hierarchies are flattened to world space, including FBX pivots, pre- and post-rotation, rotation order and geometric transforms; mirrored models keep outward normals. Geometry is converted to meters, Y up, using the file's unit and axis settings. Authored normals, two UV sets, per-polygon materials and RGB vertex colors are kept; vertex colors multiply the base material color. Meshes without normals are smoothed by smoothing group. Instanced meshes import once per instance, and hidden models are omitted while hidden.

Materials use Phong and Lambert values (diffuse, shininess, opacity and emission) and the base color, metalness, roughness and emission of 3ds Max PBR and Physical materials and Maya Stingray and Arnold materials. Textures connected to base color, normal, bump, roughness, metalness, opacity and emission are imported, whether embedded in the FBX or stored beside it. Files written by Blender also follow its conventions for metalness and roughness. Specular/glossiness materials are approximated as metal/roughness. Grayscale bump maps become tangent normal maps with linear height samples, wrapped central differences and the authored `BumpFactor`; height strength uses UV-space units. `NormalMapFactor`, common PBR normal-strength properties, and Blender's `BumpFactor` scale normal-map X/Y slopes. Converted maps retain UV placement and are embedded in the project. Normal and bump detail are combined when both use the same UV placement; differing placements retain the normal map and report the skipped map. Imported normal strength is baked into the texture, so all render backends agree.

**FBX animation.** Transform curves, animation layers, skinning and progressive blend shapes are evaluated at the file's frame rate. Animated files open at the beginning of their first take. The bottom **animation console** shows one track per animated model: its take as a clip, keyframe markers read from the take's curves and, when expanded, one row of keys per animated node. One playhead drives every track; each track keeps its own take and holds its first or last pose outside it. **M** mutes a track so it holds its pose, and **S** solos it. The primary track (highlighted; click another track's name to change it) sets the frame rate, ruler and In/Out range. The transport plays forwards or backwards at ¼× to 2× speed, once, looping or ping-pong between In and Out, and steps whole frames; the display shows the frame number and SMPTE timecode. Click or drag on the ruler or a lane to scrub whole frames (hold Alt for fractional frames), drag the ruler's brackets to set In and Out, use Ctrl + wheel to zoom and Shift + wheel or middle-drag to pan. Keyboard: Space plays, Shift + Space plays backwards, ←/→ step a frame, and Home/End or Shift + ←/→ jump to In/Out. Each track evaluates geometry in its own background worker; fast scrubbing coalesces to the latest frame. The viewport uses its navigation renderer during playback and resumes progressive refinement when paused. Authored visibility changes can hide or reveal complete meshes. Imported cameras, lights, curves and NURBS surfaces are still skipped. External geometry caches and rig constraints require baked geometry/animation. FBX 6 and older files continue to show the re-export error.

**Render sequence…** renders the primary track's In–Out range with a positive integer step, evaluating every live (unmuted or soloed) track at each frame, using the current final-render camera, materials, lighting, backend, resolution, sampling and crop. Each frame gets evaluated geometry and an independent render accumulation. PNG is display-referred; checking **EXR** exports scene-linear RGBA (Info Channel sequences use PNG). Output goes into a new `Beaver3D-animation-*` subfolder of the chosen folder, with numbered images and `sequence.json` recording the source frame rate, stepped playback rate and the rendered tracks. Existing frames are protected. Cancellation keeps completed frames. Automatic FBX shutter motion blur is not provided; captured still-frame shutter geometry is cleared for sequences.

**Sequence Export** opens automatically after a sequence completes. Choose **MP4
(H.264)** or **Animated GIF**, adjust FPS and width, then click **Export…**. Height
follows the source aspect ratio; MP4 pads odd dimensions to even pixel counts.
The default FPS comes from the sequence metadata, including its render step.
**Choose sequence folder…** loads an older Beaver3D render folder with its
`sequence.json`; a partially rendered sequence exports the frames it has. GIF supports
looping or one playback, with delays rounded to 10 ms (100 FPS maximum).
PNG retains its rendered display colors. Linear EXR uses the current scene's
display settings; load the original scene and display preset to reproduce its
look. Transparent pixels are composited over black. Encoding runs in the
background with progress and cancellation. A complete export is committed only
after successful encoding, and existing files are protected.

FFmpeg is included beside development builds and in Windows/macOS packages;
users do not need to install an encoder. The first Cargo build runs
`rust/tools/setup_ffmpeg_runtime.py`, which downloads the project's
checksum-pinned FFmpeg build for the platform and keeps its licenses,
provenance and complete corresponding source under `.runtime/ffmpeg/`.
`rust/tools/build_ffmpeg_runtime.sh` builds those archives from pinned FFmpeg
and x264 sources; the FFmpeg runtime workflow builds, tests and publishes them.
Cross-compiling needs the target platform's runtime copied into
`rust/.runtime/ffmpeg/`, since the script provisions the FFmpeg for the machine
it runs on.

Animation sources, take selections, frame numbers and material-slot mappings are retained in portable projects. Appended animated models become separate console tracks. Frame changes preserve material edits, model placement, other models, studio lights and image layers. Camera framing remains fixed while playing; use **Frame all models** to reframe the current pose. Vertex-color encoding uses explicit layer `ColorSpace` metadata when present, otherwise Blender's default sRGB convention and linear colors for other exporters; vertex alpha is not imported.

**Textures.** Map paths written on another computer still resolve. Beaver3D tries the path as written, then relative to the model, then the file name, ignoring case, beside the model, in its immediate subfolders (such as `textures/`) and in an FBX `<name>.fbm` folder. TGA, BMP and DDS (DXT1/3/5) maps are converted to PNG on import; PNG, JPEG, TIFF, HDR and EXR maps are kept as they are. Imported maps are embedded in saved projects.

## Verify

```sh
cargo test --locked --manifest-path rust/Cargo.toml
cargo clippy --locked --manifest-path rust/Cargo.toml --all-targets -- -D warnings
```

Project fixtures live under `tests/fixtures/`. Tests exercise material/UV0/UV1 interchange, embedded texture metadata, HDR file preservation, native-archive-free reopening, packed channels and color conversion, UV sampling, normal/cutout rendering, environment rotation/transparency, project round trips, malformed geometry, OBJ/MTL and FBX import.

Renderer tests also cover BVH/brute-force agreement, parallel rays, BSDF reciprocity and sampled energy, indirect color bounce, cutout shadows, emission, camera projection, deterministic accumulation, alpha encoding and cancellation before/after progress. The app has been visually checked reaching its preview sample target on macOS.

For native GPU regression checks on a desktop with compute access:

```sh
cargo test --manifest-path rust/Cargo.toml native_compute_regression -- --ignored --nocapture
```

This explicit GPU test checks emission against CPU output, texture/HDR and normal-map agreement, cutout coverage, partial tiles, real GPU PNG export, cancellation and CPU fallback under deliberately restricted device limits. It is ignored in the default headless test run; the WGSL parser/validator and host-layout tests run normally.

Denoising tests cover measured error reduction on a noisy constant signal, exact raw preservation, strength-zero bypass, normal/depth/albedo/material boundaries, emitter/background/coverage preservation, CPU preview/PNG agreement and cancellation. Full-frame and halo-tiled results match exactly in both synthetic tests and a native Metal render whose surface crosses an export-tile boundary.

## Geometry performance baseline

CPU and GPU tracing visit the BVH in depth-first order using subtree escape
indices and compute slab reciprocals once per ray. GPU nodes occupy 32 bytes,
and GPU denoising reuses the same scene geometry and BVH for its guides.

A repeatable headless benchmark and measured Apple M5 results are in [benchmarks/README.md](benchmarks/README.md). Roughly five million untextured triangles completed the CPU workload, but raster navigation fell to about 2 FPS at 800×600. This is not a maximum scene-size guarantee. Use the benchmark to compare future viewport changes.

### Blender files

Import scene accepts `.blend` files, including geometry, UVs, material assignments,
Principled BSDF values and image textures supported by Blender's USD exporter.
Install Blender 4.1 or newer and make `blender` available on PATH, or set
`BEAVER_BLENDER` to its executable path. Standard installations are detected
automatically: `/Applications/Blender.app` on macOS, the newest version under
`Program Files\Blender Foundation` on Windows, and Steam libraries (including additional
libraries listed by Steam). The OpenUSD
runtime described above is also required.

Blender runs in the background with automatic file script execution disabled.
The current saved scene/frame is exported with render evaluation, then imported
through the cancellable USD pipeline. Textures are copied into the temporary
export and retained with the USD source when saving a Beaver project; the original
`.blend` is unchanged. Re-evaluation uses that retained USD snapshot, so changes
to the Blender file require importing it again. Procedural shaders and arbitrary
node graphs are limited to Blender's USD Preview Surface conversion; bake these
to image textures in Blender for predictable results.

**Blender animation.** When object, armature or shape-key animation (keyframes,
drivers or NLA strips) is present, Blender also bakes the scene's frame range to
an FBX with its own exporter, so constraints, IK and drivers arrive as motion. Beaver
pairs the two exports by material: materials and textures come from USD, and the
meshes of each paired material take their geometry from the animation. The scene
becomes one track in the animation console, named after the file, with the
scene's frame rate and frame range as its take and In/Out range. It opens at the
frame the file was saved at, and appending further animated files adds more
tracks. The export prepares names and visibility in memory only: materials with
characters USD cannot use are renamed consistently (`Paint.Red` becomes
`Paint_Red`), faces without a material receive `BeaverDefault`, and render
visibility and render-level subdivision apply to both exports. Problems are
listed in the USD scene report; an animation that cannot be paired leaves the
scene static instead of failing the import.

Cameras, lights and material values are not animated. Deformation that FBX
cannot carry, such as simulation caches, geometry nodes and animated modifiers
other than Armature, keeps the saved frame's shape. Animated scenes take their
geometry from the timeline, so **Apply frame, variants and subdivision** is not
available for them; import the `.blend` again instead.

Run `python3 rust/tools/test_export_blend.py` for exporter API compatibility tests.
With Blender and the OpenUSD runtime installed, `cargo test -- --ignored
blender_animation` builds animated fixtures with
`tools/blend_animation_fixture.py` and checks object, armature, shape-key and
constraint motion end to end.

### Substance Painter projects

Import scene accepts `.spp` files through an installed, licensed Substance 3D
Painter. macOS Adobe, Windows Adobe (`Program Files\Adobe`) and Steam installations
are detected automatically; set `BEAVER_PAINTER` to the executable for other locations. The bundled OpenUSD
runtime performs conversion; Blender is not required for this importer.

Beaver connects to Painter at `localhost:60041`, supporting IPv4 and IPv6 loopback
listeners. It starts Painter with `--enable-remote-scripting` if the local scripting
service is unavailable. If Painter is already running without scripting, close
and relaunch it with that flag before importing. Painter must finish startup and
any licensing dialogs before import can continue. Startup waits up to three minutes
with elapsed-time progress. When another saved project is open, Beaver can switch
to the selected SPP if Painter reports that the current project has no unsaved
edits. Save any pending changes in Painter before retrying a switch. If the
selected project is already open, Beaver imports its current state, including
unsaved edits. Beaver never saves Painter projects.

The importer exports a triangulated mesh, material assignments and available
base color, roughness, metallic, OpenGL normal, emissive and opacity maps through
a self-contained export configuration (no installed export preset is required). UV tiles use the existing
USD/UDIM importer. Layer stacks, masks and procedural materials are flattened
into textures; editable Painter layers do not transfer. Standalone height,
displacement and additional shader channels are not imported. Renamed Texture Sets are matched using their original mesh material names. Unsupported stack
layouts or unmatched mesh/material names fail instead of silently assigning
textures to the wrong surface.

Imported surfaces are named after their Texture Sets and remember the `.spp`
they came from, so edited geometry can be sent back. Imported textures and a USD
snapshot are retained in saved Beaver projects.
The `.spp` is unchanged; reimport to refresh from Painter. Cancelling stops
Beaver's bridge and leaves Painter open; an export already executing in Painter
may finish there.

**File → Send to Painter…** sends models back to Painter:

- When every chosen model came from one `.spp`, Beaver writes them as an OBJ and
  Painter replaces that project's mesh, as **Edit → Project configuration** does.
  Layers and strokes stay, Texture Sets are matched to the surfaces' Texture Set
  names, and new surfaces get Texture Sets of their own. If the new mesh would
  remove an existing Texture Set, Beaver stops instead: include the models that
  use it, or choose **Create a new Painter project instead**.
- Models that came from no Painter project, or that option, create a new project
  with OpenGL normals. UVs past the first tile use the UV Tiles workflow; Painter
  unwraps surfaces without UVs on releases that support automatic unwrapping.
- Painter's open project is switched or closed only when it has no unsaved
  changes. Unsaved edits in the target project itself are kept. Beaver never saves
  the Painter project; review the result and save it in Painter.
- Geometry, UVs, normals and surface assignments are sent, including moves and
  retopology. In Painter 12.1 or newer, textures and OpenPBR material edits also
  transfer into editable **Beaver3D OpenPBR** groups, with one fill per channel
  and independent shader settings per Texture Set. Existing paint layers stay;
  earlier Beaver groups are hidden and kept for review.
- Ordinary maps retain their original image bytes. Texture multipliers, packed channels, colour/UV transforms and UDIM atlases are
  baked into floating-point EXR tiles; secondary UV maps are rasterized into the
  exported UV layout at up to 4096 pixels per edge. Colour maps use explicit sRGB
  encoding; data and OpenGL normal maps use their corresponding colour spaces.
  Painter exposes some OpenPBR inputs only as shader constants: their values
  transfer, but textures on them are retained in labelled User channels and
  reported rather than silently discarded. Layered shader stacks require a new
  OpenPBR project. The full source material JSON is kept alongside the maps.
- Each OBJ and its maps stay in a separate hand-off folder in Beaver3D's local cache (`%LOCALAPPDATA%\Beaver3D\Painter` on
  Windows, `~/Library/Caches/Beaver3D/Painter` on macOS) because Painter remembers
  it as the project mesh. Scenes imported from Painter before this change need one
  reimport of the `.spp` to link their surfaces; until then they create a new project.

Tests: run `rust/tools/test_painter_usd.py`, `rust/tools/test_painter_send.py`
and `rust/tools/test_painter_materials.py`
with the OpenUSD runtime Python.
With Painter scripting enabled and a sample available, set `BEAVER_TEST_SPP`
and run `cargo test --manifest-path rust/Cargo.toml painter_import_retains --
--ignored --nocapture` for mesh/texture import and project save/source reload.

### Editable area lights

In **Lighting → Scene lights**, choose **+ Add area light**. Select a light in
that list or click its square viewport marker. Drag the red X, green Y or blue Z
arrow to move along a world axis; drag the center square to move parallel to the
camera view. Press Escape during a drag to restore its starting position. Drag
elsewhere in the viewport to orbit as before.

The inspector edits position, aim target, width, height, color, intensity and
enabled state; **Delete light** removes it. Area lights emit toward their aim
target and stay out of the camera image. Their wireframes and gizmos are editor
overlays. They affect the navigation preview approximately and both CPU/Metal
path tracing and PNG exports with sampled emission and shadows. The path-traced
preview refines after movement stops. Light geometry and editable properties
save in `.beaver` projects without changing model framing. This editor creates rectangular area lights. The existing **Key light** and
**Fill light** also appear in Scene lights when the Lighting panel is opened.
Select either to edit its color, intensity, position, and aim target or move it
with its viewport gizmo. These settings persist with the project and apply to
raster, CPU and Metal rendering. Moving a directional
source changes its angle toward the aim target, rather than introducing distance
falloff. Disable it with Enabled when required.

### Append models

**Import scene** and **Append model** accept USD, Blender `.blend`, Painter `.spp`,
OBJ, FBX, GoZ meshes and `.beavergoz` transfer lists. Use **Open project** or **Append
project** for `.beaver` projects. Both GoZ modes support selecting multiple
SubTools and, on macOS, reading the latest ZBrush transfer. Import updates
linked SubTools. Append adds independent copies, even when the same SubTool
is already present. Hold Shift while dropping a scene or project to append it.
Appended geometry keeps its authored coordinates and material/texture
bindings; models with the same origin may overlap. The current camera, studio
settings, lights and environment are preserved. Press **F / Frame asset** to
frame all models after appending.

USD/Blender/Painter/OBJ/FBX append jobs install only a complete validated import, so
cancelling or failing leaves the existing scene intact. Appended names appear
in the Scene Collection. Saving a `.beaver` project retains the combined mesh,
materials, textures, light edits and framing. The original USD source is retained
when present; appended sources are stored as flattened mesh snapshots. Frame and
variant re-evaluation is disabled for assembled scenes to avoid replacing the
combined mesh with a single source stage.

### Position models with viewport gizmos

Imported and appended models appear in **Scene Collection** with their material
slots. Appended projects retain their individual model groups. Select a model there, click its mesh, or click its square
pivot marker to show its bounding box and move gizmo. Drag the red X, green Y or
blue Z arrow to translate on a world axis; drag the center square to move parallel
to the view. Drag elsewhere to orbit normally. Escape cancels the active move.

The selected model has numeric **Model position** controls, a rename field and
**Reset position** in the left panel. Geometry, positions and group membership
save with the project. Moving a model leaves other models, lights, UVs, normals
and texture bindings intact, and preserves the camera framing until **F** is
pressed. Moved geometry is used by navigation preview, path tracing and export.

Projects saved before model grouping was introduced have no reliable per-append
boundaries: their existing combined mesh opens as one movable group. Reimport and
append those pieces again to give them independent gizmos. New appends retain
separate groups automatically.

### Rotate and scale models

Select a model, then choose **Move**, **Rotate** or **Scale** in Scene Collection.
Shortcuts are **W / E / R** while a model is selected and no text field is active.
Rotate uses colored axis rings; the center handle provides free rotation. Scale
uses local X/Y/Z handles, with uniform scaling on the center handle. Scaling is
positive and supports independent axis values from 0.0001 to 10000.

Each mode exposes its numeric controls and a reset button. Rotation values are
Euler XYZ angles in degrees. Rotation and scaling act around the model pivot;
position stays unchanged. Escape restores the entire transform from the start of
the drag. Positions, rotations and scales persist with the project. Non-uniform
scale updates normals with the inverse-transpose transform; UVs and material
bindings are retained. Transformed geometry is used by preview and export.

## Plugins

**Plugins** in the top bar lists the plugins built into Beaver3D. Tick one to
turn it on: it adds its own panel to the right dock, which can be moved, floated
and reordered like any other panel. Untick it to hide the panel and stop its
background work. The on/off state, each plugin's settings and its panel position
are kept in preferences, so they return in the next session.

### Auto Retopology

Rebuilds a model as an evenly spaced, cleanly flowing mesh — useful for heavy
sculpts, scans and messy CAD tessellation. Turn on **Plugins → Auto Retopology**,
select a model in Scene Collection (or pick it in the panel), choose the output and
press **Retopologize**. The work runs in the background with progress and
**Cancel**; the rest of the app stays responsive.

- **Quads** produces an all-quad mesh; **Triangles** produces near-equilateral
  triangles. **Target quads / triangles** sets the approximate face count.
- **Guide edge loops** (quads) lays the quads on a field that runs along open
  borders, creases, material borders and UV seams and turns with the surface,
  so loops wrap around cylinders, limbs and rims the way hand-made topology
  does. **Follow curvature** sets how strongly loops follow the directions in
  which the surface bends most and least; at 0 they only follow borders and
  creases. Irregular vertices gather where the shape needs them (such as the
  eight corners of a cube-like form) instead of being scattered. If the surface
  is too irregular for the field (for example heavily non-manifold), the plugin
  falls back to pairing triangles freely and says so.
- **Adaptive density** packs smaller faces into tightly curved detail and uses
  larger ones on flat areas; 0 keeps every face the same size. Curvature is
  measured on the rebuilt surface at the output scale, so surface noise does not
  drive it, and the total stays near the target.
- **Symmetry X / Y / Z** mirrors the topology across the model's own axis. The
  plane goes through the model's import origin or the centre of its bounds,
  whichever the model is more symmetric about. One half is rebuilt and mirrored
  with a shared seam, then the mirrored half is fitted to the real surface on
  its side and takes that side's UVs and materials, so slightly asymmetric
  models keep their shape. A model that does not reach across the plane is
  reported instead of rebuilt.
- **Sharp edges** keeps creases sharper than **Crease angle** as edge loops, with
  their corners pinned. Normals are smoothed across everything else. Creases
  shorter than a few output faces are ignored, and if the creases form a
  noise-like web (a scan or rough sculpt) they are ignored altogether with a
  note in the panel.
- **UV seams** keeps texture seams so UVs, second UV sets and vertex colors are
  transferred exactly. Turn it off for smoother flow on untextured sculpts.
- Open borders and material borders are always kept, and every new face keeps the
  material slot it came from.
- **Smoothing passes** and **Smoothing strength** control how much the new
  vertices are relaxed along the surface. Every pass projects them back onto the
  original, so the shape does not shrink.

Animated (FBX or Blender) models can be rebuilt too. Each rebuilt vertex is bound
to the spot of the original surface it was built on, so scrubbing the timeline,
playback and sequence renders carry every pose onto the rebuilt surface; normals
are rebuilt per pose with the same sharp edges. If an animation later stops
matching the binding (for example a part that is hidden on some frames), those
frames show the original model. Models driven by more than one animation track
cannot be rebuilt. Image layers can be rebuilt as well; the result is an evenly
divided card with the image and its cut-out unchanged.

The result replaces the model's triangles in place, keeping its material slots,
transform and Scene Collection entry, and is drawn as a hidden-line wireframe over
the 3D view (**Show wireframe**). Before a rebuild the same checkbox draws the
model's own mesh, with triangle pairs that came from split quads shown as quads,
so the starting topology can be compared. Meshes of any size are drawn; large ones
are prepared and drawn in the background and appear when ready after the view
changes. **Export…** saves it with its real quads, UVs, normals and materials, in
its current pose, as USD (`.usda`, `.usd` or `.usdc`) or OBJ; see
[exporting rebuilt meshes](#exporting-rebuilt-meshes). **Revert** restores the
original model, even after the model has been moved and after the project has
been saved, closed and opened again: the original and the rebuilt quads are
stored in the `.beaver` project (compressed). Running again always starts from
the original, so settings can be tuned without compounding the result; it also
replaces a layout Auto UV made without retopology, so unwrap after
retopologizing. Appended projects keep their rebuilt models' originals.

The triangle stage is a feature-preserving remesher (edge split, collapse and
valence-driven flips, then tangential relaxation and projection) after Botsch and
Kobbelt, driven by a sizing field. Guided quads follow Jakob et al., "Instant
Field-Aligned Meshes": a 4-way cross field and a position field are solved on a
hierarchy of the dense remesh, vertices sharing a lattice point are merged, and
triangle pairs forming one lattice square become quads before a Catmull–Clark
style split makes everything quads.

### Auto UV

Lays out new UVs for a model: it is cut into charts, each chart is flattened
with as little stretch as it allows, and the charts are packed into the 0–1
square at one texel density, ready for texture painting or baking. Turn on
**Plugins → Auto UV**, select a model (or pick it in the panel) and press
**Unwrap UVs**. The work runs in the background with progress and **Cancel**.

- **Chart angle** is how far a chart may bend away from its average direction.
  Lower values cut more, smaller charts with less stretch; higher values leave
  fewer seams. Charts grow from the flattest areas outwards and stay discs, so
  seams fall where the surface turns.
- **Cut at sharp edges** always puts a seam where faces meet more sharply than
  the **Crease angle**, which normal-map baking prefers. **Keep existing seams**
  also cuts where the model's current UVs have seams. Open borders and material
  borders are always cut.
- Each chart is flattened with least squares conformal maps. A chart that would
  fold, cross itself, stretch too much or enclose a hollow (such as the ring
  around the top of a torus) is cut again; neighbouring charts whose union still
  flattens cleanly are merged, which removes seams across developable areas
  such as the side of a cylinder. Very long strips are cut so that one strip does
  not shrink every other chart.
- **Texture size** and **Padding** keep at least that many pixels between charts
  at that resolution, so filtering and mipmaps do not bleed across seams. Charts
  are turned to their smallest bounding rectangle and packed by their actual
  shapes, so small charts fill the gaps between large ones. If the charts cannot
  fit with that padding, it is narrowed and the result says so.
- **Per material** gives each material its own 0–1 square, as Substance 3D
  Painter's Texture Sets expect; **Shared** packs every material into one square.

The result replaces the model's UVs in place. The panel shows the layout (one
material at a time when they have separate squares) with the chart count, how
much of the square the charts fill and their average stretch (1 is none), and
**Show seams** draws the seams over the 3D view. A model Auto Retopology rebuilt
keeps its rebuilt quads; any other model keeps its own polygons, with imported
quads made quads again, and animated models keep the layout in every pose.
**Revert** puts back the UVs from before, even after saving and reopening the
project, and running again always starts from those. Texture maps follow the
old UVs and no longer line up after unwrapping; the panel warns about textured
models. **Send to Painter** and **Send to ZBrush** carry the new UVs.

### Exporting rebuilt meshes

**Export…** in Auto Retopology and Auto UV saves the model's rebuilt or unwrapped
mesh where the model is now, in its current pose:

- **USD** (`.usda` or `.usd` as text, `.usdc` binary through the bundled
  OpenUSD runtime): one Mesh with its quads and triangles, face-varying normals
  and UVs (`st`, and `st1` for a second set), vertex colors as `displayColor`,
  and a GeomSubset per material. Each material has an OpenPBR shader carrying
  its constant values in linear Rec.709, and a UsdPreviewSurface for other
  applications. Points are Y up in metres, so importing the file into Beaver3D
  puts the model back where it was. Texture maps are not written; their inputs
  keep OpenPBR's defaults and the status line says how many were left out.
- **OBJ**: the polygons, UVs and normals, grouped by material name.

MCP's `plugin` tool exports the same way without a dialog, to a new path.

### MCP Server

Lets Claude, OpenAI Codex, or any [Model Context Protocol](https://modelcontextprotocol.io)
client, tune a render with you: it reads the scene and settings, changes
settings, materials and the camera, renders, looks at the result and compares it
with a reference image. Its application tools also control project files, authored
cameras, lights, environments, textures, animation, export and plugin jobs without
desktop input. See the [complete MCP workflow guide](../docs/MCP.md).
Turn on **Plugins → MCP Server**; it listens only on
this computer (`127.0.0.1`) and only while it is on.

**Connect a client.** The panel's **Claude Desktop** button writes a Claude
Desktop extension, `Beaver3D.mcpb`, to Beaver3D's settings folder and opens it,
so Claude Desktop offers to install it. **Claude Code** copies a
`claude mcp add` command to run in a terminal. **OpenAI Codex** copies a
`codex mcp add` command (use PowerShell on Windows). Run it and restart Codex
to load the server. These clients start `Beaver3D --mcp` (the
installed `Beaver3D.exe`, or `Beaver3D.app/Contents/MacOS/Beaver3D`), a small
stdio server that forwards each tool call to the running app. The client can
start before Beaver3D; tool calls then report that the app or plugin is not
running.

**Development builds.** Don't point a client at Cargo's output. Clients keep
the bridge running, which on Windows locks `beaver3d-rust.exe` so the next
build fails, and `cargo clean` deletes it. Instead, run this once from the
repository root:

```sh
python rust/tools/setup_mcp_bridge.py --install
```

It copies the newest build in `rust/target` to `rust/.runtime/mcp-bridge` and
opens `Beaver3D-dev.mcpb`, a Claude Desktop extension that starts that copy.
After later builds, run it without `--install` to refresh the copy; a copy
Claude is still running is renamed aside and replaced. Tool calls run in the
Beaver3D app you have open, so Claude only needs to restart the bridge (turn the
extension off and on, or restart Claude) after a build that adds or changes
tools. The script also prints the matching Claude Code and OpenAI Codex commands
and writes `rust/.runtime/mcp-bridge/Beaver3D-dev.codex.toml`, a snippet for
Codex's `config.toml`. To register the development bridge with Codex, run:

```sh
python rust/tools/setup_mcp_bridge.py --install-codex
```

This uses `codex mcp add` to preserve your other Codex settings. Codex must be
on PATH. Restart Codex after registering the server. The app, CLI and IDE
extension share [Codex's MCP configuration](https://developers.openai.com/codex/mcp/).
Keep Beaver3D open with **Plugins → MCP Server** enabled while using its tools.
In a development build, the panel's **Claude Desktop** button copies the script
command; **Claude Code** and **OpenAI Codex** point at the copy.

Other MCP clients start the same command. For a client configured with
`mcpServers` JSON, the entry looks like:

```json
{
  "mcpServers": {
    "beaver3d": {
      "command": "C:\\Users\\you\\AppData\\Local\\Programs\\Beaver3D\\Beaver3D.exe",
      "args": ["--mcp"]
    }
  }
}
```

**Tools.**

| Tool | What it does |
| --- | --- |
| `get_scene` | Scene name and size, models, materials with their main OpenPBR values, lights, camera, output size and last render. |
| `get_settings` | Catalogued render settings: current value, default, accepted range and meaning, by group (output, sampling, transport, denoise, camera, lighting, environment, display, post, look, preview). |
| `set_settings` | Change settings by key; `null` restores a default. Values are checked against each setting's type and range, and a batch with any invalid value changes nothing. |
| `set_camera` | Orbit (yaw, pitch, roll), dolly and pan, absolute or relative. Lens values are settings. |
| `get_material`, `set_material` | Read or change any OpenPBR input of a material, by index or name. A value multiplies the input's texture, if it has one. |
| `render`, `get_render`, `cancel_render` | Render with the final-render settings, optionally at another width or sample count for this render only, and return the image with exposure statistics. Renders show in the Render pane. Long renders return progress; `get_render` keeps waiting. |
| `compare_to_reference` | Mean absolute error per channel, exposure difference in stops, a side-by-side image and a difference heat map against a reference image. Later renders report their error against it. |
| `load_preset` | Merge a render-settings preset such as `OpenPBR-Playground-Final.json`. |
| `undo` | Revert recent value edits made with settings/camera/material/preset tools. |
| `save_render` | Save the last render as PNG or linear EXR; existing files are kept unless overwriting is asked for. |
| `get_application_state` | App status, warnings, devices, authored cameras, full light/model data, display choices and job progress. |
| `project`, `studio_preset` | Open/append/save projects, cancel imports, reevaluate USD frame/variants, persist output defaults, save/load presets and manage lighting presets. |
| `scene_camera`, `environment`, `edit_light`, `edit_model` | Authored camera selection and motion captures, environment/AO loading, individual light editing, model transforms and image layers. |
| `material_texture`, `material_properties`, `display_transform` | Texture assignment/UV configuration, light linking and names, ACES/OCIO initialization and LUT loading. |
| `animation`, `export_sequence`, `render_export`, `plugin` | Timeline/track/playback control, frame sequences and GIF/MP4 encoding, deep/layered EXR rendering, plugin and retopology jobs. |

Operations appear in the panel's **Activity** list with the client's reason and
errors. **Undo** reverts value edits; successful application operations clear
that history because they can replace scene data or material indices. Save a
project checkpoint before structural edits. Clear **Allow changes** to keep
clients to reading and rendering. Scene settings are saved with the project;
`project` action `save_defaults` explicitly persists Output defaults. Managed
data such as display tables, LUTs and camera records uses dedicated MCP tools.
`display_transform` prepares ACES/OCIO without first initializing a panel.

Each call runs between frames on the UI thread, so keep Beaver3D open while a
client works. The local connection is protected by a random token in
`mcp-server.json` in Beaver3D's settings folder, rewritten each time the plugin
starts.

### Writing a plugin

For the companion Substance 3D Painter Python plugin, see
[installation and round-trip behavior](../docs/PAINTER_PLUGIN.md).

Plugins are Rust types compiled into the app; Rust has no stable ABI for loading
libraries at run time. Implement `plugins::Plugin` in a module under
`rust/src/plugins/`, give it a `Manifest` with a permanent `id`, and add it to
`BUILTIN` in `rust/src/plugins/mod.rs`. A plugin draws its panel, receives an
update every frame for polling background work, may draw a viewport overlay
through `ViewportView`, and changes the scene only through `Host`, which handles
redraws, unsaved state and import guards. `Host` also lends the render settings
(`update_settings`, which keeps the studio rig in step), the camera, material
inputs, and the final render: `request_render` starts one after the call, at
another width or sample count if asked, and `render_view` reports its progress,
images and outcome. `Plugin::settings` is persisted automatically when it
changes.
