# Geometry capacity baseline

Measured on Apple M5, macOS-27.2.1-arm64-arm-64bit, using the release build.

| Triangles | Raster FPS | Median frame | CPU scene preparation | Peak RSS |
|---:|---:|---:|---:|---:|
| 99,904 | 67.8 | 14.8 ms | 13.0 ms | 41.4 MiB |
| 500,000 | 18.1 | 55.2 ms | 87.7 ms | 161.0 MiB |
| 999,698 | 9.6 | 103.8 ms | 152.1 ms | 310.5 MiB |
| 2,000,000 | 4.9 | 202.7 ms | 321.8 ms | 609.6 MiB |
| 4,999,122 | 2.1 | 480.0 ms | 893.2 ms | 1572.6 MiB |

## Interpretation

The benchmark completed at roughly five million triangles. That is a tested geometry workload, not a maximum polygon limit or proof that a full USD scene of that size is usable. The viewport falls below 20 FPS around 500,000 triangles and reaches roughly 2 FPS at five million. CPU raster navigation is the immediate bottleneck; moving navigation rendering to the GPU is the next performance priority. CPU trace-scene preparation remains under one second at five million in this test.

The FPS values are reciprocal raster-call times, excluding UI, texture upload, and display synchronization. Peak RSS covers the headless process with original triangles plus the normalized CPU trace scene and BVH; it excludes the editor, GPU buffers, USD runtime, embedded image data, and denoising/export buffers. It is a lower-workload reference for real projects, not a total application memory budget.

## Method

Release build, fresh process per count; five orbit views at 800x600, median/worst raster times; CPU BVH preparation; one 256x256 sample, four bounces. One untextured torus/material. No USD import or GPU timing. RSS includes source geometry and prepared CPU trace scene.

A tessellated torus maintains similar screen coverage while increasing geometry count. Counts are rounded to a complete grid. This avoids duplicating coincident triangles or changing overdraw as a shortcut to a large count. It remains a simple single-material scene; heavily overlapping geometry, textures, many objects/materials, and USD import have different costs. Only CPU rendering was measured. Windows/Linux and GPU capacity remain unmeasured.

## Reproduce

```sh
cargo build --release --locked --manifest-path rust/Cargo.toml
python3 rust/tools/benchmark_geometry.py
```

The harness launches a separate process for each size. On macOS, `/usr/bin/time -l` supplies per-process peak RSS. Other platforms report timing but leave peak RSS null. Override sizes with `--counts 100000 1000000`. Individual runs use `rust/target/release/beaver3d-rust --benchmark 1000000`. Counts are restricted to 100–10,000,000 to prevent accidental unbounded allocation. Raw results are in [geometry.json](geometry.json).
