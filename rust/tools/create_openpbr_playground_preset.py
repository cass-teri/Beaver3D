"""Build the portable Playground quality preset; performs no scene rendering."""
import json
import pathlib

from bake_display import bake

CONFIG = 'ocio://cg-config-v2.2.0_aces-v1.3_ocio-v2.4'


def main():
    display = bake(CONFIG, 'sRGB - Display', 'ACES 1.0 - SDR Video', 'Linear Rec.709 (sRGB)')
    display['path'] = CONFIG
    preset = {
        'beaverPreset': {'version': 1, 'scope': 'render-settings',
                         'name': 'OpenPBR Playground — Final'},
        'rustShaderPreset': 'open_pbr', 'rustSurfaceOverride': 'off',
        'rustStyleFinishStrength': 0,
        'rustRenderKernel': 'path', 'rustPreviewKernel': 'path', 'rustFinalKernel': 'path',
        'rustRenderBackend': 'auto', 'rustPreviewBackend': 'auto', 'rustFinalBackend': 'auto',
        'rustPathTracing': True, 'rustExportPathTracing': True,
        'rustPreviewWidth': 1024, 'rustPreviewSamples': 256, 'rustPreviewBounces': 12,
        'resolution': 2048, 'pathTraceSamples': 4096, 'pathTraceBounces': 24, 'rustFinalBounces': 24,
        'rustDiffuseDepth': 8, 'rustGlossyDepth': 12, 'rustTransmissionDepth': 24,
        'rustWhiteLightSpectrum': 'rgb', 'rustAdaptiveSampling': False,
        'rustTerminationPower': 1, 'rustGiClamp': 0, 'rustFireflyClamp': 0,
        'rustAlphaShadows': True, 'rustTranslucentShadows': True, 'caustics': False,
        'rustFilterWidth': 1,
        'rustCoherentRatio': 0, 'rustStaticNoise': True, 'rustParallelSamples': 1,
        'rustGpuBudgetMiB': 0, 'rustWorkChunk': 0, 'rustTileFlushSamples': 16,
        'rustFinalRegion': None, 'rustRenderLayer': None, 'rustAiUpsample': False,
        'denoise': True, 'rustDenoiseStrength': 0.5, 'rustDenoiseStart': 64,
        'rustDenoiseInterval': 64, 'rustDenoiseVolume': False,
        'rustAtmosphereDensity': 0, 'rustGlassSoftness': 0,
        'rustEnvironmentReflections': True,
        'viewTransform': 'ocio', 'rustOcioDisplay': display,
        # +1 stop reproduces the title image's luminance distribution under ACES.
        'exposure': 1, 'rustImagerWhitePoint': [1, 1, 1],
        'rustImagerGamma': 1, 'rustImagerSaturation': 1, 'rustImagerHighlights': 0,
        'rustImagerVignette': 0, 'rustImagerDither': True,
        'rustDisplayLut': None, 'rustDisplayLutStrength': 0,
        'rustBloom': 0, 'rustGlare': 0, 'rustChromaticAberration': 0,
    }
    target = pathlib.Path(__file__).resolve().parents[1] / 'presets' / 'OpenPBR-Playground-Final.json'
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(json.dumps(preset, indent=2, ensure_ascii=False) + '\n', encoding='utf-8')
    print(f'Created {target} ({target.stat().st_size:,} bytes); no scene rendered')


if __name__ == '__main__':
    main()
