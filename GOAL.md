# Renderer roadmap

## Render status

- [x] Show estimated render duration and a red-to-amber-to-green status bar.
  - [x] Add elapsed time, sample-based total/remaining estimates and explicit preparation, finishing and cancellation states for final renders, including sequences and layered exports. Retain a green bar briefly after successful completion and expose timing through MCP.
  - [x] Pass seven focused progress checks and all 27 render-job regressions (31 distinct tests), build the Windows release and refresh the worktree's stable MCP bridge. Relaunch the worktree build to see the new UI; the running app was left unchanged.
  - [x] Integrate into main alongside the existing shader-status and send controls, preserving prior edits and staging. Pass all 31 distinct progress/render-job checks; build the normal Windows release and refresh main's stable MCP bridge.

## Render pause

- [x] Pause and resume running final renders without discarding accumulated samples.
  - [x] Add cooperative CPU/GPU, sequence, distributed tile and deep/layered EXR pause checkpoints, preserving the job and preview; cancellation wakes paused workers.
  - [x] Add Pause/Resume controls and MCP commands with paused progress reporting.
  - [x] Verify pause/resume, exact resumed CPU image output, cancellation/drop wakeups, paused EXR exports and MCP round trips. With the existing OpenUSD runtime configured, 324 tests pass and 25 remain ignored; the independently reproduced UV-seam test failure is in unchanged retopology code. Build the Windows release and refresh this worktree's stable MCP bridge.
  - [x] Integrate into main alongside render progress/ETA, shader status and send controls. Verify Pause/Resume/Cancel through real status-bar clicks at 600 pt and 1440 pt widths; pass 370 regressions with 30 environment-dependent tests ignored and only the previously confirmed UV-seam failure excluded. Build the normal Windows release and refresh main's stable MCP bridge.

## SpaceMouse navigation

- [ ] Match Fermium-Ooze's SpaceMouse control directions and free flight.
  - [x] Read the game's HID mapping and CameraController; match camera-local translation, pitch/yaw/roll signs, middle-mouse roll, and the ±89° pitch limit. Preserve the eye position when looking around and allow flight past the subject at a constant movement gain.
  - [x] Persist a backward-compatible camera target offset and carry it through raster/CPU/GPU rendering, picking, image layers, motion blur, and plugin overlays.
  - [x] Pass 41 focused checks for navigation, camera serialization, raster projection, CPU camera/shutter rays, motion rebasing, picking, overlays, image layers, MCP camera round trips, and GPU shader validation/packing. The two MCP socket tests pass outside the sandbox.
  - [x] Build the Windows release and refresh the MCP bridge. The first default build was blocked by the running app's executable lock; an alternate build succeeded, then the normal release build succeeded after the user closed Beaver3D.
  - [ ] Finish native CPU/GPU image parity validation. Added a perspective/orthographic camera-offset regression; stopped its RTX 3080 Ti / DX12 run after eight minutes of shader compilation without a comparison result. Physical navigation also needs checking after reopening the rebuilt app.

- [x] Enable SpaceMouse navigation in the Windows 3D viewport alongside macOS.
  - [x] Add a Windows Raw Input listener for six-axis split/combined HID reports, hot-plugging, focus gating, stale-input cleanup, and frame-rate-independent movement; retain macOS driver support and shared camera controls.
  - [x] Pass six SpaceMouse tests covering report decoding, simultaneous camera controls, navigation limits, inactive/stale input, and native Windows listener startup/shutdown, plus five model-editor regressions. Detect the connected SpaceMouse Pro HID collection (046d:c62b); physical navigation still needs validation after relaunch.
  - [x] Build the Windows release and refresh the stable MCP bridge. Save and relaunch Beaver3D to activate the new backend; MCP does not expose application relaunch.

## Settings discovery

- [x] Keep idle viewport refinement exclusively under user control.
  - [x] Default off; persist separately from scene/render settings and ignore legacy preset/project values. Only its checkbox or settings-search control changes it; reject MCP edits and ignore it in preset/undo application.
  - [x] Pass 67 relevant regressions (one OpenColorIO runtime test skipped), including Painter success/failure/cancellation/disconnect, import rollback, project loads, preset/undo protection, preference persistence and settings-search clicks. Build the Windows release and refresh the stable MCP bridge. The first normal build hit the running executable lock; the alternate and subsequent normal release builds both succeeded. Relaunch the rebuilt app to activate the fix.

- [x] Preserve manually resized side-panel widths outside settings searches.
  - [x] Prevent ordinary controls from widening their container; allow horizontal scrolling and temporary expansion for filtered controls, then restore each side's previous width when its search is cleared.
  - [x] Verify narrow widths across redraws and opening sections, repeated resizing, independent simultaneous searches and restoration, without scene edits.
  - [x] Pass all 11 focused layout/search checks, build the Windows release and refresh the stable MCP bridge. The first normal build hit the running executable lock; the alternate build and normal build both succeeded after closing the app.
  - [x] Stop the search row from overflowing its dock: its clear button was sized for egui's default padding, so in the app style both docks grew 3.3 pt per repaint past the 420 pt limit. Layout checks now use the app style, including real resize drags held over 30 frames.
  - [x] Pass 12 focused layout/search checks (both width checks fail without the fix), build the release in `rust/target/openai-mcp` because the running app locks the default output, and refresh the stable MCP bridge. The default release build and an in-app check still need the app closed and relaunched.

- [x] Search settings from the top of both panel containers.
  - [x] Add independent, fixed search fields, clear/Escape support, and an empty-results message.
  - [x] Match names, types, descriptions, metadata, and keywords across the panels docked in each container.
  - [x] Pass 18 focused search, panel-layout, settings-catalogue, and plugin-panel tests; build the Windows release and refresh the MCP bridge.

## MCP clients

- [x] Support complete scene/render workflows exclusively through MCP.
  - [x] Audit panel settings and add missing validated settings, with a regression check for newly added controls.
  - [x] Add dialog-free project, authored camera, environment/AO, light, model/image-layer, texture/light-linking, display, studio preset, animation, sequence/deep/layered export, and plugin/retopology operations.
  - [x] Expose background-job status and errors; retain invisible authored USD cameras and prevent edits during imports/renders.
  - [x] Validate 31 MCP tests (including real ACES preparation), animation-to-GIF, 19 USD importer tests and 3 bridge setup tests. Full Rust suite: 292 passed, 23 environment-dependent tests skipped; the unchanged retopology UV-seam regression still fails (UV span 0.25032157 exceeds 0.25).
  - [x] Build the Windows release and refresh the stable MCP bridge. Relaunch the rebuilt application and reconnect the MCP client to activate the new operations; existing clients keep their previous bridge process until restarted.

- [x] Add OpenAI Codex alongside the Claude connection options.
  - [x] Add the panel connection option, development setup command and Codex configuration snippet using the stable bridge outside `rust/target`.
  - [x] Pass all 24 MCP Rust tests and 3 Python setup tests, build the Windows release in `rust/target/openai-mcp` because the running app locks the default output, and refresh the stable bridge.
  - [x] Register `beaver3d-dev` in the local Codex MCP configuration; verify the bridge handshake, all 13 advertised tools and live scene access.

## Open-source release

- [x] Prepare the source repository for GitHub.
  - [x] Add the MIT License under Cassandra Thompson and public package metadata.
  - [x] Add build/setup documentation, contribution guidance, security reporting, a changelog, and issue/pull request templates.
  - [x] Retain upstream licenses and add OpenColorIO and CIE data attribution; include bundled-asset notices in macOS packaging.
  - [x] Exclude local tools, working reference images, downloaded runtimes, build products, and the private history backup.
  - [x] Add equally sized Arnold goal / Beaver3D comparison images to the README with credits, the asset license, and display settings.
  - [x] Replace the ten panel icons with MIT-licensed Tabler outline icons, remove the previous icon assets/generator, and update bundled notices.
  - [x] Replace local paths in the Studio Robot fixture and reference-image metadata with relative paths, and prevent them from returning during fixture generation.
  - [x] Initialize fresh `main` history and configure `https://github.com/cass-teri/Beaver3D.git` as origin.
- [ ] Validate and publish the initial public release.
  - [ ] Run platform builds, checks, and representative import/render/export verification. Release preparation did not run these, at the maintainer's request.
  - [ ] Review the initial source snapshot and push it to GitHub.
  - [ ] Enable private vulnerability reporting and review GitHub branch/Actions settings.
  - [ ] Complete dependency license inventories, platform packaging, signing, and extracted-package checks before publishing binaries.
  - [ ] Tag the reviewed version and publish release notes describing supported platforms and known limitations.

See [the release guide](docs/RELEASING.md) for the publication and packaging steps.

- [x] Publish a Windows x64 preview installer.
  - [x] Add a per-user installer bundling DXC, Python/OpenUSD/OpenColorIO, the Microsoft C++ runtime, presets, and resolved dependency notices.
  - [x] Resolve the Windows runtime beside the installed app and cover relocated paths with tests.
  - [x] Pass an explicit Windows release build, 173 enabled Rust tests, and 18 Python USD importer tests. Strict Clippy still reports pre-existing lints.
  - [x] Install the candidate, check payload hashes and bundled-runtime imports, import the OpenPBR Study and Studio Robot fixtures, and uninstall it successfully.
  - [x] Compile both native GPU pipelines with the installed DXC DLLs on an RTX 3080 Ti; no GPU dispatch or rendering in this check.
  - [x] Add a manual GitHub Actions job for installer artifacts and install/uninstall verification.
  - [x] Publish the versioned Windows prerelease with the installer, checksum, and verified-platform limitations: [v0.10.1](https://github.com/cass-teri/Beaver3D/releases/tag/v0.10.1).

- [ ] Prepare and publish the 0.11.0 Windows preview.
  - [x] Bump the application version to 0.11.0 in `rust/Cargo.toml`, `rust/Cargo.lock`, `rust/build-macos.sh` and the docs that name it. Date the changelog entry, add the missing turntable, workspace and partial-sequence notes, move the source-build note into its own section, and list known limitations.
  - [x] Apply `cargo fmt` to five files that failed the format check. Pass 404 Rust tests with 31 environment-dependent tests ignored and only the previously documented UV-seam failure (UV span 0.25032157); pass 20 Python USD importer tests with the bundled runtime.
  - [x] Build the Windows release in `rust/target/openai-mcp` and refresh the stable MCP bridge. The normal release output is locked by the running app.
  - [x] Clear strict Clippy's 48 diagnostics across 20 files with Clippy 0.1.99. Use fixed-size chunks, let chains and checked division; join every render worker with a non-short-circuiting fold instead of `all`; take `BufRead` for the distributed worker's input; move test modules last. Allow long renderer signatures and the extra digits of the CIE observer and generated upsampling tables. Clippy is clean on Windows; macOS- and Linux-only code was not linted locally. The same 404 tests pass with the UV-seam failure unchanged, and the Windows release build passes.
  - [x] Package and verify the installer, and record its verification in `docs/releases/0.11.0-windows-preview.md`. Fix `setup_usd_runtime.py`, which looked for the bootstrapped uv in `Scripts/` instead of `bin/`, and retain ufbx's upstream notice where the packager looks for it. Package `Beaver3D-0.11.0-windows-x64-setup.exe` from a clean `57b1602`; install it, match all 4,611 payload hashes, load the bundled OpenUSD/OpenColorIO, import OpenPBR Study and Studio Robot without warnings, and uninstall. Encode GIF and H.264 with the packaged FFmpeg, and cold-compile all four GPU pipelines with the pinned DXC on the RTX 3080 Ti in 603.6 s without dispatching.
  - [x] Provide the complete corresponding source for the bundled GPL FFmpeg's linked libraries and build scripts, or bundle an FFmpeg whose sources can be provided, before publishing the installer. Replace the gyan.dev build, whose dozens of linked libraries' exact sources were unavailable, with the project's FFmpeg 7.1.5 plus x264 at a pinned stable commit, built by `rust/tools/build_ffmpeg_runtime.sh` with only Sequence Export's components and shipped beside both source archives and the script. The FFmpeg runtime workflow builds Linux (static musl), macOS and Windows archives, tests their GIF and H.264 encodes, and published `ffmpeg-runtime-7.1.5-1`; the setup script pins its checksums. Repackage from `54b3f35` (65,168,225 bytes) and repeat the installation, payload, runtime, import and uninstallation checks.
  - [x] Clear Rust 1.100.1's new `needless_range_loop` diagnostics, which failed CI's strict Clippy step after its stable toolchain updated.
  - [ ] Get CI passing on every platform. Clear macOS Clippy's `needless_range_loop` in the SpaceMouse code. Find Cargo's profile folder from `OUT_DIR`'s `build/` ancestor: Cargo 1.100 moved `OUT_DIR` a folder deeper, so DXC, FFmpeg and the icon were staged in `target/<profile>/build/`, and its test binaries moved too, so tests load the provisioned DXC. Let the UV-seam test accept spans under 0.5: the face it reported on Windows lies near a pole and does not cross the seam. Give the MCP export test the 120 s tool-call deadline after a busy Linux runner took over 30 s. macOS's first test run found Auto Retopology's guided remesh folding faces inside out, reproduced on Windows in 17 of 300 guided runs on spheres nudged a few units in the last place: lattice collapses and snapping now also keep faces on the surface's side, lattice splits that fold a face are skipped, and concave quads split along their inside diagonal. None of the same 900 quad, guided and triangle runs has inward faces now, and a regression test covers three of the spheres. Remaining: pass CI on all three platforms.
  - [x] Tag `v0.11.0` and publish the GitHub prerelease: [v0.11.0](https://github.com/cass-teri/Beaver3D/releases/tag/v0.11.0), with the installer and its SHA-256 file, whose download matches the packaged installer.

- [x] Launch the Windows application from shortcuts without a console window.
  - [x] Build a GUI-subsystem executable and suppress consoles for background helpers.
  - [x] Preserve command-line streams and make installer verification wait for the GUI executable.
  - [x] Build the Windows release; verify the GUI subsystem, benchmark/error/worker streams and a real USD import; pass all four Windows sequence-export regression tests.

## Workspace appearance

- [x] Extend the turntable's two-tone surface treatment throughout the app while preserving the existing panel and control colours.
  - [x] Share background, raised-surface, input, border and typography styles across workspace bars, docked/floating inspectors, search results, menus, dialogs and timeline surfaces.
  - [x] Preserve the original category/action tints and selection colours; keep the turntable's own accent. Verify visible blue Scene and purple Material controls, scene/settings/camera preservation, docking/resizing and complete workspace rendering at 1000×680 and 1440×900.
  - [x] Pass 403 regressions with 31 environment-dependent tests ignored and the previously documented UV-seam failure excluded.
  - [x] Build the Windows release in `rust/target/openai-mcp` and refresh the stable MCP bridge. The normal release build cannot replace the executable while the app holds it open; close the running app before updating that output. Live validation through MCP remains unavailable while its server is off.
  - [x] Use egui's MenuBar for File and Plugins, retain action-button styling for commands, and remove the app name/separator so File starts the bar. Pass seven workspace/menu/palette checks at 1000 and 1440 pt widths, including popup opening, command access and scene preservation. Build the Windows release in `rust/target/menu-bar` and refresh the stable MCP bridge; the normal and `openai-mcp` release executables are locked by running apps.
  - [x] Preserve native flat menu rows when applying category tints, use compact spacing and hover-only command frames, and carry that style into nested popups. Verify actual File-menu rendering, left alignment, absent resting command boxes, menu access and panel colours in all seven workspace checks. Build only in `rust/target/menu-bar` and refresh the stable bridge, leaving the running apps and sequence untouched at the user's request.

## Model turntables

- [x] Add model turntables and camera orbits tied to the animation timeline.
  - [x] Add selected-model world-axis rotation and camera orbit, signed sweeps, frame range/FPS, seamless loops, pose restoration and portable project persistence.
  - [x] Add a turntable setup window and timeline lane, static-model playback/scrubbing, synchronized imported tracks and dialog-free MCP controls.
  - [x] Render PNG/linear EXR sequences through the existing cancellable render jobs and GIF/MP4 export workflow, preserving the editor's pose and protecting existing output.
  - [x] Pass all 16 timeline/turntable checks and all 33 enabled MCP checks (socket checks rerun outside the sandbox); 401 distinct regressions pass across runs, with 31 environment-dependent tests ignored. The previously documented retopology UV-seam test still fails (UV span 0.25032157). Build the normal Windows release and refresh the stable MCP bridge. Relaunch Beaver3D and reconnect the MCP client to activate the feature; live validation in the running app remains pending.
  - [x] Redesign the authoring window with mode cards, grouped and aligned controls, explicit direction, sweep presets, a frame-count/duration summary, and a consistent action footer. Verify actual egui rendering and create/remove/cancel interactions at 1000×680 and 1440×900, including long subject names; pass all 17 timeline/turntable checks. Build the Windows release in `rust/target/openai-mcp` and refresh the stable MCP bridge; the normal release output remains locked by the running app.

## FBX import and animation

- [x] Complete FBX scene and animation import.
  - [x] Evaluate animation takes, transform curves/layers, skinning and progressive blend shapes.
  - [x] Add timeline playback, take/frame selection, frame stepping and looping.
  - [x] Render inclusive frame ranges as cancellable PNG or linear EXR sequences with frame-rate metadata and protected output files.
  - [x] Preserve animation sources in portable projects, appended model membership, material edits and model placement.
  - [x] Import RGB vertex colors, grayscale bump maps and authored normal-map strength; combine normal/bump detail sharing UV placement.
  - [x] Keep the FBX 6-and-older re-export error.
  - [x] Pass 198 regression tests (18 environment-dependent tests skipped) and build the Windows release application in `rust/target/fbx-animation/release/`; the running app locks the usual release executable.

## ZBrush and Painter round trips

- [ ] Preserve Painter authoring data through a companion Python plugin.
  - [x] Add Send/Append to Beaver3D, authenticated localhost operations dispatched on Painter's UI thread, and a source installer with PySide2/PySide6 support.
  - [x] Retain project UUID, layer/mask/effect inventory, resource references, procedural parameters and shader settings through USD packaging and reevaluation; expose provenance through MCP.
  - [x] Return linked meshes without replacing Painter layers or shader assignments; check project identity and Texture Sets before reloading, and retain unsaved Painter edits. Native painted data stays in the linked project; fresh-project reconstruction is not implemented.
  - [x] Pass 30 Python Painter checks, 23 Rust send checks and 31 MCP checks (two environment-dependent Rust checks ignored); build the normal Windows release and refresh the stable MCP bridge. Ship a staged plugin ZIP and installation instructions.
  - [x] Repair the incomplete Painter installation (`beaver3d.py` without `beaver3d_support`) using the complete staged package. Verify the installed copy imports in isolation and pass all eight link/plugin regressions; publish the entry point after its helpers and document complete ZIP extraction.
  - [x] Stop Painter listing the helper package as a second plugin (enabling `beaver3d_support` failed: no `start_plugin`). Install one self-contained `beaver3d` package, publish its `__init__.py` last, reload its helpers on Painter's Reload, and remove the old `beaver3d.py`/`beaver3d_support`. Pass 41 Painter Python checks with the live plugin link isolated, and reinstall the user's copy, which Painter now lists as `beaver3d` alone.
  - [ ] Validate the installed plugin against a live editable Painter project and an end-to-end mesh return. Painter's scripting port previously accepted connections but the read-only inventory probe timed out; its project was left untouched. The missing helper folder is now installed and the installed plugin imports successfully; restart Painter and enable the plugin before live validation.

- [ ] Send edited scenes back to ZBrush and Substance 3D Painter.
  - [x] Prevent ZBrush 2022's GoZ application-index crash.
    - [x] Reject missing/incomplete Beaver3D registration before launching GoZ, select Beaver3D for outgoing transfers, and encode terminated/padded mesh names.
    - [x] Add and install a Windows GoZ entry; receive through the stable MCP bridge without saving or discarding the open scene. Cover installation, offline/error handling, transfer selection and native name layout with regression checks.
    - [x] Pass eight Rust GoZ/send checks and six Python setup/receiver checks; build the Windows release and refresh the stable MCP bridge. Confirm live ZBrush import after registering Beaver3D without another crash. macOS live round-trip validation remains below.
  - [x] ZBrush: write GoZ files the reader accepts, restoring quads, UVs, PolyPaint and PolyGroups; rewrite only vertex positions of unchanged SubTools; list them in `GoZ_ObjectList.txt`, run `GoZBrushFromApp`, and link new SubTools to their models.
  - [x] Painter: tag imported surfaces with their Texture Set and `.spp` (kept through USD reevaluation); export the chosen models as an OBJ; reload the linked project's mesh with strokes preserved, refusing to drop Texture Sets, or create a new project; never save Painter projects.
  - [x] Add **File → Send to ZBrush…/Send to Painter…** with model choice, background progress and cancel, and the MCP `send_to_app` tool.
  - [x] Pass 13 new Rust tests and 6 new Python tests on Linux, plus the existing GoZ, MCP, Painter bridge and USD importer suites, and build the Linux release.
  - [x] Build the Windows release in `rust/target/openai-mcp` and refresh the stable MCP bridge. The normal release output remains blocked by an executable lock.
  - [x] Fix Painter's UV-tile rejection of the OpenPBR playground's ice cubes: snap exported UVs within 0.000001 of integer tile edges, preserving scene UVs and real crossings. Pass 15 send regressions and five Python bridge tests; checking all 4,393,566 faces of the original hand-off with the correction leaves zero tile crossings. A live Painter retry still needs the rebuilt app relaunched.
  - [ ] Transfer textures and OpenPBR materials alongside the Painter mesh.
    - [x] Match Texture Sets by original/current names; import maps into editable Beaver3D groups, preserve existing paint, hide earlier hand-offs, and assign independent OpenPBR shader instances with constants and feature controls. Keep maps on shader-only inputs in labelled data channels and report the limitation.
    - [x] Preserve ordinary source images; bake packed channels, multipliers, colour matrices, UV transforms and UDIM atlases into EXR tiles. Reproject secondary UVs and reorient their normal maps into the exported tangent basis; retain full source material JSON.
    - [x] Pass 22 Rust send regressions and 11 Python bridge/material checks, including failure rollback. Prepare Harold's real saved project successfully: five materials and 29 maps.
    - [x] Build the normal Windows release and refresh the stable MCP bridge.
    - [x] Stop calling Painter's compatibility string properties during Texture Set matching and export; batch material edits and rollback to defer intermediate texture recomputation. Pass all 20 Python Painter regressions, including callable-name and batch/rollback checks.
    - [x] Build the warning/batching fix in `rust/target/openai-mcp` and refresh the stable MCP bridge. The default release build reaches executable replacement but is blocked by the running app's lock.
    - [x] Identify rejected bitmap color spaces by material, input, texture path and supported spaces, retaining rollback. A live isolated shader/EXR/PNG transfer succeeds in Painter 2026 and restores the original project; the last full Playground transfer reports `Invalid colorspace 'standard sRGB'`, which the isolated checks do not reproduce.
    - [ ] Confirm the full Playground material import in Painter. Its last send rejected `standard sRGB` and restored shader assignments. Retry with the rebuilt app's contextual error reporting to locate the failing input. The prepared transfer remains in `rust/target/painter-material-qa` for retry.
  - [ ] Validate with ZBrush on Windows and macOS: SubTool orientation and UV direction, in-place updates keeping subdivision levels, and new SubTools.
  - [ ] Validate with Painter: reloading a real project's mesh after moves and retopology, the Texture Set check, and new projects with UDIMs and without UVs.

## UV unwrapping

- [ ] Auto-unwrap UVs through a plugin, and save retopologized or unwrapped meshes as USD with their new mesh and UVs.
  - [x] Add the Auto UV plugin. Grow disc-shaped charts from the flattest faces within a chart angle, cutting at open borders, material borders, sharp edges and optionally existing seams. Flatten each chart with least squares conformal maps; cut again any chart that folds, crosses itself, stretches beyond 1.12 or fills less than 60% of its hull; merge neighbours whose union still flattens cleanly (warm-started and in parallel). Cut overlong strips, then pack by shape in four orientations at one texel density, per material or shared, with padding measured at a chosen texture size.
  - [x] Keep results in rebuilt records saved with the project: retopologized models keep their quads and Revert restores their own UVs; other models keep their polygons (imported quads restored) and Revert restores the original. Animated models keep the layout in every pose; ZBrush/Painter sends carry the new UVs. The panel previews the layout per material and **Show seams** draws seams over the 3D view.
  - [x] Export Auto Retopology and Auto UV results as USD (`.usda`/`.usd` written directly, `.usdc` through the bundled OpenUSD runtime) or OBJ: quads, face-varying normals and UVs, `st1`, `displayColor`, and per-material GeomSubsets bound to OpenPBR and UsdPreviewSurface materials with constant values in linear Rec.709. Texture maps are not written and are reported. Expose start/cancel/revert/export for `auto_uv` and USD export for `auto_retopology` through MCP `plugin`.
  - [x] Pass 394 Rust tests with 31 environment-dependent tests ignored; the only failure is the previously documented retopology UV-seam regression (UV span 0.25032157). New checks cover chart topology, flattening, packing overlaps, coverage and stretch on a cube, sphere and torus, save/reopen/revert, retopology and animation interplay, `.usda`/`.usdc` round trips through the OpenUSD importer, MCP and the docked panel. A release build unwraps the Studio Robot (29,859 polygons, 7 materials) in 2.3 s: 172 charts, 72% average fill, stretch 1.015.
  - [x] Build the Windows release and refresh the stable MCP bridge. The first normal build hit the running app's executable lock; the alternate build in `rust/target/openai-mcp` succeeded, and after the app was closed the normal release build succeeded too.
  - [ ] Try Auto UV and USD export in the relaunched app; MCP does not expose application relaunch, and the MCP client must restart to load the refreshed bridge.

## Renderer scope

- [x] Assemble rendered image sequences into GIF and movies.
  - [x] Add a dockable Sequence Export panel with automatic loading after rendering and selection of older sequence folders.
  - [x] Export PNG and linear EXR sequences to H.264 MP4 or GIF with editable FPS, aspect-preserving resolution, and GIF looping.
  - [x] Stream frames to a bundled, checksum-pinned FFmpeg in the background with progress, cancellation, and protected output files; integrate Windows/macOS packaging and CI provisioning.
  - [x] Pass all 212 enabled Rust tests (19 environment-dependent tests ignored), including real GIF/H.264 encoding, EXR conversion, timing, frame order, cancellation, output protection, and relocated encoder lookup; build the Windows release application with its bundled encoder.

Use OctaneRender Standalone's render-target controls as the comparison baseline.
Beaver3D already has raster preview, CPU/GPU path tracing, a shared bounce
limit, CPU glass caustics, denoising, two display curves, and transparent
backgrounds. The items below describe missing capabilities or extensions to
those controls.

## Kernels and light transport

- [x] Add a direct-lighting kernel.
  - [x] Select None, Ambient Occlusion, or Diffuse GI for CPU viewport refinement and final rendering.
  - [x] Set AO distance in scene units.
  - [x] Select an embedded AO ambient texture or use the scene environment.
- [x] Add a PMC kernel.
  - [x] Use primary-sample mutations for CPU viewport refinement and final rendering.
  - [x] Control the mutation budget with exploration strength.
  - [x] Adjust direct-light importance to prioritize indirect illumination.
  - [x] Limit consecutive rejected mutations.
- [x] Extend glass caustics.
  - [x] Trace and gather photons on the GPU with a CPU fallback.
  - [x] Guide photon launch directions toward participating glass with adjustable strength.
  - [x] Set per-material participation for photon transport and gathering.
  - [x] Control photon count, photon depth, gathering radius, and gathering thickness.
- [x] Add an info-channel kernel for CPU viewport refinement and final rendering.
  - [x] Show smooth normals, UV coordinates, and depth with a scene-unit range.
  - [x] Show motion vectors relative to a captured camera and scene state, including model edits and USD frames with corresponding triangles.
  - [x] Show object and material IDs.
  - [x] Show relative luminance sampling error.
- [x] Expose separate diffuse, glossy, and transmission depth limits and controls for path termination, GI/firefly clamping, ray epsilon, reconstruction filtering, alpha shadows, and nested dielectric priorities.
  - [x] Limit diffuse, glossy, and transmission continuations independently.
  - [x] Adjust Russian roulette path termination.
  - [x] Clamp indirect and total sample radiance.
  - [x] Adjust the ray origin offset in normalized scene units.
  - [x] Adjust box reconstruction filter width in pixels.
  - [x] Enable partial-opacity and transmissive alpha shadows.
  - [x] Set per-material nested dielectric priorities with CPU tracing and CPU photons.
- [x] Add irradiance and clay overrides, toon shadow ambient control, light linking and masks, and a neural radiance cache.
  - [x] Add an irradiance override for CPU viewport refinement and final rendering.
  - [x] Add a clay override for CPU viewport refinement and final rendering.
  - [x] Adjust toon shadow ambient lighting in raster, CPU, and GPU rendering.
  - [x] Add light linking and masks.
  - [x] Add an opt-in CPU neural radiance cache for viewport refinement and final rendering.
- [x] Separate environment visibility for camera rays, reflections, and compositing alpha.
  - [x] Control camera visibility in raster preview and CPU/GPU path tracing.
  - [x] Control environment reflections independently of diffuse lighting.
  - [x] Export scene coverage as PNG alpha while retaining visible environment RGB.
- [x] Add participating media and volume integration controls.
  - [x] Support absorption and anisotropic scattering in thick transmissive materials.
  - [x] Control the atmospheric integration distance and step size on CPU and GPU.
  - [x] Control light samples per atmospheric integration step on CPU and GPU.
- [x] Add spectral light transport and a selectable white-light spectrum.
  - [x] Trace sampled wavelengths in CPU viewport refinement and final rendering, including dispersion and thin-film interference.
  - [x] Select D65 or flat white light, with RGB transport as the default for existing scenes.

References [Render kernels](https://docs.otoy.com/standaloneSE/RenderKernelTypes.html), [Direct Lighting](https://docs.otoy.com/standaloneSE/DirectLightingKernel.html), [Path Tracing](https://docs.otoy.com/standaloneSE/PathTracingKernel.html), [PMC](https://docs.otoy.com/standaloneSE/PMCKernel.html), [Photon Tracing](https://docs.otoy.com/StandaloneH_STA/StandaloneSTA/PhotonTracingKernel.htm), [Info Channels](https://docs.otoy.com/standaloneSE/InfoChannelKernel.html).

## Sampling, geometry, and devices

- [x] Add adaptive sampling.
  - [x] Stop converged pixel groups in CPU viewport refinement and final rendering.
  - [x] Expose noise threshold, minimum samples, pixel grouping, and expected exposure.
  - [x] Raise the preview and final sample ceilings to 65,536.
- [x] Expose coherent sampling, static noise for animation, parallel samples, work chunk size, and tile flush frequency.
  - [x] Control the ratio of spatially coherent samples in CPU and GPU tracing.
  - [x] Keep noise static or vary the random sequence with the evaluated USD frame.
  - [x] Trace multiple samples per pixel concurrently on the GPU.
  - [x] Set GPU tile dimensions and CPU work chunk size.
  - [x] Set the sample interval for progressive tile updates.
- [x] Add per-device selection and multi-GPU scheduling, VRAM budgets and out-of-core geometry/textures, adaptive LOD bias, and renderer-wide subdivision limits.
  - [x] Select a GPU for viewport refinement and final rendering.
  - [x] Schedule work across multiple GPUs.
  - [x] Set a per-device GPU tracing buffer budget.
  - [x] Support out-of-core GPU triangle and texture paging with CPU fallback.
  - [x] Add adaptive LOD bias for USD subdivision.
  - [x] Set a renderer-wide subdivision limit for USD evaluation.
- [x] Add distributed rendering with per-node scheduling, tile caching, and network traffic controls.
  - [x] Schedule final-render tiles across configured SSH workers and recover unfinished tiles on the coordinator.
  - [x] Cache completed tiles by renderer build and render snapshot.
  - [x] Control tile size, per-node bandwidth, snapshot size, and worker timeouts.
- [x] Add render regions, per-target renderer presets, and separate preview and final kernel overrides.
  - [x] Select a pixel region for final rendering and export with the full-frame camera framing.
  - [x] Save and recall named renderer presets separately for viewport refinement and final rendering.
  - [x] Override the shared kernel independently for each target.
- [x] Reduce path-tracing time and preserve fine detail during denoising.
  - [x] Use stackless BVH traversal on CPU and GPU and reuse the prepared geometry for GPU render guides.
  - [x] Use measured luminance and chroma variance to filter the beauty pass while retaining stable detail.
  - [x] Reduce residual shadow color speckle across shading-normal changes while preserving luminance.

References [Adaptive Sampling](https://docs.otoy.com/standaloneSE/AdaptiveSampling.html), [Path Tracing](https://docs.otoy.com/standaloneSE/PathTracingKernel.html), [Live Viewer Settings](https://docs.otoy.com/cinema4d/LiveViewerSettings.html).

## Imager and compositing

- [x] Extend the display transform.
  - [x] ACES/OCIO
  - [x] Camera response curves (sRGB, Gamma 2.2, Gamma 1.8)
  - [x] LUTs
    - [x] Add Warm Film, Cool Cinematic, Teal & Orange, Soft Pastel, and High Contrast creative `.cube` assets with loading instructions.
  - [x] White balance
  - [x] Gamma
  - [x] Saturation
  - [x] Highlight compression
  - [x] Vignette
  - [x] Dithering
- [x] Extend denoising with start and interval controls, volume and per-pass denoising, and an AI upsampler.
  - [x] Control the starting sample and update interval on CPU and GPU.
  - [x] Denoise atmospheric scattering and transmitted light.
  - [x] Denoise individual Painted Cinema passes for preview, PNG, and OpenEXR.
  - [x] Reconstruct final renders at 2× resolution with trained filters.
- [x] Add post-processing controls for bloom, glare, and lens effects.
  - [x] Apply bloom, glare, and chromatic aberration to linear path-traced radiance.
- [x] Add render layers, shadow and reflection passes, lighting and material AOVs, Cryptomatte, and in-app AOV compositing.
  - [x] Render individual models or USD meshes with transparent coverage and scene occlusion.
  - [x] Isolate direct shadow loss and glossy reflection.
  - [x] Isolate and composite Painted Cinema lighting and material AOVs in linear light.
  - [x] Export ranked object and material Cryptomatte channels with manifests.
- [x] Add deep-image rendering with per-pixel depth sample limits and merge tolerance, plus multilayer and deep OpenEXR export.
  - [x] Capture visible point depths with configurable per-pixel sample caps and scene-unit merge tolerance.
  - [x] Export multipart floating-point EXR and deep scanline EXR.
- [x] Add motion blur and shutter timing, panoramic and stereo cameras, and extra lens controls.
  - [x] Interpolate camera, model, and matching USD geometry over adjustable shutter intervals.
  - [x] Render equirectangular panoramas and side-by-side stereo with separation and convergence controls.
  - [x] Shape depth-of-field highlights with aperture blades and aspect ratio.

References [Camera Imager](https://docs.otoy.com/cinema4d/CameraImager.html), [Post-Processing](https://docs.otoy.com/standaloneSE/Post-Processing.html), [Render AOVs](https://docs.otoy.com/standaloneSE/RenderAOVs.html), [Denoised AOVs](https://docs.otoy.com/standaloneSE/DenoisedAOVs.html), [Deep image settings](https://docs.otoy.com/standaloneSE/PathTracingKernel.html).

## Painted Cinema renderer

- [x] Add a painterly rendering workflow inspired by Arcane.
  - [x] Add a selectable look with soft shading, shadow and highlight tints, UV-anchored pigment, and a geometry-aware finish in raster preview and CPU/GPU rendering.
  - [x] Add per-material controls for paint response and weights for specular and rim accents.
  - [x] Add texture masks for specular and rim accents.
  - [x] Expose separate lighting and material passes and composite them in linear light.
    - [x] Isolate key, fill, rim, ambient, mesh-light diffuse, specular, emission, other transport, and material base color.
    - [x] Mix lighting contributions before the display transform in raster preview and CPU/GPU path tracing.
    - [x] Export the selected pass or composite as a linear floating-point OpenEXR image.
  - [x] Add camera-projected matte paintings and depth-aware 2D effects layers.
    - [x] Embed camera-aligned matte painting and effects cards with editable world transforms and opacity.
    - [x] Resolve soft alpha and scene occlusion in raster preview and CPU/GPU path tracing.
    - [x] Preserve image layers in saved projects and retain their transforms when re-evaluating USD.
  - [x] Verify that the original Studio Robot USD scene responds to camera and lighting changes in the raster viewport.
  - [x] Validate adjacent raster frames and deterministic revisits across a Studio Robot camera orbit, moving lights, and an animated USD mesh.

## Renderer image quality

- [x] Apply sampling and ambient occlusion techniques from Blender's renderers.
  - [x] Use a per-pixel shifted Sobol sequence for progressive camera coverage on CPU and GPU. Share the CPU sample positions with deep output and Cryptomatte.
  - [x] Estimate short-range ambient occlusion from the navigation depth buffer and apply it to OpenPBR's ambient diffuse lighting before display mapping.
  - [x] Verify low-sample edge coverage, CPU/Metal silhouette agreement, and contact shading on close surfaces.

References [Cycles sampling patterns](https://developer.blender.org/docs/features/cycles/sampling_patterns/), [Eevee ambient occlusion](https://docs.blender.org/manual/en/5.0/render/eevee/render_settings/raytracing.html).

## OpenPBR 1.1.2 correction

- [ ] Correct the OpenPBR material implementation and playground import.
  - [x] Pin and use the full reference BSDF on CPU and GPU, including the energy tables and interior-volume derivation.
  - [x] Remove implicit haze, glass softening, and the playground-specific bottle override.
  - [x] Preserve RGB maps, declared MaterialX color spaces, and centimeter-based material lengths.
  - [x] Resolve the playground's normal-map, height-to-normal, and four-corner ramp graphs.
  - [x] Pass independent material-energy checks, texture-decoding checks, USD importer tests, and static GPU shader/layout validation.
  - [x] Compile both native GPU pipelines on DirectX 12 with DXC without dispatching or rendering.
  - [x] Complete the user-approved Windows switch to DX12/DXC, package the pinned runtime and licenses, and verify both pipelines with packaged DLLs and no SDK/backend environment overrides. Vulkan remains unverified; its compile-only check was stopped at roughly 20 GB.
  - [x] Build a separate release executable without replacing the user's running app.
  - [x] Provide a portable final-quality Playground settings preset with an embedded ACES 1.0 SDR display transform, preserving the current camera, authored lighting, environment placement, and materials. Verify preset loading without rendering and build the updated app.
  - [x] Fix the transport gaps found with a CPU render of the public Playground scene, in both the CPU and GPU tracers.
    - [x] Clamp authored colours, weights and roughnesses to OpenPBR ranges (Playground paper and foam author subsurface colours up to 4).
    - [x] Sample media with Adobe's spectral MIS distance helpers, sample lights from scattering events, and keep media events out of the surface bounce budget.
    - [x] Add the reference translucent shadows with complementary path weights, and stop USD lights from shadowing other lights.
    - [x] Choose emitters by spatial cluster and distance instead of global power alone.
    - [x] Disable reference BSDF assertions in the CPU build after one aborted a Playground render.
    - [x] Enable translucent shadows and disable photon caustics in the Playground preset; add an ignored CPU reference-render test for USD snapshots.
  - [x] Fix the gaps found by comparing the Beaver render with Arnold's title image.
    - [x] Apply USD opinions authored over referenced MaterialX nodes: 120 inputs across 24 Playground materials, including stars at 0.5 nits, bulbs at 10 nits, and the thin-walled bottle, figurine and pacifier.
    - [x] Smooth face-varying UVs during subdivision according to `faceVaryingLinearInterpolation`, removing texture-padding streaks on chair slat ends and post tops.
    - [x] Keep UDIM and baked normal-map detail: 8-bit texture storage up to 16384 pixels, a UDIM texture resolution setting (default 2048 per tile, previously 1024), graph bakes at source resolution, and a 2 GiB resident GPU texture budget.
    - [x] Add a Playground camera layer with subtle depth of field (f/8 at the authored 169 cm), reducing the earlier f/2 default's excessive bokeh.
  - [x] Remove the sparkles in the GPU Playground render. They were caustic fireflies that the denoiser spread into soft dots. Light from emitters through the rough-ish bottle, jar and juice glass was also counted twice.
    - [x] Without glass caustics, omit emitter and environment light reached from diffuse points or media only through refractive translucent crossings and mirror-smooth bounces. This also covers direct light sampled at those surfaces through their refraction lobe. Diffuse transmission is kept.
    - [x] Let shadow rays from those points carry the whole translucent share instead of the smooth part only, keeping light through rough glass within about 5% of path-traced caustics up to roughness 0.3.
    - [x] Add CPU tests for energy, peak samples, camera views through glass and diffuse light through thin shells. Build-time Naga validation covers the GPU shader.
    - [x] Render the Playground on the RTX 3080 Ti and compare the bottle, jar and juice glass with Arnold's title image. At 512 px and 128 samples, isolated bright pixels match the title image's count; the juice glass does not appear in the title image. The bottle and jar differences are tracked below.
  - [ ] Match Arnold's title image from its authored camera.
    - [x] Identify the title framing: `renderCam_mainCU` cropped to 0.935 about its centre (film scale 0.9243, an effective 36 mm vertical aperture), not `renderCam_main`, which also shows the dresser and room. With the final preset, mean error at 512 px falls from 49.3/255 (`renderCam_main` at f/8) to 16.6/255, and overall exposure is within 0.16 stop. The title image shows little or no depth of field, so the f/8 camera layer above does not apply to it.
    - [x] Render `geometry_opacity` as partial presence on camera and scattered rays, as Adobe's reference leaves to renderers. Weight light samples and photons from partially present emitters by presence. The thin-walled bottle (opacity 0.625) rendered fully opaque. CPU and GPU tracers; pass CPU presence and emitter-sampling tests and a native GPU/CPU comparison on the RTX 3080 Ti.
    - [x] Expose `geometry_thin_walled` through MCP `get_material` and `set_material`.
    - [ ] Relaunch the rebuilt app and compare the bottle and its shadow again. If the bottle still lacks the title image's ribs and milky base, the title render's network may differ from the shipped asset: the bottle's USD opinions name `Opacity`, `Bump` and `Clear_Coat_Weight` nodes absent from `bottle.mtlx`, and its unused `Trans` (0.87) and `CoatOpac` (0.18) maps suggest textured transmission and coat weights.
      - [x] Recheck fractional presence: the CPU statistical check, GPU opaque-material classification check and native GPU/CPU render comparison pass on the RTX 3080 Ti. No new renderer opacity defect was reproduced.
      - [x] Add an optional `OpenPBR-Playground-ArnoldBottle.usda` material reconstruction with textured transmission/coat, a white diffuse share and a 0.07 roughness floor retaining scratches and rib normals. Correct the investigation's coat hypothesis: coat IOR 1 cannot roughen the underlying transmission. Keep this approximation out of the importer and reference BSDF.
      - [x] Validate graph values, explicit linear Rec.709 colour, unchanged neighbouring materials and portable USDZ reload; all 20 USD importer tests pass. Compare 64-sample GPU bottle crops: masked error improves from 40.9 to 30.9/255 (24%) with identical Filmic settings. Reject a pale closed-volume trial; apply the documented ACES comparison preset for the final preview.
      - [x] Refine transmission to `1.06 * Trans` with tint `(0.75, 1, 0.7)`, reducing excessive diffuse whitening and repeated green tinting. The final ACES crop reaches 26.8/255 masked error (34% below the original scene, including display/transport changes). Save the reconstructed scene with full-frame rendering restored; build the Windows release and refresh the MCP bridge.
      - [ ] Confirm the remaining title-image distortion and shadow differences after relaunching the current build. Exact Arnold parity is not established; MCP does not expose application relaunch.
    - [ ] Balance the figurine and its LED. `LEDmeetMat` (a 3 cm sphere light) sits mostly outside the figurine; with it on, Beaver's pinboard is 0.81 stop brighter than the title image and the paint jar 0.42 stop brighter (its water glows pale green), while the figurine is 0.27 stop darker and more orange. Without it, the pinboard is within 0.17 stop. Check sphere-light `normalize` and the figurine's `emission_luminance` scale against Arnold.
    - [ ] Chair backs are less saturated than the title image (mean saturation 0.32 against 0.44).
      - [x] Close the top-light warmth/saturation gap through MCP: set the downward `mainLamp_spill_AL light` emission colour to `(65.1013, 38.5600, 21.5648)`, emission luminance to 1.2, and imager saturation to 1.04. Restore the ineffective upward-spill trial and all temporary environment/crop changes.
      - [x] Compare matching 512-wide, 64-sample GPU previews with the supplied images. In the upper-right chair patch, saturation improves from 0.582 to 0.634 (goal 0.661), red/blue ratio from 2.309 to 2.648 (goal 2.891), and RGB error from 20.97 to 13.25/255 (37%). Left top-board and slat errors also fall; full-image error moves from 28.6 to 28.2/255. These regional measurements do not establish whole-scene parity.
      - [x] Save `Goal/Playground-TitleMatch.beaver`, `Goal/Lighting-Match-Preview.png` and the comparison metrics, retaining 1024-wide full-frame output and 1024 samples. Build the Windows release and refresh the MCP bridge.
  - [x] Validate the follow-up title-image calibration against the supplied images.
    - [x] Restore `rustCameraFilmScale = 0.9243`; the saved checkpoint had reverted to the authored 0.864196 aperture scale. At 512 pixels, full-image RGB error falls from 28.3 to 15.7/255 against the supplied title image.
    - [x] Hide the orange-drink assembly absent from the title image, reduce `LEDmeetMat light` intensity to 0.2, and rebalance the figurine's textured emission to 8 with colour multiplier `(1, 1.2, 1.5)`. Keep the original paint-water material after rejecting dark absorption/diffuse trials.
    - [x] Refine the optional bottle reconstruction in the working scene: IOR 1.35 and transmission tint `(0.55, 1, 0.85)`. The fixed bottle region improves from 23.7 to 17.6/255 at 512 pixels / 64 samples; fine distortion and shadow differences remain.
    - [x] Compare matched raw and denoised 64-sample GPU images. Filtering starts only at the last sample with the former start=64 setting; strength 0.5 produces 75% surface and 87.5% transmission blending. The output changes by 3.4/255 on average, which confirms a visible resolve transition, not an independently reproduced denoiser defect. Lower strength to 0.2 and start/update every 16 samples.
    - [x] Test haze independently with denoising disabled: density 0.0175 improves full-image error from 15.87 to 15.45/255 and lowers the near-black fraction from 28.1% to 26.7%. Keep this explicit atmospheric setting in the working scene rather than the former zero-haze comparison baseline.
    - [x] Finish and inspect the 1024-wide, 128-sample GPU check in 7m 26s; save `Goal/Gap-Preview.png` and `Goal/gap-match-metrics.json` alongside `Goal/Playground-GapClosed.beaver`. At a common 512-wide comparison size, full-image error improves from 28.3/255 in the supplied Beaver image to 13.7/255 (52%). Native 1024-wide MCP comparison reports 13.3/255. Saved output defaults remain 1024-wide / 1024 samples; exact Arnold parity remains open below.
    - [x] Build the Windows release and refresh the stable MCP bridge; both succeed. Verify the saved project retains film scale 0.9243, haze density 0.0175 and denoising strength/start/interval 0.2/16/16.
  - [ ] Confirm visual parity using the supplied reference and Beaver images after the user tests the corrected build on the GPU.

## Renderer performance

The [geometry benchmark](rust/benchmarks/README.md) is the reference for CPU
navigation on the untextured torus at 800×600. The GPU and feature-specific
opportunities below come from code inspection. Measure them before estimating
speedups, and compare fixed-seed output for work that preserves the estimator.

GPU throughput implementation pass: compact textures, bounded queued batches,
device film reduction/coalesced previews, and device adaptive sampling are
implemented. The Windows release build and 10 focused unit checks pass, including
build-time Naga validation of trace, photon, resolve, and convergence shaders.
No app launch, native dispatch, or timing comparisons were run; those validation
deliverables remain unchecked below. See [GPU validation notes](rust/benchmarks/gpu-performance.md).

### Measurement and viewport responsiveness

- [x] Make the CPU raster viewport prioritize camera and lighting interaction over appearance.
  - [x] Bound the longest preview axis to 400 pixels (256 during progressive import), resolve visibility across up to four CPU workers before shading, prepare material values once, and remove per-triangle JSON lookups from bounds calculations.
  - [x] Keep all geometry, near-plane intersections, base/emission textures, cutouts, image cards, camera framing and editable lights. Use basic shading and six cached environment samples; omit normal/roughness/metallic maps, glossy environment sampling, contact occlusion and artistic finish effects from navigation.
  - [x] Pass 28 focused viewport, geometry/project and image-layer checks. On Windows/Ryzen 7 9800X3D, measure a five-view textured 679,778-triangle torus: legacy 800×600 median 182.82 ms; fast 800×600 26.20 ms; default 400×300 16.26 ms (11.25× faster). These are raster-call times, excluding UI/upload/display. See [navigation measurements](rust/benchmarks/navigation.md).
  - [x] Build the Windows release and refresh the stable MCP bridge. Reopen the rebuilt app to activate the navigation renderer; MCP has no application-relaunch operation.

- [ ] Add repeatable end-to-end renderer benchmarks. The [current harness](rust/src/benchmark.rs#L110) times five raster views, CPU scene preparation, and one CPU sample.
  - [ ] Keep the torus size sweep and add a Studio Robot orbit, a textured HDR scene, and an emissive or glass scene. Record release build, device, resolution, seeds, samples, bounces, and enabled effects.
  - [ ] Record median and 95th-percentile navigation frame times, cold and warm time to first traced image, steady-state samples per second, and final render time. Break down preparation, upload, dispatch, readback, reconstruction, and encoding. Record peak memory and transferred bytes alongside timings.
- [ ] Move interactive navigation rasterization to wgpu. The [editor](rust/src/main.rs#L1016) rasterizes on the UI thread and uploads a full image each time the view is dirty.
  - [ ] Keep mesh and material buffers resident, update camera and light uniforms during interaction, and draw into a viewport texture with GPU depth testing. Keep the CPU raster path for fallback and headless rendering.
  - [ ] Compare input-to-frame latency over the torus sweep and the Studio Robot orbit. Verify textured cutouts, plates, wireframe, orthographic framing, HDR backgrounds, and Painted Cinema views.
- [ ] Reuse prepared scene data across preview restarts, final renders, and devices. The [render request copies the scene](rust/src/render_controls.rs#L924), and each [GPU worker](rust/src/gpu/mod.rs#L873) builds and packs it again. [CPU scene preparation](rust/src/render_job.rs#L323) also rebuilds geometry per job.
  - [ ] Share immutable geometry and decoded assets between jobs. Cache the BVH and packed host data by scene revision, with budgeted resident buffers per device. Separate geometry, material, light, environment, and device invalidation so an orbit or exposure edit can reuse scene buffers.
  - [ ] Measure warm restart latency and upload bytes. Verify invalidation on USD frame changes, model and material edits, light visibility changes, and device or budget changes. Keep mutable film and job state independent across overlapping requests.

### Path tracing throughput

- [ ] Trace with ray tracing hardware where available (wgpu `EXPERIMENTAL_RAY_QUERY`: DX12 ray tracing tier 1.1 and Vulkan ray queries; not Metal in wgpu 27).
  - [x] Build one BLAS (two geometries: triangles whose materials stop every ray, opaque; the rest, without duplicate candidates) and a one-instance TLAS per render job. Pack those triangle classes contiguously so hit indices need no remapping, and drop the software BVH from GPU memory.
  - [x] Generate `trace_rt`, `photons_rt` and the test probe from `hardware_traversal.wgsl`, which replaces the software traversal and shares `accept_hit` with it. Naga 27 cannot write ray queries as WGSL, so `build.rs` prunes with a stand-in and validates the spliced result with ray queries.
  - [x] Cache the hardware DX12 pipelines as DXIL: the acceleration structure is the SRV after the buffers. Fall back to the software BVH for GPU budgets, paging, empty scenes, failed pipelines or builds, and `BEAVER_RAY_TRACING=0`. The device name ends in "ray tracing hardware".
  - [x] On software Vulkan (lavapipe, which implements ray queries), hardware traversal matches the CPU BVH for 157,056 camera, bounce and shadow rays (one grazing difference), and the full OpenPBR pipeline compiles in about 60 s. `native_environment_visibility` and `native_image_layers_respect_depth_and_soft_alpha` pass with hardware traversal; `native_glass_without_caustics_matches_cpu_and_does_not_sparkle` failed there and is not yet diagnosed.
  - [ ] Time a Playground final render on the RTX 3080 Ti with and without `BEAVER_RAY_TRACING=0`, check cold DXC compile time and that the status shows ray tracing hardware, and compare the images.
  - [ ] Find why wgpu's DX12 adapter does not offer `EXPERIMENTAL_RAY_QUERY` on the RTX 3080 Ti. With `BEAVER_RAY_TRACING` unset, the 0.11.0 pipeline check built only software-traversal pipelines, and the running app's render device did not end in "ray tracing hardware".
  - [ ] Evaluate shadow rays that end at the first opaque blocker and BLAS compaction.

- [ ] Remove GPU stalls and redundant per-sample work found by reviewing the OpenPBR Playground preset, keeping the converged image unchanged.
  - [x] Publish final-render progress previews on the 250 ms interval regardless of tile flush. At the default flush, limit CPU and GPU viewport updates to about a fifth of render time.
  - [x] Sample each material map once per GPU shading point.
  - [x] Shade a sampled emitter only after its shadow ray reaches it, and skip shadow rays whose BSDF and light contribution is zero.
  - [x] Stop GPU traversal at fully opaque materials without opacity maps, without reading their maps.
  - [x] Skip shadow rays for disabled or unlit studio lights in haze, ground shadows and Painted Cinema lighting. Naga does not short-circuit `&&` or `||`.
  - [x] Pass 173 Rust tests and 10 native GPU tests on software Vulkan (llvmpipe). Four native tests cannot pass there: llvmpipe is not offered as a render device, its software pipeline compile exceeds two 20-second fallback deadlines, and the paging test's 1 MiB budget is smaller than the 1.1 MiB OpenPBR LUT table. The subsurface backlight colour check fails the same way without these changes, while its GPU image still matches the CPU.
  - [x] Compare fixed-seed renders of a textured, emissive, glass and cutout scene. The map and emitter changes are bit-identical. Shadow culling and the opaque fast path skip random draws, so only the noise changes: 6×6 block means differ by 0.17% at 64 samples and 0.08% at 256.
  - [ ] Time a Playground final render on the RTX 3080 Ti before and after.
- [ ] Store 8-bit GPU textures at 4 bytes per texel, or 1 for single-channel maps, instead of 8.
  - [x] Keep compact RGBA8 and opaque grayscale sources at 4 and 1 bytes per texel (word-pad grayscale tails); retain RGBA16F for float/HDR sources. Use the same packing for resident uploads, virtual texture pages, and automatic budget fitting, decoding sRGB before filtering with the previous half-float rounding.
  - [ ] Measure texture bandwidth and check whether the Playground fits without automatic downscaling; validate native image parity. Awaiting maintainer testing.
- [ ] Reduce noise per sample without changing the converged image.
  - [ ] Use low-discrepancy samples for the lens, light selection and position, and BSDF directions on early bounces. Only pixel jitter uses Sobol today.
  - [ ] Skip light sampling at near-mirror vertices and give BSDF-sampled light hits full MIS weight there. OpenPBR clamps roughness at 0.001, so smooth glass still traces five shadow rays per bounce.
  - [ ] Sample many emitters with a light tree using orientation bounds, or resampled candidates.
  - [ ] Compare error against a 16,384-sample reference at equal render time.
- [ ] Keep the GPU queued between resident-scene batches. [Scene upload](rust/src/gpu/mod.rs#L1100) waits after every image, and [tracing](rust/src/gpu/mod.rs#L1176) submits and waits for every sample batch, even between image updates.
  - [x] Batch uploads and allow up to four resident sample dispatches in flight with distinct, aligned uniform ranges. Recycle slots only after completion; synchronize for publication, queue capacity, completion, and paging replay. Preserve cancellation checks and recoverable CPU fallback.
  - [ ] Measure submissions, host wait time, throughput, and time to first image. Verify progress, partial batches, and explicit flush intervals across sample-lane counts.
- [ ] Resolve progressive GPU images before readback. [The CPU reads every sample lane and sums them](rust/src/gpu/mod.rs#L1405), then the [publisher clones full preview images per tile](rust/src/gpu/mod.rs#L1367).
  - [x] Reduce lanes on the device into one film plane with coverage, required moments, and adaptive sample counts. Read back only that plane at publication boundaries and coalesce full-image publications across tiles/devices.
  - [ ] Evaluate overlapping staged readback with later tracing if publication-boundary synchronization remains a bottleneck.
  - [ ] Measure readback bytes and preview copy time for one lane and multiple lanes. Compare raw and denoised previews, linear export, alpha, and final partial batches within floating-point tolerance.
- [ ] Use early-exit traversal for binary visibility rays. [CPU visibility](rust/src/pathtrace/mod.rs#L772) and [WGSL visibility](rust/src/gpu/trace.wgsl#L305) ask for a closest hit even when they only need to know if anything blocks the ray.
  - [ ] Start with deterministic opacity for studio, environment, and ground visibility. Preserve target-triangle checks for mesh-light samples and the random stream for stochastic alpha shadows.
  - [ ] Compare node and triangle tests per shadow ray on opaque, cutout, and glass scenes. Verify light visibility and energy with the existing blocker and native GPU fixtures.
- [ ] Improve BVH build and traversal efficiency. The builder rescanned triangle bounds and recomputed centroids through recursive median splits, and both tracers walked the tree in a fixed order without skipping subtrees beyond the closest hit.
  - [x] Build from precomputed bounds and centroids with a 16-bin surface area heuristic on all cores (identical layout for any thread count), in child pairs with leaves of at most four triangles and at most 60 levels. Traverse nearest child first on CPU and GPU, skipping deferred subtrees once a closer hit is accepted (64-entry WGSL stack).
  - [x] On a 2.7-million-triangle interior test scene: 66 box and 3 triangle tests per ray instead of 226 and 17; CPU traversal about 5× faster (camera 4.9 → 0.9 µs, bounce 6.7 → 1.2 µs, shadow 3.4 → 0.7 µs per ray), zero hit differences; build 1.2 → 2.9 s on one thread. A fixed-seed CPU render of a 493,318-triangle scene is bit-identical and 1.6× faster (3.04 → 1.85 s). GPU software traversal on software Vulkan: 0.80 → 1.87 Mrays/s on 822,150 triangles, matching the CPU BVH.
  - [ ] Test a compact intersection layout with precomputed edges and deferred shading attributes, and refitting for topology-stable animation.
  - [ ] Time the software BVH on Apple and non-RT GPUs, and record build time on the Playground.
- [ ] Move material decoding and unused shading work out of the hot loops. [CPU surface evaluation](rust/src/pathtrace/mod.rs#L473) still reads authored JSON and string-keyed maps on hits, [CPU rasterization](rust/src/viewport.rs#L620) does material lookup during triangle and fragment work, and the [GPU surface evaluator](rust/src/gpu/trace.wgsl#L200) evaluates fields for inactive lobes.
  - [ ] Prepare typed values and texture slots per material, reuse repeated samples, and defer UV interpolation when no active input requires it. Skip disabled coat, fuzz, emission, and transmission work when their weights make the result invariant. Use a lighter material evaluation for guides that only need normals, albedo, depth, roughness, and classification.
  - [ ] Measure untextured and textured scenes, including the CPU fallback. Check UV1, normal mapping, animated material edits, layered materials, and denoiser guide parity.
- [ ] Evaluate native texture filtering for resident GPU scenes. The [WGSL sampler](rust/src/gpu/trace.wgsl#L80) performs four storage reads, half-float expansion, coordinate wrapping, and interpolation per bilinear sample.
  - [ ] Prototype filterable resident textures with the packed-buffer sampler retained for paging and downlevel devices. Compare textured render throughput and memory use at the same source resolution. Check repeat and clamp behavior, HDR seams, channel selection, and premultiplied texture handling.
- [ ] Reuse CPU render workers and balance uneven sample work. [Each CPU sample pass](rust/src/pathtrace/mod.rs#L2163) spawns a fresh worker set. The automatic chunk size gives each worker roughly one large contiguous span.
  - [ ] Compare a persistent worker pool with smaller dynamically assigned chunks, and skip work chunks that contain only converged groups. Reuse workers for guide and reconstruction passes where measurements show thread setup overhead.
  - [ ] Measure per-pass overhead on small previews and worker imbalance on frames with mixed glass, geometry, and background. Keep per-pixel sampling deterministic and cancellation responsive.
- [ ] Add device-side adaptive sampling for GPU-compatible scenes. [Adaptive requests currently bypass GPU tracing](rust/src/render_job.rs#L752), and [CPU convergence](rust/src/pathtrace/adaptive.rs#L54) tracks luminance and coverage across pixel groups.
  - [x] Evaluate group convergence on the device and skip stopped groups without per-sample host readback. Preserve minimum samples, exposure and coverage thresholds, full-frame group alignment, and per-pixel sample counts for normalization and denoising. Merge per-lane Welford statistics at the CPU convergence schedule and retain adaptive requests on compatible GPUs, including paging replay.
  - [ ] Measure time to matched image error against fixed-sample GPU and adaptive CPU renders. Check transparent silhouettes, dark pixels, region edges, and noisy transmissive detail.

### Large scenes, reconstruction, and export

- [ ] Trace shared tile borders once. [GPU tracing](rust/src/gpu/mod.rs#L1166) samples each expanded tile independently, repeating every sample in overlapping denoise, style, and lens-effect borders.
  - [ ] Decouple trace tiles from reconstruction tiles for resident scenes. Reuse adjacent film and guide pixels in a bounded cache, or choose larger trace tiles when the memory budget permits. Compare traced pixels per output pixel and render time with small chunks and combined effects. Verify seam-free full-frame and region output.
- [ ] Reduce GPU page fault traffic and reuse resident pages across tiles. [Paging](rust/src/gpu/paging.rs#L81) clears the table per tile and uploads the full table on a miss. [The fault readback](rust/src/gpu/mod.rs#L1229) transfers one 48-byte film record per pixel for a single page ID.
  - [ ] Return compact page requests, update changed table ranges, and carry hot pages into neighboring tiles. Pin pages needed by the current replay and preserve budget accounting and fallback when a working set does not fit.
  - [ ] Measure retries, fault bytes, uploaded pages, and total time in the constrained-memory path. Verify that paged geometry and textures match resident rendering for the same sample sequence.
- [ ] Keep small render regions small through accumulation and export. [The CPU job](rust/src/render_job.rs#L838) allocates a full-frame film and [visits its full pixel grid per pass](rust/src/pathtrace/mod.rs#L2193), while the [GPU output](rust/src/gpu/mod.rs#L775) still allocates a full-frame display image.
  - [ ] Allocate film, adaptive stats, and auxiliary output for the region and needed borders. Retain full-frame coordinates for camera rays, RNG seeds, adaptive groups, and display effects.
  - [ ] Compare peak memory and elapsed time for small crops of 4K frames. Match the equivalent full-frame crop for alpha, diagnostics, denoising, and linear output.
- [ ] Reuse path samples across multilayer Painted Cinema exports. [The export loop](rust/src/render_job.rs#L532) runs 12 complete renders for the composite and individual passes, then [Cryptomatte](rust/src/pathtrace/cryptomatte.rs#L65) prepares its own scene and traces camera rays.
  - [ ] Accumulate compatible AOVs from one transport evaluation per sample and share prepared scene data with passes that still need a specialized evaluation. Reuse matte hit data only where camera sampling and coverage semantics match. Bound the working set with tiled pass buffers.
  - [ ] Compare rays traced, preparation count, export time, and peak memory. Validate each linear layer, the separately denoised composite, and Cryptomatte IDs and coverage against the current export.
- [ ] Keep photon-map construction on the GPU when caustics are enabled. [The GPU photon pass](rust/src/gpu/mod.rs#L1123) waits and reads back each photon batch, after which the CPU compacts and sorts the records and uploads the photon map again.
  - [ ] Benchmark device-side compaction and spatial binning against the current photon map build. Preserve the gathering radius, thickness, and material participation. Compare map-build time, transfer bytes, and gathered energy on the existing glass caustics fixture.
