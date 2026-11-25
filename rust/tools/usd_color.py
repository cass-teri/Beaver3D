"""Explicit MaterialX/OpenPBR color conversion into Beaver's linear Rec.709 space."""
from functools import lru_cache
import numpy as np
import PyOpenColorIO as ocio

COLORS = frozenset('base_color specular_color emission_color coat_color fuzz_color subsurface_color transmission_color transmission_scatter subsurface_radius_scale'.split())
LINEAR_709 = 'Linear Rec.709 (sRGB)'
ALIASES = {'srgb': 'sRGB Encoded Rec.709 (sRGB)', 'srgb_tx': 'sRGB Encoded Rec.709 (sRGB)',
           'srgb_texture': 'sRGB Encoded Rec.709 (sRGB)', 'lin_rec709': LINEAR_709,
           'linear': LINEAR_709, 'acescg': 'ACEScg', 'lin_ap1': 'ACEScg',
           'aces2065-1': 'ACES2065-1', 'lin_ap0': 'ACES2065-1', 'raw': LINEAR_709}

@lru_cache(None)
def config():
    return ocio.Config.CreateFromBuiltinConfig('cg-config-v2.2.0_aces-v1.3_ocio-v2.4')

def canonical(space):
    return ALIASES.get(str(space).lower(), str(space))

@lru_cache(None)
def processor(source, destination):
    return config().getProcessor(canonical(source), canonical(destination)).getDefaultCPUProcessor()

def convert(values, source, destination=LINEAR_709):
    data = np.array(values, dtype=np.float32, copy=True, order='C')
    if canonical(source) != canonical(destination):
        processor(source, destination).applyRGB(data)
    if not np.isfinite(data).all():
        raise ValueError('Non-finite color conversion: '+str(source))
    return data

def texture_transform(source):
    """Return the exact decoding/matrix contract for directly sampled color images."""
    name = canonical(source)
    if name == 'sRGB Encoded Rec.709 (sRGB)':
        return 'sRGB', None
    if name == LINEAR_709:
        return 'linear', None
    # These linear spaces differ only by primaries/white point. Use OCIO's exact
    # matrix (including chromatic adaptation); alpha is never color transformed.
    if name in ('ACEScg', 'ACES2065-1', 'Linear Rec.2020', 'Linear P3-D65', 'Linear AdobeRGB'):
        rows = convert(np.eye(3,dtype=np.float32), name)
        return 'linear', rows.T.tolist()
    raise ValueError('Color space requires baking instead of direct texture sampling: '+str(source))
