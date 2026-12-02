//! Shared render-setting metadata for MCP clients and panel search, with
//! defaults, accepted ranges and meaning. Defaults and ranges mirror what the
//! renderer applies when it reads each key; keep them in step with
//! `render_controls.rs`, `main.rs` and `workspace.rs`.

use serde_json::{Map, Value, json};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Group {
    Output,
    Sampling,
    Transport,
    Denoise,
    Camera,
    Lighting,
    Environment,
    Display,
    Post,
    Look,
    Preview,
}

pub(crate) const GROUPS: [(Group, &str); 11] = [
    (Group::Output, "output"),
    (Group::Sampling, "sampling"),
    (Group::Transport, "transport"),
    (Group::Denoise, "denoise"),
    (Group::Camera, "camera"),
    (Group::Lighting, "lighting"),
    (Group::Environment, "environment"),
    (Group::Display, "display"),
    (Group::Post, "post"),
    (Group::Look, "look"),
    (Group::Preview, "preview"),
];

impl Group {
    pub(crate) fn name(self) -> &'static str {
        GROUPS
            .iter()
            .find(|(group, _)| *group == self)
            .map(|(_, name)| *name)
            .unwrap_or("other")
    }

    pub(crate) fn parse(name: &str) -> Option<Self> {
        GROUPS
            .iter()
            .find(|(_, candidate)| *candidate == name)
            .map(|(group, _)| *group)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Kind {
    Number(f64, f64),
    Integer(f64, f64),
    Bool,
    Choice(&'static [&'static str]),
    /// Linear RGB, three finite numbers.
    Color,
    /// `[x, y, width, height]` in final-output pixels, or null.
    Region,
    Text,
    NumberArray(usize, f64, f64),
    IntegerChoice(&'static [u32]),
    Object,
}

pub(crate) struct Entry {
    pub(crate) key: &'static str,
    pub(crate) group: Group,
    pub(crate) kind: Kind,
    /// JSON used when the key is unset; `null` means the scene decides.
    pub(crate) default: &'static str,
    pub(crate) about: &'static str,
}

const KERNELS: &[&str] = &["path", "neural", "direct", "pmc", "info"];

use Group::*;
use Kind::*;

macro_rules! entry {
    ($key:literal, $group:ident, $kind:expr, $default:literal, $about:literal) => {
        Entry {
            key: $key,
            group: $group,
            kind: $kind,
            default: $default,
            about: $about,
        }
    };
}

pub(crate) const ENTRIES: &[Entry] = &[
    entry!(
        "cameraApertureScale",
        Camera,
        Number(0.000000001, 1e6),
        "0.001",
        "World-unit scale of the physical camera aperture."
    ),
    entry!(
        "rustCameraFilmScale",
        Camera,
        Number(0.000001, 1e6),
        "1",
        "Film aperture scale imported with the authored camera."
    ),
    entry!(
        "rustCameraMotionBlur",
        Camera,
        Bool,
        "false",
        "Interpolate from the scene_camera capture_shutter reference."
    ),
    entry!(
        "rustShutterOpen",
        Camera,
        Number(0., 1.),
        "0",
        "Opening fraction of captured camera/geometry motion."
    ),
    entry!(
        "rustShutterClose",
        Camera,
        Number(0., 1.),
        "1",
        "Closing fraction; renderer clamps it above shutter open."
    ),
    entry!(
        "rustStereoSeparation",
        Camera,
        Number(0., 1e6),
        "0.065",
        "Stereo eye separation in scene units."
    ),
    entry!(
        "rustStereoConvergence",
        Camera,
        Number(0.000001, 1e10),
        "null",
        "Stereo convergence distance; defaults to the current camera distance."
    ),
    entry!(
        "rustAoDistance",
        Transport,
        Number(0.0001, 1e6),
        "1",
        "Ambient occlusion ray distance for the direct kernel."
    ),
    entry!(
        "rustDirectGi",
        Transport,
        Choice(&["none", "ao", "diffuse"]),
        "\"none\"",
        "Direct lighting global illumination approximation."
    ),
    entry!(
        "causticPhotonDepth",
        Transport,
        Integer(1., 128.),
        "null",
        "Photon path depth; defaults to the bounce count."
    ),
    entry!(
        "rustPmcExploration",
        Transport,
        Integer(1., 16.),
        "2",
        "PMC local mutation attempts per pixel per pass."
    ),
    entry!(
        "rustPmcDirectImportance",
        Transport,
        Number(0., 1.),
        "0.5",
        "PMC direct lighting importance."
    ),
    entry!(
        "rustPmcMaxRejects",
        Transport,
        Integer(1., 16.),
        "4",
        "PMC consecutive rejection limit."
    ),
    entry!(
        "rustDenoisePasses",
        Denoise,
        Bool,
        "false",
        "Denoise separated lighting passes."
    ),
    entry!(
        "rustExportPathTracing",
        Output,
        Bool,
        "true",
        "Use path tracing for final image export."
    ),
    entry!(
        "rustRenderBackend",
        Sampling,
        Text,
        "\"auto\"",
        "auto, cpu, all-gpus, or a device id from get_application_state status."
    ),
    entry!(
        "rustRenderKernel",
        Sampling,
        Choice(KERNELS),
        "\"path\"",
        "Shared render kernel; preview/final overrides take precedence."
    ),
    entry!(
        "rustInfoChannel",
        Output,
        Choice(&[
            "normals", "uv", "depth", "motion", "object", "material", "noise"
        ]),
        "\"normals\"",
        "Info diagnostic output channel."
    ),
    entry!(
        "rustInfoDepthRange",
        Output,
        Number(0.000001, 1e12),
        "null",
        "Info depth display range; defaults to four scene extents."
    ),
    entry!(
        "rustRenderLayer",
        Output,
        Text,
        "null",
        "Render only this named USD layer; null renders every layer."
    ),
    entry!(
        "rustDeepSamples",
        Output,
        Integer(1., 64.),
        "8",
        "Deep EXR samples per pixel."
    ),
    entry!(
        "rustDeepMergeTolerance",
        Output,
        Number(0., 1e6),
        "0.001",
        "Deep sample depth merge tolerance."
    ),
    entry!(
        "rustPaintedCinemaLinearOutput",
        Look,
        Bool,
        "false",
        "Retain linear Painted Cinema output for EXR export."
    ),
    entry!(
        "rustPaintedCinemaPass",
        Look,
        Integer(0., 11.),
        "0",
        "Painted Cinema pass: 0 composite; 1..8 layers; 9 base color; 10 shadow; 11 reflection."
    ),
    entry!(
        "rustPaintedCinemaPigment",
        Look,
        Number(0., 1.),
        "0.35",
        "Painted Cinema pigment strength."
    ),
    entry!(
        "rustPaintedCinemaShadows",
        Look,
        Color,
        "[0.68,0.77,1.0]",
        "Painted Cinema shadow tint."
    ),
    entry!(
        "rustPaintedCinemaHighlights",
        Look,
        Color,
        "[1.0,0.91,0.76]",
        "Painted Cinema highlight tint."
    ),
    entry!(
        "rustPaintedCinemaLayers",
        Look,
        NumberArray(8, 0., 4.),
        "[1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0]",
        "Linear gains for the eight Painted Cinema layers."
    ),
    entry!(
        "rustToonShadowAmbient",
        Look,
        Number(0., 2.),
        "1",
        "Ambient response of toon shadows, lit by the environment image; no effect without one."
    ),
    entry!(
        "rustAdaptiveExposure",
        Sampling,
        Number(-16., 16.),
        "0",
        "Expected adaptive-sampling display exposure."
    ),
    entry!(
        "rustAdaptiveGroup",
        Sampling,
        IntegerChoice(&[1, 2, 4]),
        "2",
        "Adaptive pixel grouping edge."
    ),
    entry!(
        "rustAdaptiveLodBias",
        Transport,
        Number(-3., 3.),
        "null",
        "Geometry LOD bias applied at scene import/reevaluation."
    ),
    entry!(
        "rustMaxSubdivisionLevel",
        Transport,
        Integer(0., 3.),
        "3",
        "Subdivision cap applied on import/reevaluation."
    ),
    entry!(
        "rustUdimTileSize",
        Transport,
        IntegerChoice(&[1024, 2048, 4096]),
        "2048",
        "UDIM texture tile resolution on import/reevaluation."
    ),
    entry!(
        "rustGpuBudgetMiB",
        Sampling,
        Integer(0., 65536.),
        "0",
        "Per-device GPU buffer budget; zero fits the video memory Windows lets Beaver3D use (elsewhere, zero sets no limit)."
    ),
    entry!(
        "rustWorkChunk",
        Sampling,
        IntegerChoice(&[0, 16, 32, 64, 128, 256, 512, 1024]),
        "0",
        "Work tile edge; zero chooses automatically."
    ),
    entry!(
        "rustPreviewBackend",
        Preview,
        Text,
        "null",
        "Preview backend override; null uses shared backend. Device ids are listed in get_application_state."
    ),
    entry!(
        "rustVolumeDistance",
        Transport,
        Number(0.05, 16.),
        "4",
        "Normalized haze integration distance."
    ),
    entry!(
        "rustVolumeStep",
        Transport,
        Number(0.01, 16.),
        "4",
        "Normalized haze integration step size."
    ),
    entry!(
        "rustVolumeLightSamples",
        Transport,
        Integer(1., 8.),
        "1",
        "Direct-light samples per haze integration step."
    ),
    entry!(
        "rustPreviewPresets",
        Preview,
        Object,
        "{}",
        "Named viewport renderer presets; objects of setting keys and values."
    ),
    entry!(
        "rustFinalPresets",
        Output,
        Object,
        "{}",
        "Named final renderer presets; objects of setting keys and values."
    ),
    // Output
    entry!(
        "resolution",
        Output,
        Integer(256., 4096.),
        "2048",
        "Final render width in pixels. Height is width ÷ outputAspectRatio."
    ),
    entry!(
        "outputAspectRatio",
        Output,
        Number(1., 4.),
        "null",
        "Frame width ÷ height for the viewport and final render (1 by default; 2 for panorama and stereo)."
    ),
    entry!(
        "transparent",
        Output,
        Bool,
        "false",
        "Render the background transparent; PNG output keeps alpha."
    ),
    entry!(
        "background",
        Output,
        Color,
        "[0.07, 0.07, 0.07]",
        "Linear RGB background where no environment is visible to the camera."
    ),
    entry!(
        "rustFinalRegion",
        Output,
        Region,
        "null",
        "Render only [x, y, width, height] of the final frame, in final-resolution pixels; null renders the whole frame."
    ),
    entry!(
        "rustAiUpsample",
        Output,
        Bool,
        "false",
        "Trace final renders at half width and height and reconstruct full size with learned filters."
    ),
    // Sampling
    entry!(
        "pathTraceSamples",
        Sampling,
        Integer(1., 65536.),
        "64",
        "Samples per pixel for final renders. The render tool's samples argument overrides it for one render."
    ),
    entry!(
        "pathTraceBounces",
        Sampling,
        Integer(1., 128.),
        "12",
        "Default maximum path length; rustFinalBounces and rustPreviewBounces override it."
    ),
    entry!(
        "rustFinalBounces",
        Sampling,
        Integer(1., 128.),
        "null",
        "Maximum bounces for final renders (unset: pathTraceBounces)."
    ),
    entry!(
        "rustDiffuseDepth",
        Sampling,
        Integer(0., 128.),
        "128",
        "Maximum diffuse bounces in a path."
    ),
    entry!(
        "rustGlossyDepth",
        Sampling,
        Integer(0., 128.),
        "128",
        "Maximum glossy reflection bounces in a path."
    ),
    entry!(
        "rustTransmissionDepth",
        Sampling,
        Integer(0., 128.),
        "128",
        "Maximum transmission bounces in a path; glass and liquids need several."
    ),
    entry!(
        "rustFinalKernel",
        Sampling,
        Choice(KERNELS),
        "\"path\"",
        "Final render kernel: path (OpenPBR path tracing, GPU capable), neural (neural radiance cache, CPU), direct (direct light with optional AO or diffuse GI, CPU), pmc (CPU, for hard light paths), info (AOV channels)."
    ),
    entry!(
        "rustFinalBackend",
        Sampling,
        Text,
        "null",
        "Final render backend override; null uses rustRenderBackend. Device ids are listed by get_application_state."
    ),
    entry!(
        "rustAdaptiveSampling",
        Sampling,
        Bool,
        "false",
        "Stop sampling pixel groups that have converged. Adaptive renders currently run on the CPU."
    ),
    entry!(
        "rustAdaptiveThreshold",
        Sampling,
        Number(0.001, 0.25),
        "0.02",
        "Noise level at which an adaptive pixel group stops; lower is cleaner and slower."
    ),
    entry!(
        "rustAdaptiveMinimum",
        Sampling,
        Integer(2., 65536.),
        "32",
        "Samples every pixel takes before adaptive stopping."
    ),
    entry!(
        "rustWhiteLightSpectrum",
        Sampling,
        Choice(&["rgb", "d65", "flat"]),
        "\"rgb\"",
        "RGB rendering, or spectral rendering with a D65 or flat white. Spectral renders run on the CPU and show dispersion."
    ),
    entry!(
        "rustFilterWidth",
        Sampling,
        Number(0., 3.),
        "1",
        "Pixel filter width in pixels; wider is softer."
    ),
    entry!(
        "rustParallelSamples",
        Sampling,
        Integer(1., 16.),
        "1",
        "GPU samples traced per dispatch. Higher is faster, but each dispatch runs longer (Windows stops GPU work that takes over about 2 s)."
    ),
    entry!(
        "rustTileFlushSamples",
        Sampling,
        Integer(1., 65536.),
        "1",
        "Samples traced per tile before the tile is merged into the image."
    ),
    entry!(
        "rustCoherentRatio",
        Sampling,
        Number(0., 1.),
        "0",
        "Share random paths among neighbouring pixels. Faster, but can leave blocks at low sample counts."
    ),
    entry!(
        "rustStaticNoise",
        Sampling,
        Bool,
        "true",
        "Use the same noise pattern every render, so renders compare cleanly; off varies it."
    ),
    // Light transport
    entry!(
        "rustTerminationPower",
        Transport,
        Number(0., 4.),
        "1",
        "Strength of Russian-roulette path termination; lower keeps more long paths."
    ),
    entry!(
        "rustGiClamp",
        Transport,
        Number(0., 10000.),
        "0",
        "Clamp indirect light per sample (0 disables). Removes fireflies but loses energy."
    ),
    entry!(
        "rustFireflyClamp",
        Transport,
        Number(0., 10000.),
        "0",
        "Clamp every sample's brightness (0 disables)."
    ),
    entry!(
        "rustRayEpsilon",
        Transport,
        Number(0.000001, 0.01),
        "0.0001",
        "Ray offset that avoids self-intersection, in normalized scene units."
    ),
    entry!(
        "caustics",
        Transport,
        Bool,
        "false",
        "Photon-mapped caustics through smooth glass. Replaces translucent shadows. When false with translucent shadows on, there are no caustics."
    ),
    entry!(
        "causticPhotonCount",
        Transport,
        Integer(1024., 524288.),
        "131072",
        "Photons traced for caustics."
    ),
    entry!(
        "causticRadius",
        Transport,
        Number(0., 1e9),
        "null",
        "Caustic gather radius in scene units (unset: scene size ÷ 200)."
    ),
    entry!(
        "causticThickness",
        Transport,
        Number(0.01, 0.5),
        "0.1",
        "Caustic gather thickness as a fraction of the radius."
    ),
    entry!(
        "causticGuiding",
        Transport,
        Number(0., 0.95),
        "0.5",
        "How strongly photons are guided toward visible regions."
    ),
    entry!(
        "rustTranslucentShadows",
        Transport,
        Bool,
        "true",
        "Shadows pass straight through transmissive surfaces, tinted (the OpenPBR reference behaviour). Without photon caustics, diffuse surfaces then get light through glass only this way: no caustics from glass or mirrors, and no sparkles. False path traces those caustics."
    ),
    entry!(
        "rustAlphaShadows",
        Transport,
        Bool,
        "false",
        "Shadows respect opacity (cut-out) maps."
    ),
    entry!(
        "rustGlassSoftness",
        Transport,
        Number(0., 0.5),
        "0",
        "Extra roughness for smooth glass, trading sharpness for less noise."
    ),
    entry!(
        "rustAtmosphereDensity",
        Transport,
        Number(0., 0.2),
        "0",
        "Density of atmospheric haze filling the scene."
    ),
    entry!(
        "groundShadows",
        Transport,
        Bool,
        "false",
        "Add a shadow-catching ground plane under the scene."
    ),
    entry!(
        "rustSurfaceOverride",
        Transport,
        Choice(&["off", "clay", "irradiance"]),
        "\"off\"",
        "Replace every material with clay, or show irradiance, for lighting checks."
    ),
    entry!(
        "sceneLightsEnabled",
        Transport,
        Bool,
        "true",
        "Render lights that came with the imported scene."
    ),
    // Denoising
    entry!("denoise", Denoise, Bool, "true", "Denoise final renders."),
    entry!(
        "rustDenoiseStrength",
        Denoise,
        Number(0., 1.),
        "0.5",
        "Denoiser strength; lower keeps more texture detail."
    ),
    entry!(
        "rustDenoiseStart",
        Denoise,
        Integer(0., 65536.),
        "0",
        "Sample count at which progressive denoising starts (0 = automatic)."
    ),
    entry!(
        "rustDenoiseInterval",
        Denoise,
        Integer(0., 65536.),
        "0",
        "Samples between progressive denoiser updates (0 = automatic)."
    ),
    entry!(
        "rustDenoiseVolume",
        Denoise,
        Bool,
        "false",
        "Denoise atmospheric scattering too."
    ),
    // Camera and lens
    entry!(
        "focalLength",
        Camera,
        Number(1., 2000.),
        "50",
        "Lens focal length in millimetres."
    ),
    entry!(
        "orthographic",
        Camera,
        Bool,
        "false",
        "Orthographic projection."
    ),
    entry!(
        "depthOfField",
        Camera,
        Bool,
        "false",
        "Lens blur from fStop and focusDistance (perspective only)."
    ),
    entry!(
        "fStop",
        Camera,
        Number(0.7, 32.),
        "5.6",
        "Aperture f-number; smaller is blurrier."
    ),
    entry!(
        "focusDistance",
        Camera,
        Number(0.0001, 1e9),
        "null",
        "Distance to the focal plane in scene units (unset: half the camera distance)."
    ),
    entry!(
        "rustApertureBlades",
        Camera,
        Integer(0., 12.),
        "0",
        "Polygonal bokeh with this many blades; 0 is round."
    ),
    entry!(
        "rustApertureAspect",
        Camera,
        Number(0.25, 4.),
        "1",
        "Anamorphic bokeh stretch."
    ),
    entry!(
        "rustTraceProjection",
        Camera,
        Choice(&["standard", "panorama", "stereo"]),
        "\"standard\"",
        "Camera projection for final renders."
    ),
    // Studio lighting
    entry!(
        "keyIntensity",
        Lighting,
        Number(0., 100000.),
        "1300",
        "Studio key light intensity (panel range 0–3000)."
    ),
    entry!(
        "fillIntensity",
        Lighting,
        Number(0., 100000.),
        "450",
        "Studio fill light intensity (panel range 0–3000)."
    ),
    entry!(
        "rimIntensity",
        Lighting,
        Number(0., 100000.),
        "900",
        "Studio rim light intensity, when the rim light is on (panel range 0–3000)."
    ),
    entry!(
        "shadowSoftness",
        Lighting,
        Number(0., 24.),
        "0",
        "Softness of the studio key light's shadows."
    ),
    entry!(
        "rustLightAngle",
        Lighting,
        Number(-std::f64::consts::PI, std::f64::consts::PI),
        "0.8",
        "Direction of the studio key light around the subject, in radians."
    ),
    // Environment
    entry!(
        "environmentIntensity",
        Environment,
        Number(0., 1000.),
        "1",
        "Environment (HDRI) light strength (panel range 0–3)."
    ),
    entry!(
        "environmentRotation",
        Environment,
        Number(-360., 360.),
        "0",
        "Environment rotation in degrees."
    ),
    entry!(
        "sceneEnvironmentIntensity",
        Environment,
        Number(0., 1000.),
        "1",
        "Multiplier from the imported scene's dome light."
    ),
    entry!(
        "sceneEnvironmentTint",
        Environment,
        Color,
        "[1, 1, 1]",
        "Linear RGB tint from the imported scene's dome light."
    ),
    entry!(
        "rustEnvironmentCameraVisible",
        Environment,
        Bool,
        "null",
        "Show the environment behind the scene (unset: follows rustEnvironmentBackground)."
    ),
    entry!(
        "rustEnvironmentBackground",
        Environment,
        Bool,
        "false",
        "Legacy switch for showing the environment behind non-transparent renders."
    ),
    entry!(
        "rustEnvironmentReflections",
        Environment,
        Bool,
        "true",
        "Environment appears in reflections and refractions."
    ),
    // Display (imager)
    entry!(
        "viewTransform",
        Display,
        Choice(&["filmic", "reinhard", "aces", "ocio"]),
        "\"filmic\"",
        "Tone mapping and display transform. aces and ocio need a display table: choose them once in Output → Imager to create it."
    ),
    entry!(
        "exposure",
        Display,
        Number(-16., 16.),
        "0",
        "Exposure in stops (panel range −4 to +4)."
    ),
    entry!(
        "rustImagerGamma",
        Display,
        Number(0.25, 4.),
        "1",
        "Display gamma adjustment."
    ),
    entry!(
        "rustImagerSaturation",
        Display,
        Number(0., 2.),
        "1",
        "Colour saturation."
    ),
    entry!(
        "rustImagerWhitePoint",
        Display,
        Color,
        "[1, 1, 1]",
        "White balance: the linear colour that should display as neutral."
    ),
    entry!(
        "rustImagerHighlights",
        Display,
        Number(0., 1.),
        "0",
        "Highlight compression; rolls off bright areas."
    ),
    entry!(
        "rustImagerVignette",
        Display,
        Number(0., 1.),
        "0",
        "Vignette strength."
    ),
    entry!(
        "rustImagerDither",
        Display,
        Bool,
        "false",
        "Dither 8-bit output to hide banding."
    ),
    entry!(
        "rustCameraResponse",
        Display,
        Choice(&["srgb", "gamma22", "gamma18"]),
        "\"srgb\"",
        "Output encoding curve."
    ),
    entry!(
        "rustDisplayLutStrength",
        Display,
        Number(0., 1.),
        "1",
        "Strength of the creative LUT loaded in Output → Imager."
    ),
    // Post-processing
    entry!(
        "rustBloom",
        Post,
        Number(0., 2.),
        "0",
        "Bloom around bright areas."
    ),
    entry!(
        "rustGlare",
        Post,
        Number(0., 2.),
        "0",
        "Glare streaks from highlights."
    ),
    entry!(
        "rustChromaticAberration",
        Post,
        Number(0., 1.),
        "0",
        "Lens colour fringing toward the frame edges."
    ),
    // Look
    entry!(
        "rustShaderPreset",
        Look,
        Choice(&[
            "open_pbr",
            "toon",
            "anime",
            "inked_comic",
            "soft_cartoon",
            "oil_paint",
            "watercolor",
            "gouache",
            "soft_pastel",
            "painted_cinema"
        ]),
        "\"open_pbr\"",
        "Scene-wide shading style; open_pbr is physically based."
    ),
    entry!(
        "rustStyleFinishStrength",
        Look,
        Number(0., 1.),
        "1",
        "Strength of the stylized finish for non-OpenPBR looks."
    ),
    // Viewport preview
    entry!(
        "rustPathTracing",
        Preview,
        Bool,
        "false",
        "User-only viewport preference, off by default. Change it with the Refine viewport while idle checkbox in Beaver3D; scenes, presets and MCP cannot change it."
    ),
    entry!(
        "rustPreviewWidth",
        Preview,
        Integer(256., 1024.),
        "800",
        "Largest width of the viewport path-traced preview."
    ),
    entry!(
        "rustPreviewSamples",
        Preview,
        Integer(1., 65536.),
        "64",
        "Samples for the viewport preview."
    ),
    entry!(
        "rustPreviewBounces",
        Preview,
        Integer(1., 128.),
        "null",
        "Maximum bounces for the viewport preview (unset: pathTraceBounces)."
    ),
    entry!(
        "rustPreviewKernel",
        Preview,
        Choice(KERNELS),
        "\"path\"",
        "Viewport preview kernel; see rustFinalKernel."
    ),
];

pub(crate) fn find(key: &str) -> Option<&'static Entry> {
    ENTRIES.iter().find(|entry| entry.key == key)
}

impl Entry {
    pub(crate) fn default_value(&self) -> Value {
        serde_json::from_str(self.default).unwrap_or(Value::Null)
    }

    /// One line for get_settings: `key = value — kind, default. About.`
    pub(crate) fn line(&self, value: &Value) -> String {
        let range = |min: f64, max: f64| format!("{min} to {max}");
        let kind = match self.kind {
            Number(min, max) => format!("number {}", range(min, max)),
            Integer(min, max) => format!("integer {}", range(min, max)),
            Bool => "true or false".into(),
            Choice(options) => format!("one of {}", options.join(", ")),
            Color => "linear [r, g, b]".into(),
            Region => "[x, y, width, height] or null".into(),
            Text => "text".into(),
            NumberArray(len, min, max) => format!("{len} numbers {}", range(min, max)),
            IntegerChoice(options) => format!("integer from {options:?}"),
            Object => "JSON object".into(),
        };
        let default = self.default_value();
        let default = if default.is_null() {
            "scene-dependent".to_owned()
        } else {
            tidy(&default).to_string()
        };
        format!(
            "{} = {} — {kind}; default {default}. {}",
            self.key,
            tidy(value),
            self.about
        )
    }

    /// Check a new value; `null` (restore the default) is always accepted.
    /// Integers are rounded.
    pub(crate) fn check(&self, value: &Value) -> Result<Value, String> {
        if value.is_null() {
            return Ok(Value::Null);
        }
        let key = self.key;
        let number = |min: f64, max: f64| {
            let n = value
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or(format!("{key} must be a number."))?;
            if !(min..=max).contains(&n) {
                return Err(format!("{key} must be between {min} and {max}; got {n}."));
            }
            Ok(n)
        };
        match self.kind {
            IntegerChoice(options) => value
                .as_u64()
                .filter(|n| u32::try_from(*n).is_ok_and(|n| options.contains(&n)))
                .map(|_| value.clone())
                .ok_or_else(|| format!("{key} must be one of {options:?}.")),
            Object => {
                if value.is_object() {
                    Ok(value.clone())
                } else {
                    Err(format!("{key} must be an object."))
                }
            }
            NumberArray(len, min, max) => {
                if value.as_array().is_some_and(|a| {
                    a.len() == len
                        && a.iter().all(|v| {
                            v.as_f64()
                                .is_some_and(|v| v.is_finite() && (min..=max).contains(&v))
                        })
                }) {
                    Ok(value.clone())
                } else {
                    Err(format!(
                        "{key} must contain {len} numbers between {min} and {max}."
                    ))
                }
            }
            Number(min, max) => number(min, max).map(|n| json!(n)),
            Integer(min, max) => number(min, max).map(|n| json!(n.round() as i64)),
            Bool => value
                .as_bool()
                .map(Value::Bool)
                .ok_or(format!("{key} must be true or false.")),
            Choice(options) => match value.as_str() {
                Some(choice) if options.contains(&choice) => Ok(value.clone()),
                _ => Err(format!("{key} must be one of {}.", options.join(", "))),
            },
            Color => match value.as_array() {
                Some(rgb)
                    if rgb.len() == 3
                        && rgb.iter().all(|c| c.as_f64().is_some_and(f64::is_finite)) =>
                {
                    Ok(value.clone())
                }
                _ => Err(format!("{key} must be [r, g, b] with finite numbers.")),
            },
            Region => match value.as_array() {
                Some(rect)
                    if rect.len() == 4
                        && rect.iter().all(|v| v.as_u64().is_some())
                        && rect[2].as_u64() > Some(0)
                        && rect[3].as_u64() > Some(0) =>
                {
                    Ok(value.clone())
                }
                _ => Err(format!(
                    "{key} must be [x, y, width, height] in whole pixels, or null."
                )),
            },
            Text => value
                .as_str()
                .map(|_| value.clone())
                .ok_or(format!("{key} must be a string.")),
        }
    }
}

/// Round binary floating-point noise (0.550000011920929 → 0.55) to six
/// significant digits, recursively, for listings.
pub(crate) fn tidy(value: &Value) -> Value {
    match value {
        Value::Number(n) if n.is_f64() => {
            let f = n.as_f64().unwrap_or_default();
            if f == 0. || !f.is_finite() {
                return value.clone();
            }
            let digits = (6 - (f.abs().log10().floor() as i32 + 1)).clamp(0, 15);
            let scale = 10_f64.powi(digits);
            json!((f * scale).round() / scale)
        }
        Value::Array(items) => Value::Array(items.iter().map(tidy).collect()),
        Value::Object(fields) => {
            Value::Object(fields.iter().map(|(k, v)| (k.clone(), tidy(v))).collect())
        }
        other => other.clone(),
    }
}

/// A short stand-in for large stored values such as embedded display
/// tables, so settings listings stay small.
pub(crate) fn summarize(value: &Value) -> Value {
    const LIMIT: usize = 400;
    let size = value.to_string().len();
    if size <= LIMIT {
        return value.clone();
    }
    match value {
        Value::Object(fields) => {
            let mut out: Map<String, Value> = fields
                .iter()
                .filter(|(_, v)| !v.is_object() && !v.is_array() && v.to_string().len() <= 120)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            out.insert(
                "omitted".into(),
                json!(format!("{} KB of data", size / 1024)),
            );
            Value::Object(out)
        }
        Value::String(text) => json!(format!(
            "{}… ({} KB)",
            text.chars().take(80).collect::<String>(),
            size / 1024
        )),
        _ => json!(format!("<{} KB of data>", size / 1024)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_render_setting_keys_have_mcp_controls() {
        // Catch newly added controls that would otherwise require desktop input.
        for source in [
            include_str!("../../render_controls.rs"),
            include_str!("../../panels.rs"),
            include_str!("../../main.rs"),
            include_str!("../../workspace.rs"),
        ] {
            for key in source.split('"').skip(1).step_by(2) {
                if key.starts_with("rust")
                    && key.as_bytes().get(4).is_some_and(u8::is_ascii_uppercase)
                    && key.bytes().all(|c| c.is_ascii_alphanumeric())
                {
                    assert!(
                        find(key).is_some() || crate::plugins::MANAGED_SETTINGS.contains(&key),
                        "{key} needs an MCP setting or dedicated managed-data tool"
                    );
                }
            }
        }
    }

    #[test]
    fn painted_cinema_defaults_match_renderer() {
        let defaults = crate::shader_presets::PaintedCinema::default();
        for (key, expected) in [
            ("rustPaintedCinemaShadows", json!(defaults.shadows)),
            ("rustPaintedCinemaHighlights", json!(defaults.highlights)),
            ("rustPaintedCinemaPigment", json!(defaults.pigment)),
            ("rustPaintedCinemaLayers", json!(defaults.layers)),
        ] {
            assert_eq!(
                tidy(&find(key).unwrap().default_value()),
                tidy(&expected),
                "{key}"
            );
        }
        assert!(
            find("rustPaintedCinemaPass")
                .unwrap()
                .check(&json!(crate::shader_presets::PaintedCinema::LAST_PASS))
                .is_ok()
        );
        assert!(find("rustWorkChunk").unwrap().check(&json!(33)).is_err());
    }

    #[test]
    fn catalogue_keys_are_unique_defaults_parse_and_fit_their_kind() {
        let mut keys: Vec<_> = ENTRIES.iter().map(|e| e.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), ENTRIES.len());
        for entry in ENTRIES {
            assert!(
                serde_json::from_str::<Value>(entry.default).is_ok(),
                "{} default",
                entry.key
            );
            let default = entry.default_value();
            let checked = entry.check(&default).unwrap();
            match default.as_f64() {
                Some(number) => assert_eq!(checked.as_f64(), Some(number), "{}", entry.key),
                None => assert_eq!(checked, default, "{} default fits its kind", entry.key),
            }
            assert!(
                !crate::plugins::MANAGED_SETTINGS.contains(&entry.key),
                "{} is managed",
                entry.key
            );
        }
    }

    #[test]
    fn values_are_checked_against_kind_and_range() {
        let exposure = find("exposure").unwrap();
        assert_eq!(exposure.check(&json!(1.5)).unwrap(), json!(1.5));
        assert!(exposure.check(&json!(40)).is_err());
        assert!(exposure.check(&json!("bright")).is_err());
        assert_eq!(exposure.check(&Value::Null).unwrap(), Value::Null);
        let samples = find("pathTraceSamples").unwrap();
        assert_eq!(samples.check(&json!(63.6)).unwrap(), json!(64));
        let view = find("viewTransform").unwrap();
        assert!(view.check(&json!("aces")).is_ok());
        assert!(view.check(&json!("agx")).is_err());
        let tint = find("sceneEnvironmentTint").unwrap();
        assert!(tint.check(&json!([1, 0.9, 0.8])).is_ok());
        assert!(tint.check(&json!([1, 0.9])).is_err());
        let region = find("rustFinalRegion").unwrap();
        assert!(region.check(&json!([0, 0, 64, 64])).is_ok());
        assert!(region.check(&json!([0, 0, 0, 64])).is_err());
    }

    #[test]
    fn listings_are_tidy() {
        assert_eq!(tidy(&json!(0.550000011920929_f64)), json!(0.55));
        assert_eq!(
            tidy(&json!([4.699999809265137_f64, 1e-6])),
            json!([4.7, 1e-6])
        );
        assert_eq!(tidy(&json!({"a": 3})), json!({"a": 3}));
        let line = find("exposure").unwrap().line(&json!(1.5));
        assert!(
            line.starts_with("exposure = 1.5 — number -16 to 16; default 0."),
            "{line}"
        );
        let line = find("focusDistance").unwrap().line(&Value::Null);
        assert!(line.contains("default scene-dependent"), "{line}");
    }

    #[test]
    fn large_values_are_summarized() {
        let table = json!({"display": "sRGB", "view": "ACES 1.0", "data": "A".repeat(5000)});
        let short = summarize(&table);
        assert_eq!(short["display"], "sRGB");
        assert!(short["data"].is_null());
        assert!(short["omitted"].as_str().unwrap().contains("KB"));
        assert_eq!(summarize(&json!(3)), json!(3));
    }
}
