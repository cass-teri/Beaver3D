# Creative LUTs

Five original Beaver3D looks, provided as 33 x 33 x 33 `.cube` tables.

| File | Look | Suggested starting strength |
| --- | --- | --- |
| [Warm-Film.cube](Warm-Film.cube) | Warm highlights, gentle contrast, restrained saturation and slightly lifted blacks. | 0.75 |
| [Cool-Cinematic.cube](Cool-Cinematic.cube) | Cool blue-cyan shadows, muted color and moderately deeper contrast. | 0.65 |
| [Teal-and-Orange.cube](Teal-and-Orange.cube) | Teal shadows and orange highlights with a stronger split tone. | 0.50 |
| [Soft-Pastel.cube](Soft-Pastel.cube) | Lower contrast and saturation, lifted blacks and soft whites with a faint rosy tint. | 0.80 |
| [High-Contrast.cube](High-Contrast.cube) | Deep shadows, bright highlights and a small saturation boost with a neutral gray axis. | 0.65 |

In **Output -> Imager**, choose **Load LUT...**, open one of these files, and
adjust **LUT strength**. Strength 0 retains the original image; 1 applies the full
look. Use **Clear LUT** to remove it. The strengths above are creative starting
points; adjust them for your scene.

These tables grade display RGB with sRGB / Rec.709 primaries in the 0-1 range.
Use the sRGB camera response, or an OCIO view targeting an sRGB display. Beaver3D
applies the creative LUT after its display transform, gamma and saturation.
Choose your display/view, white balance and exposure first. These are creative
grades rather than ACES, log-to-display conversions or measured film-stock
emulations. Inputs outside 0-1 are clamped by the LUT sampler; outputs stay in
0-1. Soft Pastel and Warm Film deliberately lift black.

Each file contains 35,937 RGB samples with red changing fastest, then green,
then blue, matching Beaver3D's trilinear `.cube` sampler. All files are plain
ASCII with six decimal places. Loading uses the existing LUT control; these
files do not add a preset menu or change the active scene automatically.

## Recipe

The comments in each `.cube` file retain its parameters. To reproduce recipe v1,
sample input RGB on an evenly spaced 33-point grid over 0-1 and, for each sample:

1. Curve each input channel `x` to `c = x + contrast*x*(1-x)*(2*x-1)`.
2. Compute display luma `y = 0.2126*c.r + 0.7152*c.g + 0.0722*c.b`.
3. For each channel `i`, compute `s = y + saturation*(c[i]-y)` and
   `t = 4*y*(1-y)*((1-y)^2*shadows[i] + y^2*highlights[i])`.
4. Output `black + (white-black)*(s+t)`, clamped to 0-1 and rounded to six
   decimal places.

Here `^2` means squaring. Positive contrast deepens the curve; negative contrast
softens it. The tint envelope fades to zero at black and white before the final
black/white remapping. These are project-owned assets covered by the root
[MIT License](../../../LICENSE).
