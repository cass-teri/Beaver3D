# USD geometry import fix (0.7.1)

The StudioRobot regression asset contains 58,734 triangles and seven material slots. On Apple M5, the original SDK process took 17.5 seconds under cProfile; 13.6 seconds accumulated in `convert`, mainly iterating Gf vectors repeatedly for every triangle corner. Explicit vector indexing reduced the process profile to 3.8 seconds. Bulk NumPy transforms, normal/UV sampling and binary writes reduced the process profile to about 0.45 seconds.

A release run of the progressive Rust import worker measured geometry available at 0.46 seconds and materials/source package ready at 0.62 seconds. This includes Python startup and Rust decoding. These are filesystem-warm, headless measurements for this asset, excluding the first viewport raster frame and UI texture upload. They are not a bound for arbitrary USD scenes, cold disks, remote payloads, or complex material graphs.

Geometry now has an independent publication boundary before material image reads/bakes, environment image loading, and source packaging. The main thread can show and orbit a neutral preview while those steps continue. The final update replaces material/asset metadata without reading/copying the mesh a second time. A backup of the previous document stays alive until completion; failure/cancellation restores it. Save/export/material editing waits for the material stage, and progressive path tracing pauses during import to avoid competing with it.

The bulk converter retains face order and winding, transformed normals, both UV slots, indexed/interpolated primvars, holes, face-subset material indices, and concave polygon ear clipping. Convex quads and triangles use array operations; general polygons retain the scalar triangulator. Binary output uses the same little-endian 124-byte record. Output batches contain at most 65,536 triangles. A scalar reference path remains available to integration tests via `scalarMesh`.

Tests compare bulk/scalar output for triangle, convex/concave quad and concave n-gon faces, mirrored nonuniform transforms, Z-up/unit conversion, indexed face-varying UVs, material subsets, holes, and constant/uniform/vertex/face-varying/smoothed normals. Tests also verify geometry precedes material work, exactly one preview publication, final material-only delivery, cancellation, USDZ re-evaluation and existing renderer/interchange behavior.

Reproduce the full worker measurement:

```sh
cargo build --release --locked --manifest-path rust/Cargo.toml
rust/target/release/beaver3d-rust --benchmark-usd TestAssets/StudioRobot/StudioRobot.usdc
```

The command uses the same SDK runtime and progressive job as the editor, and prints JSON with observed geometry readiness, final readiness, source path, triangle/material counts and SDK phase timings. Phase timings are also visible in the app's USD scene report. Timing values are diagnostics; they do not alter source USD layers.
