# Changelog

## Unreleased

- Auto Retopology with **Guide edge loops** no longer occasionally leaves faces folded over, facing into the model. Collapsing edges onto the edge-loop lattice and snapping vertices onto it checked each step only against a face's current orientation, so several small turns could turn a face inside out, and splitting edges at lattice points was not checked at all. Each step must now keep its faces on the side the surrounding surface faces. A rebuilt quad that ends up concave is now split into render triangles along the diagonal inside it, instead of the shorter diagonal, which can fold one triangle over. On test spheres whose vertices were nudged by a few units in the last place, as another platform's math library does, 17 of 300 guided runs had folded faces and none do now; macOS CI's symmetry test hit one.
- A scene with its lights off and no environment image now renders black. Without an environment image, the viewport and the CPU and GPU renderers lit the scene with a hidden, uniform grey sky scaled by **Environment strength**, so models stayed visible with every light off and shadows were never dark. An environment now lights the scene only when an image is loaded; use **Load HDRI…** or **Studio dome** for ambient light. Ground shadows no longer count that sky as unblocked light, and with **Show environment to camera** on but no image loaded, final renders show the background colour, as the viewport already did, instead of the grey sky.
- **Toon shadow ambient** in the stylized shaders now comes from the environment image too, so with no image loaded, toon shadows are dark rather than filled with a flat ambient light.
- A scene's studio key, fill and rim lights appear in **Scene Lights**, and in MCP's light list, as soon as the scene opens. Until that panel was first shown, a new or imported scene was lit by a hidden default key and fill that no light list reported, so a scene could look unlit and still render lit. The lighting itself is unchanged.
- Importing a Substance 3D Painter project no longer fails now and then with "Access is denied" on `PainterProgress.json`. The importer reports each stage by replacing that file while Beaver reads it to show progress, and Windows refuses to replace a file another program has open, so a stage update that coincided with Beaver's read, or with an antivirus scan, stopped the import. Stage updates now retry for up to a second and are skipped if the file stays locked. Reinstall the Painter plugin to update the copy Painter runs.

### Building from source

- Builds with Rust 1.100 stage DXC, the FFmpeg runtime and the Windows icon beside the application again. Cargo 1.100 moved build-script output one folder deeper, so they landed in `target/<profile>/build/`, where the application, and the Windows packager, did not look. Cargo 1.100 also builds test binaries there, so native tests load DXC from the provisioned runtime.
- The Auto Retopology UV-seam test listed among 0.11.0's known limitations did not find a regression. The face it reported lies near a pole, where faces legitimately span a wide range of u, and does not cross the seam; Windows' math library put its span at 0.2503, just over the test's 0.25 limit. The test now accepts spans under 0.5, which every face crossing the seam exceeds.

## 0.11.0 — 2026-11-30 (Windows Preview)

Second Windows preview, based on application version 0.11.0. It adds model turntables, OBJ and FBX import, FBX and Blender animation on a multi-track timeline, GIF and MP4 sequence export, a plugin system with Auto Retopology, Auto UV and an MCP Server for Claude and OpenAI Codex, round trips to ZBrush and Substance 3D Painter, hardware ray tracing with a faster BVH, and pause and resume for final renders. See [known limitations](#known-limitations) below.

- Add model turntables and camera orbits on the animation timeline. **View → Turntable…** rotates the chosen model about a world axis, or orbits the camera around it, over a frame range and FPS, with signed sweeps, sweep presets and seamless loops that leave out the duplicated closing view. The turntable has its own timeline lane, plays and scrubs static models, and keeps imported animation tracks in time with it. Sequences render through the usual cancellable PNG and linear EXR jobs and the GIF/MP4 export, without changing the editor's pose or camera; **Remove** restores the captured orientation or camera. Turntables are saved in portable projects, and MCP `animation` sets them up with `action: "turntable"`.
- The workspace bars, docked and floating inspectors, settings search, menus, dialogs and timeline share the turntable window's two-tone surfaces, keeping the existing category tints and selection colours. **File** and **Plugins** are menus at the start of the top bar, which no longer shows the app name.
- **Sequence Export** loads a partially rendered sequence and exports the frames it has, instead of stopping with "Missing frame …". Missing frames are skipped, so the result is shorter than the planned range. A folder with no rendered frames is still refused.

- Add the **Auto UV** plugin. It lays out new UVs for the selected model in the background, with progress and cancel: charts are cut along sharp edges, material borders and curvature and kept as discs, flattened with least squares conformal maps, cut again where they would fold, overlap, stretch or enclose a hollow, merged where neighbours flatten cleanly together, and packed by shape into the 0–1 square at one texel density with padding measured at a chosen texture size. Each material gets its own square, as Painter's Texture Sets expect, or all share one. A retopologized model keeps its rebuilt quads; other models keep their own polygons with imported quads restored, and animated models keep the layout in every pose. The panel previews the layout and reports chart count, coverage and stretch; **Show seams** draws the seams over the 3D view. **Revert** restores the previous UVs, also after saving and reopening the project. On the Studio Robot fixture (29,859 polygons, 7 materials) a release build makes 172 charts in 2.3 s, filling 72% of each material's square on average, with 1.5% average stretch.
- Auto Retopology and Auto UV export their meshes as USD (`.usda`, `.usd`, or `.usdc` through the bundled OpenUSD runtime) as well as OBJ: quads, face-varying normals and UVs, vertex colors and a GeomSubset per material bound to an OpenPBR (and UsdPreviewSurface) material with its constant values in linear Rec.709. Texture maps are not written. The files import back into Beaver3D with the same geometry, UVs and material values; material names come back as USD identifiers (spaces become underscores).
- MCP `plugin` drives Auto UV (`auto_uv`) with start, cancel, revert and export, and exports either plugin's result to USD or OBJ.

- Show final-render progress in the status bar with a smooth red-to-amber-to-green bar, elapsed time, estimated total duration and time remaining. Estimate from completed samples, include preparation time, and keep finishing/cancellation explicit. Briefly retain the green bar on success and expose timing through MCP application status.

Ray tracing hardware and a faster BVH. Timing on real GPUs is still pending.

- GPU renders on ray tracing hardware (DX12 ray tracing tier 1.1 or Vulkan ray queries, such as NVIDIA RTX and AMD RX 6000 or newer) trace every camera, bounce, shadow and photon ray against a hardware acceleration structure instead of the shader's BVH loop. Triangles whose materials stop every ray are committed by the hardware without running shader code. Cutouts, image layers, finite USD lights and alpha and translucent shadows are offered to the shader and use the same rules as before; their geometry never offers a triangle twice, so stochastic opacity is unchanged. The render device name ends in "ray tracing hardware" when it is used. Scenes with a GPU memory budget, paged scenes, macOS and other GPUs keep the software BVH. A failed pipeline or acceleration-structure build falls back to the software BVH for that device. Set `BEAVER_RAY_TRACING=0` to compare with the software BVH.
- The BVH, shared by the CPU and GPU tracers, is built with a binned surface area heuristic on all cores instead of median splits, and traversed nearest child first, skipping subtrees beyond the closest accepted hit. On a 2.7-million-triangle interior test scene a ray tests 66 boxes and 3 triangles instead of 226 and 17, and CPU traversal is about 5 times faster with identical hits. Fixed-seed CPU renders are bit-identical and 1.6 times faster; GPU software traversal is 2.3 times faster on software Vulkan. Stochastic opacity sees hits in a different order, so only its noise changes.

- Render OpenPBR **Opacity** (`geometry_opacity`) as partial presence, as the reference implementation leaves to renderers. Camera and scattered rays now pass through the missing share of a partially opaque surface instead of treating 0.5 and above as solid and anything lower as absent. Light samples and photons weight partially present emitters by presence, so light and BSDF sampling agree. The OpenPBR Playground's thin-walled bottle (opacity 0.625) previously rendered fully opaque, as saturated green glass. Ambient occlusion, subsurface boundaries and denoiser guides keep the half-coverage cutout. CPU and GPU tracers.
  - MCP `get_material` and `set_material` include **Thin walled** (`geometry_thin_walled`).

- Add a Substance 3D Painter Python plugin with Send/Append to Beaver3D, a local authenticated connection, and authoring inventories retained through USD packaging and reevaluation. Linked returns preserve Painter's current layers, masks, generators and shader settings instead of adding flattened fills or replacing shaders. Native painted data stays in the user's Painter project. See [plugin setup and limitations](docs/PAINTER_PLUGIN.md).
  - Install the plugin entry point after its helper package, test importing the installed package in isolation, and document repairing a missing `beaver3d_support` folder.

- Keep **Refine viewport while idle** off by default and under the user's control. Store it as a separate viewport preference; scene/project loads, import rollback, renderer/studio presets, MCP edits and send-to-Painter outcomes cannot change it. Only its checkbox or settings-search control changes the preference.

- Send edited scenes back to ZBrush and Substance 3D Painter from the File menu.
  - **Send to ZBrush…** writes the chosen models as GoZ files and asks ZBrush to load them. SubTools that came from ZBrush update in place: when the topology is unchanged only vertex positions are rewritten and the rest of the GoZ file is kept, so ZBrush can keep subdivision levels, masks and creases. Other models become linked new SubTools. Quads are restored from imported triangle pairs or Auto Retopology, with UVs, PolyPaint and PolyGroups. Windows and macOS.
  - **Send to Painter…** reloads the mesh of the Painter project the models came from, keeping its layers and matching Texture Sets by name, or creates a new Painter project. It refuses to remove an existing Texture Set and never saves the Painter project.
  - Snap exported UV coordinates within 0.000001 of tile edges to the exact boundary. This prevents Painter rejecting the OpenPBR playground's ice cubes as spanning UDIMs because of floating-point drift; scene UVs and meaningful tile crossings are preserved.
  - Send textures and OpenPBR materials as editable Beaver3D groups in Painter 12.1 or newer, with independent shader settings per Texture Set. Bake packed channels, colour transforms, multipliers, UV transforms, secondary UVs and UDIM atlases into portable EXR maps. Keep existing paint layers and hide prior Beaver hand-offs; retain textures on shader-only parameters in labelled data channels and report that limitation.
  - Read Painter's callable Texture Set name properties without triggering deprecation warnings. Batch material edits and rollback in one undoable command to defer intermediate texture recomputation.
  - Painter imports now name surfaces after their Texture Sets and remember their `.spp`. Painter is also found in its default Windows install location.
  - MCP adds `send_to_app` for both, with progress and results in `get_application_state`.

- On Windows, GPU renders no longer wait about nine minutes for shader compilation after every launch. DXC took 449 s to optimize the path tracer, and the driver another 109 s, before the first GPU sample (Ryzen 7 9800X3D, RTX 3080 Ti). Beaver3D now builds the GPU pipelines in the background at startup and caches the compiled DXIL in `%LOCALAPPDATA%\Beaver3D\ShaderCache`, so later launches build the path tracer in 0.05 s. While shaders compile, the status bar and render pane show which one and for how long, and MCP reports it as `gpuShaders`. Shader, DXC or naga updates rebuild the cache automatically. A damaged or rejected entry falls back to the previous compilation.

- Press F12 to render the scene with the current Output settings, as the **Render** button does. It does nothing while a render is running or a scene is importing.

- Stop side panels from widening on every repaint, which undid narrowing resizes. The settings search row's clear button no longer overflows its dock.

- Add Pause/Resume beside Cancel for final renders, retaining samples and the preview across CPU/GPU, sequence and EXR jobs. Expose `pause_render` and `resume_render` through MCP with paused progress reporting. In-flight work finishes before the next pause checkpoint; Cancel also wakes paused workers.

- Keep side panels at the user's resized width during normal use, with horizontal scrolling for wide controls. Allow expansion while filtering settings and restore each panel's previous width when its search is cleared.

- Prioritize raster viewport navigation speed: cap the longest axis at 400 pixels (256 during progressive import), resolve visibility before shading, prepare material values once per frame, and use basic diffuse/highlight lighting with six cached environment samples. Retain all geometry, base/emission textures, cutouts, image cards and editable lights; skip normal/roughness/metallic maps, environment reflections, contact occlusion and artistic finish effects. Clip near-plane intersections for close camera positioning. Idle path tracing and final renders keep their existing quality.

- Match Fermium-Ooze's SpaceMouse axis directions and camera-local free flight. Look around without orbiting the subject, fly through and beyond it, and hold middle mouse for roll. Preserve the translated camera in projects, CPU/GPU renders, motion blur, image layers, picking, and plugin overlays.

- Enable six-axis SpaceMouse viewport navigation on Windows through Raw Input, alongside existing macOS driver support. Handle split/combined motion reports, hot-plugging, elapsed-time scaling, and stale-input cleanup; pause navigation when the viewport is hidden, the app loses focus, text is being edited, or geometry is being dragged or loaded.

- Expand MCP from 13 to 27 tools, covering project files, authored cameras, lights, environments/AO, model transforms and image layers, texture maps/light linking, color management, presets, animation, sequence and deep/layered EXR export, and plugin/retopology jobs without file dialogs or desktop input. Add application status/progress, setting-coverage regression checks, and retain invisible authored USD cameras. Correct the bundled Playground render preset's metadata and preserve authored camera/lighting when applying it.

- With **Glass caustics** off and **Translucent shadows** on (the defaults), renders no longer sparkle near glass. Diffuse surfaces and media now receive light through glass and clear translucent surfaces only through straight-through shadow rays, which carry the whole translucent share. Light found by chance through refraction or off mirror-smooth surfaces is left out, as with caustics off in Arnold. Before, light through slightly rough glass was counted twice: once by shadow rays and once by paths that hit a light through the glass. That added 25–55% extra light through roughness 0.15–0.3 glass and single samples up to 110 times the pixel mean, which the denoiser spread into soft coloured dots. Diffuse light through thin translucent shells, such as lampshades and the Playground figurine, is unchanged. Turn off Translucent shadows to path trace caustics instead. CPU and GPU tracers.

- Windows shortcuts open only the application window. Background import, color-management, rendering and export helpers run without opening console windows.

- Add a dockable **Sequence Export** panel for rendered PNG and linear EXR sequences, with H.264 MP4 and animated GIF output, editable frame rate and width, GIF looping, background progress and cancellation, and protected output files. Completed renders load automatically; older sequence folders can be selected. FFmpeg is provisioned with pinned checksums and bundled with builds and Windows/macOS packages.

Rendering speed work that keeps the converged image unchanged. Timing on real GPUs is still pending.

- GPU final renders no longer stop to publish a progress preview at every tile flush. Previews follow the 250 ms export interval whatever "Samples per tile flush" is set to. With the OpenPBR Playground preset (flush 16, 4096 samples, 2048 px) this removes 3,072 synchronous tile readbacks and display conversions per render.
- At the default flush, CPU and GPU viewport updates wait at least four times as long as the previous update took, keeping preview work to about a fifth of render time. Custom flush intervals, power-of-two milestones and denoiser updates keep their cadence.
- The GPU tracer samples each material map once per shading point instead of twice.
- GPU direct lighting shades a sampled emitter only after its shadow ray reaches it, and skips shadow rays whose BSDF and light contribution is zero, such as environment directions below an opaque surface.
- GPU ray traversal stops at fully opaque materials without opacity maps, without reading their opacity, metalness or transmission maps.
- GPU haze lighting, ground shadows and Painted Cinema lighting no longer trace shadow rays for disabled or unlit studio lights. Naga evaluates both operands of `&&` and `||`, so these tests now use nested branches.

### Plugins

- Add **OpenAI Codex** to the MCP Server connection options, plus a Codex configuration snippet and `setup_mcp_bridge.py --install-codex` for registering the stable development bridge.

- Add a plugin system. **Plugins** in the top bar turns each built-in plugin on or off; an enabled plugin adds a dockable panel, can poll background work every frame and draw over the 3D view. Its on/off state, settings and panel placement persist in preferences.
- Add the **Auto Retopology** plugin. It rebuilds the selected model as all quads or even triangles at a target face count, in the background with progress and cancel. Sharp creases, open borders, material borders and UV seams are kept, UVs, second UV sets and vertex colors are transferred, and normals are rebuilt with sharp edges split. The result replaces the model in place with a hidden-line wireframe overlay, exports to OBJ with real quads, and can be reverted to the original.
- Auto Retopology 1.1:
  - **Guide edge loops**: quads follow a cross field aligned to borders, creases, material borders and UV seams and, with **Follow curvature**, to the surface's principal curvature, so loops wrap around forms instead of wandering. Irregular vertices gather where the shape needs them; surfaces the field cannot follow fall back to free pairing with a note.
  - **Adaptive density** puts smaller faces on tightly curved detail and larger ones on flat areas while keeping the face count near the target.
  - **Symmetry X / Y / Z** mirrors the topology across the model's own axis (through its origin or centre, whichever fits better), welds the seam, and fits the mirrored half to the real surface with its own UVs and materials.
  - Animated models can be rebuilt: the rebuilt surface is bound to the original, so timeline scrubbing, playback and sequence renders follow every pose.
  - Image layers can be rebuilt, and their viewport drawing stays fast with many faces.
  - The original model and the rebuilt quads are saved in `.beaver` projects, so **Revert**, **Export OBJ…** and the wireframe still work after reopening a project or appending it to another.
  - Creases shorter than a few output faces, and crease webs caused by surface noise, no longer pin dense geometry.
  - **Show wireframe** sits at the top of the panel and works before a rebuild too, drawing the model's own mesh (split quads as quads) so the starting topology can be compared. Meshes of any size are drawn; large ones are prepared and drawn in the background.
- Add the **MCP Server** plugin, which lets Claude and other Model Context Protocol clients tune a render by describing it. While it is on, `Beaver3D --mcp` (started by Claude Desktop or Claude Code) forwards tool calls to the running app over a token-protected loopback connection. Tools read the scene, a catalogue of 84 render settings with ranges and meanings, and every OpenPBR input; change settings, the camera, materials and render-settings presets; render at a preview size or the Output size and return the image with exposure and clipping statistics; compare a render with a reference image (error, exposure difference in stops, side-by-side and difference images); and save renders. Every change is listed in the panel with the client's reason and can be undone; **Allow changes** makes the connection read-only. The panel's **Claude Desktop** button installs a Claude Desktop extension (`Beaver3D.mcpb`) and **Claude Code** copies the `claude mcp add` command. Development builds connect through `rust/tools/setup_mcp_bridge.py`, which keeps a copy of the bridge in `rust/.runtime/mcp-bridge` so a running client never blocks the next build.
- Plugins can read and change render settings, the camera and the key light direction, edit OpenPBR material inputs, and start or cancel final renders at another width or sample count through `Host`.
- Render regions are stored in output-resolution pixels and scale with renders of another size.

### OBJ and FBX import

- FBX import: **Import scene** and **Append model** read binary and ASCII FBX 7.x files, with model hierarchies, pivots and geometric transforms, unit and axis conversion to meters and Y up, two UV sets, per-polygon materials, Phong/Lambert and common 3ds Max/Maya PBR material values, and embedded or external textures.
- OBJ import reads MTL material libraries, including the PBR extensions, textures with offset/scale options, cutout opacity, glass, emission and normal maps.
- OBJ faces with concave outlines are ear-clipped instead of fanned. Smoothing groups produce smooth normals for files without them, and per-vertex colors are imported. UTF-16 files and missing texture coordinates or normals no longer stop an import.
- Texture paths written on another computer resolve by file name in the model's folder and its subfolders, ignoring case. TGA, BMP and DDS maps are converted to PNG.
- FBX animation now evaluates transform curves, animation layers, skinning and progressive blend shapes. A timeline provides take selection, scrubbing, frame stepping and looping playback. PNG and linear EXR frame-sequence rendering evaluates each frame independently, supports cancellation, and retains completed frames.
- The animation timeline is now a multi-track console. Each animated model is a track with its take clip, keyframe markers and expandable per-node key rows, all driven by one playhead. Tracks can be muted or soloed and keep their own takes. The transport adds reverse playback, ping-pong and play-once modes, ¼×–2× speed, a frame and timecode display, and Space, arrow, Home and End shortcuts. The ruler zooms and pans, and its In/Out brackets set the playback and render range. Sequence renders evaluate every live track at each frame.
- Blender `.blend` imports now include animation. Object, armature, shape-key, constraint, IK and driver motion is baked by Blender and becomes an animation console track, with materials and textures still coming from USD. Imports open at the frame the file was saved at, and render visibility and subdivision match between geometry and motion.
- Blender is found automatically in its standard Windows location (`Program Files\Blender Foundation`, newest version first).
- FBX animation sources survive portable-project saves and appends; changing frames preserves material edits and model placement. FBX RGB vertex colors now modulate base color.
- FBX grayscale bump maps and authored normal-map strength are baked into tangent normal textures for the raster, CPU and GPU renderers. Normal and bump detail sharing UV placement are combined.
- Missing textures, unsupported maps and skipped cameras or lights are listed under **Asset warnings**. FBX 6 and older files continue to request a re-export.

### Building from source

- A plain `cargo build` now works on a fresh checkout on every platform. The first build runs the setup scripts that download the pinned, checksum-verified FFmpeg runtime, and on Windows the DXC runtime, instead of stopping with "Pinned FFmpeg runtime missing or wrong architecture" (seen on Linux, which has no packaging script to run them). A runtime copied from another platform is replaced. Errors now say when Python 3 or network access is missing, or when a cross-compiled target's FFmpeg must be copied in.
- Sequence Export's FFmpeg is now built by the project: FFmpeg 7.1.5 with x264 and only the components Beaver3D uses, from pinned sources, with its complete corresponding source in every runtime and package. It replaces third-party builds that linked dozens of libraries whose exact sources could not be provided. Linux moves from FFmpeg 7.0.2 to 7.1.5.

### Known limitations

- Hardware ray tracing and the rendering speed work have been checked for correctness on software Vulkan but not yet timed on real GPUs. Hardware ray tracing has not yet been seen running on a real GPU: on the RTX 3080 Ti used for release testing, wgpu's DX12 backend does not offer ray queries, so GPU renders there use the software BVH. It is unavailable on macOS, where wgpu has no Metal ray queries.
- The first launch on Windows compiles GPU shaders in the background before GPU renders start, about ten minutes on an RTX 3080 Ti; later launches use the shader cache.
- Round trips to Substance 3D Painter and ZBrush pass automated checks but have not been validated end to end against live applications. The Painter plugin's live project return and material import, and ZBrush in-place SubTool updates on Windows and macOS, remain unconfirmed.
- Turntables, Auto UV and USD export have not yet been exercised in a relaunched application through MCP. SpaceMouse free flight still needs physical-device checking and CPU/GPU image parity for the new camera offset.
- One Auto Retopology regression test, which checks that UV seams stay tight after rebuilding, still fails (UV span 0.2503).
- USD export from Auto Retopology and Auto UV writes constant material values only; texture maps are not written.
- The Windows installer is unsigned and still needs clean-machine GPU verification. macOS and Linux packages, Windows ARM64 and other GPU vendors remain pending.

Windows validation and remaining checks are recorded in [the preview notes](docs/releases/0.11.0-windows-preview.md). See the [release guide](docs/RELEASING.md).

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
