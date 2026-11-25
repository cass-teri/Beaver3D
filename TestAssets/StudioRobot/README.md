# Studio Robot rendering test

Created in Blender 5.3.0 with `create_scene.py`. The asset has 38 mesh objects, 29,123 evaluated polygons, six source materials, and one 4096 × 4096 RGBA checker texture. This is a functional/material fixture, not a maximum-complexity performance benchmark.

## Open

- `StudioRobot.blend`: editable source, with the texture packed into the file.
- `StudioRobot.usdc`: Y-up USD export for Beaver3D. Keep the adjacent `textures` folder when moving it.

The Blender texture uses `//textures/checker_opacity_4k.png`, relative to the
`.blend` file, and its saved file-browser directory uses `//`. The reference
PNGs identify their source as `./StudioRobot.blend` in metadata. The generation
script keeps texture/browser paths relative and disables absolute filename
stamping in newly rendered PNGs.

## What it exercises

| Feature | Scene element |
| --- | --- |
| Dielectric color and roughness | Orange painted shell, ivory cap |
| Metalness and highlights | Titanium lens housing, shoulder joints, fasteners |
| High roughness | Dark rubber boots, hands, and plinth |
| Emission | Cyan lens ring, antenna tip |
| UV image loading and opacity | Perforated checker card with a 4K RGBA texture |
| Normals and edge highlights | Smooth spheres, beveled boxes, thin torus rings |
| Framing and orientation | Asymmetric robot/card composition exported from Blender Z-up to USD Y-up |
| Transparent export | Plinth, card, and free-standing geometry |

Normal-map textures, skeletal binding/default pose, HDRI import, and maximum asset complexity are not covered by this fixture.

## Verify

The Blender reference images use Cycles at 1200px with 48 samples, denoising, AgX, and three area lights. Run the Beaver3D import and project round-trip test from the repository root after [setting up OpenUSD](../../rust/README.md#direct-usd-import-06).

```sh
cargo test --locked --manifest-path rust/Cargo.toml studio_robot_openusd_import
```

To regenerate the source assets, run:

```sh
"/path/to/Blender.app/Contents/MacOS/Blender" --background --factory-startup --python TestAssets/StudioRobot/create_scene.py
```
