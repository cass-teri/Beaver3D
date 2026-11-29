# OpenPBR Playground — Final

Load `OpenPBR-Playground-Final.json` using **Presets → Load studio preset…**
in the updated Beaver3D build. Import the Playground USD first and choose its
authored render camera. Loading this preset retains the current camera,
projection, film aperture, depth of field, aspect ratio, lights, environment
intensity/placement, geometry, and materials.

For subtle depth of field closer to the title render, copy
`OpenPBR-Playground-ArnoldCamera.usda` next to `ShdrPlygrnd_OpenPBR.usda` and
import it instead. It sublayers the Playground and authors only `fStop = 8` on
`renderCam_main`. The Maya camera's aperture was lost in the USD conversion, which
kept `focusDistance = 169` without an f-stop. The f/8 default retains that focus
distance and keeps most of the scene sharp with slight background blur. It
replaces the earlier f/2 estimate, which produced too much bokeh compared with
the goal image.

## Optional title-image bottle reconstruction

For the softer, less saturated bottle in the title image, copy
`OpenPBR-Playground-ArnoldBottle.usda` next to `ShdrPlygrnd_OpenPBR.usda`
(alongside its `textures` directory) and import that layer instead. Use the
`OpenPBR-Playground-Final.json` display/transport preset and `renderCam_mainCU`
for title-image comparisons. This bottle layer does not change the camera.

This is an artistic reconstruction, not a recovery of the original Maya graph.
The shipped MaterialX has almost smooth transmission, a disabled coat, and no
diffuse share. Its USD opinions also refer to nodes absent from that graph.
The optional layer explicitly replaces only `/World/Looks/bottle` with:

- The unused raw `Trans` and `CoatOpac` maps driving transmission and coat weights,
  with transmission multiplied by 1.06 to keep most light in the glass lobe.
- A white base contributing where the transmission map is below one.
- The original scratch map remapped to roughness `0.07 + 0.93 * map`, preserving
  scratches while softening the transmission between them.
- Coat IOR 1.5, roughness 0.33 and isotropic roughness. The shipped coat IOR of
  1 would prevent the coat from roughening the transmission in Adobe's BSDF.
- The original ribbed normal map, including its green-channel flip, and the
  original fuzz response. The height map is not added over the same rib detail.
- A less saturated transmission tint of linear `(0.75, 1, 0.7)` to restore the
  red and blue missing from the original green transmission.

Colours explicitly use linear Rec.709, matching the source MaterialX. The
thin-wall flag, opacity and base IOR are retained. No
material-name special case is added to the importer or renderer. Open the
original Playground layer to return to the shipped material.

In a 1024-pixel GPU render with a 310 × 205 bottle crop at 64 samples, the
first reconstruction reduced mean absolute RGB error within a fixed bottle mask from
40.9 to 30.9/255 (24%) under identical Filmic settings. The mask excludes most
background and foreground objects; this is an approximate appearance match,
not full Arnold parity. The final tint/transmission refinement with the ACES
preset reaches 26.8/255 in that mask, a 34% reduction from the initial scene;
this last comparison includes the display/transport changes as well as the
material changes. A closed-volume trial produced rib refraction but overly
pale highlights and was rejected. Fine distortion and shadow parity remain
open.

## Final render settings

An independent check against the title image confirms this preset's display
settings: re-displaying a Beaver render under ACES 1.0 SDR at +1 stop gave the
lowest error against the reference (14.4/255 mean absolute error, versus 18.1 for
an untone-mapped sRGB view). Renders made with ACES 2.0 at 0 stops are about one
stop darker than the reference.

| Setting | Value |
| --- | --- |
| Final output width | 2048 px; current aspect ratio retained |
| Final samples | 4096 per pixel |
| Final surface bounces | 24 |
| Diffuse / glossy / transmission depth limits | 8 / 12 / 24 |
| Idle preview | 1024 px, 256 samples, 12 bounces |
| Renderer | OpenPBR path tracing, Auto / prefer GPU |
| Denoising | Enabled, strength 0.5, starting at sample 64 |
| Display | ACES 1.0 - SDR Video, sRGB display |
| Exposure / gamma / saturation | +1 stop / 1 / 1 |
| Additional haze / glass softening / bloom / glare | 0 |
| Translucent shadows | On (OpenPBR reference straight-through shadows) |
| Glass caustics (photon map) | Off; caustics replace translucent shadows when enabled |

The display transform is embedded, so loading does not require an external OCIO
file or a separate color-table bake. It uses OpenColorIO's
`cg-config-v2.2.0_aces-v1.3_ocio-v2.4`, with linear Rec.709 input. ACES 1.0 SDR is
a starting point based on [Maya's documented default view](https://help.autodesk.com/cloudhelp/2026/ENU/Maya-Rendering/files/GUID-A9CA3572-FAFA-440D-92EB-37566A2DFE0B.htm).
The goal is Arnold's title render of the scene. In a CPU reference render of the
public Playground scene, ACES at +1 stop reproduces the title image's luminance
distribution (25th–95th percentiles within 0.03), while ACES at 0 stops is about
one stop darker. This exposure is a match to that image, not a recovered grade;
the original display settings were not supplied.

The preset selects RGB path tracing, disables adaptive sampling, removes render
cropping/layer isolation/upscaling, and uses unclamped radiance. It turns on
translucent shadows and turns off photon caustics, which would otherwise double
count light through the bottle, jar and other smooth translucent materials. USD
subdivision and texture-resolution choices remain part of the import; this
preset does not rebuild geometry or textures.

This file uses the version-1 `beaverPreset.scope = "render-settings"` format.
It requires the updated loader: older builds treat JSON presets as full studio
replacements and can reset framing and reinstall studio lights.

To regenerate the identical settings and embedded display table with the project
OpenUSD/OpenColorIO Python runtime:

```sh
python rust/tools/create_openpbr_playground_preset.py
```

## Creative color LUTs

The [luts](luts/README.md) directory contains five creative `.cube` looks:
Warm Film, Cool Cinematic, Teal & Orange, Soft Pastel, and High Contrast.
Load them with **Output -> Imager -> Load LUT...** and adjust **LUT strength**.
