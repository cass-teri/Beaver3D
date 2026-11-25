"""Bake one OpenColorIO display/view processor for Beaver3D's linear Rec.709 renderer."""
import base64
import json
import sys

import numpy as np
import PyOpenColorIO as ocio

SIZE = 65
ZERO_INDEX = 18
# Keep this shaper synchronized with DisplayTable::apply in src/imager.rs.
MIN_LOG = -np.log2(17)
MAX_LOG = np.log2(1025)


def bake(source, display, view, input_space):
    if source:
        config = ocio.Config.CreateFromFile(source)
    else:
        builtin = next(
            name for name, _, _, _ in ocio.BuiltinConfigRegistry().getBuiltinConfigs()
            if "cg-config" in name and "aces-v2.0" in name
        )
        config = ocio.Config.CreateFromBuiltinConfig(builtin)
    config.validate()
    displays = {name: list(config.getViews(name)) for name in config.getDisplays()}
    display = display or config.getDefaultDisplay()
    view = view or config.getDefaultView(display)
    if not source:
        view = next(name for name in displays[display] if name.startswith("ACES 2.0"))

    # Prefer the renderer's actual primaries over the config's scene-linear role,
    # which is frequently ACEScg. A custom config can supply an explicit mapping.
    spaces = list(config.getColorSpaceNames())
    linear_709 = config.getColorSpace("lin_rec709") or config.getColorSpace("Linear Rec.709 (sRGB)")
    if not linear_709:
        linear_709 = config.getColorSpace("scene_linear")
    input_space = input_space or (linear_709.getName() if linear_709 else "")
    if not input_space:
        raise ValueError("Set a scene_linear role in the config or include a Linear Rec.709 (sRGB) color space.")
    processor = config.getProcessor(
        input_space, display, view, ocio.TRANSFORM_DIR_FORWARD
    ).getDefaultCPUProcessor()
    shaped = np.concatenate((
        np.linspace(MIN_LOG, 0, ZERO_INDEX, endpoint=False),
        np.linspace(0, MAX_LOG, SIZE - ZERO_INDEX),
    ))
    axis = np.sign(shaped) * (np.exp2(np.abs(shaped)) - 1) / 16
    blue, green, red = np.meshgrid(axis, axis, axis, indexing="ij")
    rgb = np.stack((red, green, blue), axis=-1).astype(np.float32)
    processor.applyRGB(rgb)
    if not np.isfinite(rgb).all():
        raise ValueError("Display transform produced non-finite colors.")
    data = rgb.clip(-65504, 65504).astype("<f2").tobytes()
    return {
        "data": base64.b64encode(data).decode("ascii"),
        "display": display,
        "view": view,
        "input": input_space,
        "spaces": spaces,
        "displays": displays,
    }


if __name__ == "__main__":
    try:
        print(json.dumps(bake(*sys.argv[1:])))
    except Exception as error:
        raise SystemExit(str(error))
