# GPU throughput changes awaiting measurement

The four selected roadmap implementations target GPU path-traced rendering:

1. Adaptive requests can stay on compatible GPUs. Each sample lane maintains
   luminance and coverage statistics; a device pass merges these and stops whole
   groups at the minimum sample count and every four samples thereafter. Group
   boundaries remain aligned to full-frame coordinates, including cropped and
   reconstructed tiles. Reconstruction and exports use actual per-pixel counts.
2. Resident tracing allows up to four submissions in flight, each with its own
   aligned uniform slot. Slot recycling and publication wait for completion;
   paged scenes retain synchronous fault/replay handling. Texture uploads batch
   across images, with a 16 MiB staging limit and cancellation checks per chunk.
   Queued batches are tracked on the device context and settled oldest-first
   before slot reuse, readback and the next job (including batches left by a
   cancelled job), so the 10 s stall limit applies to one submission at a time.
   Before this, one readback wait could cover four batches plus the resolve and
   fall back to the CPU while every batch was still progressing.
3. A GPU pass resolves all sample lanes, coverage and moments into one plane
   before readback. Single-lane fixed sampling keeps direct readback without an
   extra dispatch or film plane. Publication coalesces full-image copies across tiles and
   devices (33 ms viewport, 250 ms export preview); completion always publishes.
   Readback currently synchronizes at publication boundaries.
4. Compact sources remain RGBA8 or opaque grayscale on the GPU. Float/HDR
   sources retain RGBA16F. Shared word-addressed packing covers resident upload,
   paging and budget fitting. Grayscale tails are padded to four bytes. The
   compact decoder uses a small table to preserve the previous half-float
   rounding, including sRGB decoding before bilinear interpolation.

No render timings or speedup estimates are claimed. The Windows release build,
nine GPU unit checks, and the GPU film-count normalization test pass. Native
rendering and native GPU tests remain for the maintainer.

## Maintainer validation

- Compare the same release build settings, device, fixed frame seed, resolution,
  bounces and samples before/after. Separate cold pipeline compilation and warm
  renders. Use the Playground, a textured HDR scene, cutouts and glass.
- Record render time, time to first image, host waits/submissions, upload and
  readback bytes, peak memory, and whether the Playground still downscales.
  Readback payload is one 48-byte record per expanded tile pixel regardless of
  sample-lane count; adaptive counts occupy an existing padding component.
- For fixed sampling, compare raw and denoised images, PNG alpha and linear EXR
  at one and multiple lanes, final partial batches and explicit flush intervals.
  Floating-point lane reduction may differ within summation tolerance.
- For adaptive sampling, compare time to matched image error against fixed GPU
  and adaptive CPU output. Check low luminance/exposure, transparent silhouettes,
  noisy glass, odd image dimensions and groups crossing tile/region boundaries.
  Stopping can differ slightly between lane counts because of Welford merge
  rounding. Disabled and unsupported GPU features still use the CPU path.
- Check cancellation, immediate preview restart, device budgets, resident/paged
  agreement and multi-GPU progress. Check all four native pipelines on DX12.

The existing `native_sampling_lanes_preserve_total_and_flush_partial_batches`,
`native_paged_geometry_and_texture_match_resident_samples`,
`native_multi_gpu_tiles_match_single_worker` and `native_compute_regression`
fixtures cover the surrounding paths. The compact-decoding and film-count unit
fixtures pass. The new
`native_adaptive_gpu_keeps_counts_across_lanes_flushes_and_unaligned_regions` and
`native_cancelled_batches_are_settled_one_at_a_time_by_the_next_render` fixtures,
along with the existing native fixtures, were not run. Native pipeline compilation is also not performed
by a normal Cargo build; that build validates and packages WGSL with Naga.
The paging fixture now budgets 2 MiB so the shared OpenPBR LUT and a small page
cache fit; its old 1 MiB budget could not contain the LUT itself.

## Ray tracing hardware and the SAH BVH

GPUs that offer wgpu's `EXPERIMENTAL_RAY_QUERY` (DX12 ray tracing tier 1.1
with shader model 6.5, or Vulkan `VK_KHR_ray_query`) trace with a hardware
acceleration structure. Each render job builds one BLAS with two geometries,
triangles whose materials stop every ray (opaque, committed by the hardware)
and the rest (offered to `accept_hit`, no duplicate candidates), and a
one-instance TLAS. `PackedScene` stores the two classes contiguously, so
`params.scene.y` is the opaque count and hit indices need no table. GPU
budgets, paging, macOS and other GPUs use the software BVH, now a binned
surface-area-heuristic tree traversed nearest child first.

Measured in a Linux workspace without a hardware GPU:

| Measurement | Before | After |
| --- | --- | --- |
| Box / triangle tests per ray, 2.7M-triangle interior, CPU | 226 / 17 | 66 / 3 |
| CPU traversal per ray: camera, bounce, shadow | 4.9, 6.7, 3.4 µs | 0.9, 1.2, 0.7 µs |
| Fixed-seed CPU render, 493,318 triangles, 160², 4 spp | 3.04 s | 1.85 s, bit-identical |
| GPU software traversal, lavapipe, 822,150 triangles | 0.80 Mrays/s | 1.87 Mrays/s |
| Hardware traversal vs CPU BVH, 157,056 rays (lavapipe) | — | 1 grazing difference |

lavapipe implements ray queries in software, so its hardware-path timing says
nothing about RT cores. Both the software-BVH and hardware OpenPBR pipelines
compile there in about 60 s.

### Maintainer validation

- `cargo test --release native_traversal_matches_cpu_bvh -- --ignored --nocapture`
  compares software and hardware GPU traversal with the CPU BVH and prints
  rays per second. `BEAVER_TRAVERSAL_PROPS=200 BEAVER_TRAVERSAL_DETAIL=32
  BEAVER_TRAVERSAL_EDGE=256` gives a larger scene.
- Time the Playground final render with ray tracing hardware, then with
  `BEAVER_RAY_TRACING=0` set before launching Beaver3D. The render status names
  the device with "ray tracing hardware" when it is used. Separate the first
  launch, which compiles the new DXIL, from warm renders. Compare the images.
- Run the native GPU tests on DX12, including
  `native_cached_dxil_uses_the_hlsl_wgpu_generates` and
  `native_openpbr_pipelines_compile_without_rendering`.
