# Fast navigation raster preview

Measured 2026-11-28 on Windows x64, AMD Ryzen 7 9800X3D, release build.
Five orbit views of a synthetic 679,778-triangle torus with five texture bindings
(base color, metallic, roughness, normal and opacity), no HDR environment, and
one material. The new renderer uses up to four CPU visibility workers.

| Renderer | Size | Median | Worst | Raster FPS | Speedup |
|---|---:|---:|---:|---:|---:|
| Previous navigation renderer | 800×600 | 182.82 ms | 183.06 ms | 5.5 | 1× |
| Fast navigation, same size | 800×600 | 26.20 ms | 26.82 ms | 38.2 | 6.98× |
| Fast navigation, new default | 400×300 | 16.26 ms | 16.87 ms | 61.5 | 11.25× |

These are raster-call times, excluding UI, GPU texture upload, presentation,
idle path-trace preparation, and import. This is a controlled geometry/texture
benchmark, not an end-to-end measurement of the open Harold project. Both
variants include the new, faster bounds calculation, making the reference
conservative relative to the previous complete editor. Five samples do not
establish sustained FPS or a meaningful 95th percentile. Raw measurements:
[navigation-windows.json](navigation-windows.json).

The new viewport caps its longest axis at 400 pixels, or 256 while showing a
progressive import. Geometry is retained without triangle dropping. Visibility
is resolved in independent depth buffers, then merged with stable coplanar ties;
only the final visible surface is shaded. JSON values and texture slots are
prepared per material, and bounds calculations decode material flags once.

Navigation keeps base/emission textures, vertex colors, cutout opacity, image
cards, wire edges, perspective/orthographic camera framing, exposure/display
conversion, studio lights and editable area lights. Environment diffuse lighting
uses six directional samples per frame. It intentionally omits normal,
metallic and roughness maps, environment reflections, screen-space contact
occlusion, painterly finish and lens effects. Materials and highlights are rough
lighting guides; use idle path tracing to judge shadows, glass and final lighting.
Final rendering and idle path tracing retain their existing quality.

Validation: 18 viewport checks, 8 document/project checks and 2 image-layer checks
pass, covering near-plane clipping, parallel depth reduction, textured cutouts,
camera target/roll/projection, colored studio lighting, area-light changes,
HDR rotation/visibility, base textures, and image-card alpha/depth.

Reproduce from the repository root after a release build:

```powershell
python -c 'import subprocess; p=subprocess.run(["rust/target/release/beaver3d-rust.exe","--benchmark-raster","680632"],capture_output=True,text=True,check=True); print(p.stdout)'
```

The existing `--benchmark` geometry/CPU path-tracing harness remains available.
GPU-resident navigation remains a separate roadmap item for further reducing
geometry cost and UI-thread latency on larger scenes.
