//! Scene-wide surface shading presets shared by the render backends.
use crate::document::{V3, add, dot, unit};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
#[derive(serde::Serialize, serde::Deserialize)]
pub enum ShaderPreset {
    #[default]
    OpenPbr = 0,
    Toon = 1,
    Anime = 2,
    InkedComic = 3,
    SoftCartoon = 4,
    OilPaint = 5,
    Watercolor = 6,
    Gouache = 7,
    SoftPastel = 8,
    PaintedCinema = 9,
}

impl ShaderPreset {
    pub const CARTOON: [Self; 4] = [Self::Toon, Self::Anime, Self::InkedComic, Self::SoftCartoon];
    pub const PAINTERLY: [Self; 5] = [
        Self::OilPaint,
        Self::Watercolor,
        Self::Gouache,
        Self::SoftPastel,
        Self::PaintedCinema,
    ];

    pub fn from_setting(value: &serde_json::Value) -> Self {
        [Self::OpenPbr]
            .into_iter()
            .chain(Self::CARTOON)
            .chain(Self::PAINTERLY)
            .find(|preset| value.as_str() == Some(preset.id()))
            .unwrap_or_default()
    }

    // Ramp channels are ambient multiplier, lower and upper cosine thresholds,
    // and middle-band intensity. A negative middle value selects a continuous ramp.
    fn definition(self) -> (&'static str, &'static str, [f32; 4]) {
        match self {
            Self::OpenPbr => ("open_pbr", "OpenPBR", [0.; 4]),
            Self::Toon => ("toon", "Toon", [0.22, 0.18, 0.60, 0.45]),
            Self::Anime => ("anime", "Anime Cel", [0.18, 0.37, 0.54, 0.26]),
            Self::InkedComic => ("inked_comic", "Inked Comic", [0.16, 0.13, 0.68, 0.48]),
            Self::SoftCartoon => ("soft_cartoon", "Soft Cartoon", [0.33, 0.02, 0.86, -1.]),
            Self::OilPaint => ("oil_paint", "Oil Paint", [0.26, 0.04, 0.91, -1.]),
            Self::Watercolor => ("watercolor", "Watercolor", [0.58, 0., 0.93, -1.]),
            Self::Gouache => ("gouache", "Gouache", [0.40, 0.13, 0.70, 0.56]),
            Self::SoftPastel => ("soft_pastel", "Soft Pastel", [0.48, 0., 0.95, -1.]),
            Self::PaintedCinema => ("painted_cinema", "Painted Cinema", [0.42, 0.06, 0.82, -1.]),
        }
    }

    pub fn id(self) -> &'static str {
        self.definition().0
    }

    pub fn label(self) -> &'static str {
        self.definition().1
    }

    pub fn ramp(self) -> [f32; 4] {
        self.definition().2
    }

    pub fn diffuse(self, cosine: f32) -> f32 {
        let [_, lower, upper, middle] = self.ramp();
        if self == Self::OpenPbr {
            cosine.max(0.)
        } else if middle < 0. {
            smoothstep(lower, upper, cosine)
        } else if cosine >= upper {
            1.
        } else if cosine >= lower {
            middle
        } else {
            0.
        }
    }

    // Palette response in linear light. The geometry-aware art finish is
    // applied after accumulation. Keep the equations in sync with trace.wgsl.
    pub fn finish(self, base: V3, light: V3, facing: f32) -> V3 {
        let color = std::array::from_fn(|i| base[i] * light[i]);
        match self {
            Self::Anime => {
                let luma = dot(light, [0.2126, 0.7152, 0.0722]);
                let rim = (1. - smoothstep(0.08, 0.23, facing)) * luma * 0.16;
                let shade = 1. - smoothstep(0.08, 0.45, luma);
                [
                    color[0] * (1. - 0.24 * shade) + rim * 0.70,
                    color[1] * (1. - 0.14 * shade) + rim * 0.85,
                    color[2] * (1. + 0.31 * shade) + rim,
                ]
            }
            Self::SoftCartoon => soften(color, light, [0.74, 0.61, 0.73], 0.09),
            Self::Watercolor => soften(color, light, [0.91, 0.87, 0.82], 0.06),
            Self::Gouache => soften(color, light, [0.81, 0.79, 0.73], 0.05),
            Self::SoftPastel => soften(color, light, [0.82, 0.77, 0.72], 0.12),
            Self::OpenPbr
            | Self::Toon
            | Self::InkedComic
            | Self::OilPaint
            | Self::PaintedCinema => color,
        }
    }
}

fn soften(color: V3, light: V3, paper: V3, amount: f32) -> V3 {
    std::array::from_fn(|i| color[i] + (paper[i] * light[i] - color[i]) * amount)
}

fn smoothstep(low: f32, high: f32, x: f32) -> f32 {
    let t = ((x - low) / (high - low)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

pub const PAINT_SPECULAR_MASK: &str = "beaver_paint_specular_mask";
pub const PAINT_RIM_MASK: &str = "beaver_paint_rim_mask";

pub const PAINT_MATERIAL_CONTROLS: [(&str, &str, f32); 3] = [
    ("beaverPaintResponse", "Paint response", 1.),
    ("beaverPaintSpecular", "Specular accent", 0.5),
    ("beaverPaintRim", "Rim accent", 0.35),
];

pub fn paint_material(material: &serde_json::Value) -> V3 {
    PAINT_MATERIAL_CONTROLS.map(|(key, _, default)| {
        material[key]
            .as_f64()
            .map_or(default, |value| value.clamp(0., 1.) as f32)
    })
}

// Returns specular and rim weights for a visible studio light.
pub fn paint_accents(normal: V3, eye: V3, wi: V3, roughness: f32) -> [f32; 2] {
    let cosine = dot(normal, wi).max(0.);
    let half = unit(add(eye, wi));
    let specular = dot(normal, half).max(0.).powf(6. + 64. * (1. - roughness)) * cosine;
    let rim = (1. - smoothstep(0.08, 0.45, dot(normal, eye))) * cosine;
    [specular, rim]
}

/// Palette and surface pigment settings for Painted Cinema.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct PaintedCinema {
    pub shadows: V3,
    pub highlights: V3,
    pub pigment: f32,
    pub layers: [f32; 8],
    /// 0 is the composite, 1–8 isolate a contribution, 9 is base color.
    pub pass: u32,
    pub retain_linear: bool,
}

impl Default for PaintedCinema {
    fn default() -> Self {
        Self {
            shadows: [0.68, 0.77, 1.0],
            highlights: [1.0, 0.91, 0.76],
            pigment: 0.35,
            layers: [1.; 8],
            pass: 0,
            retain_linear: false,
        }
    }
}

impl PaintedCinema {
    pub const LAYERS: [&'static str; 8] = [
        "Key diffuse",
        "Fill diffuse",
        "Rim light",
        "Ambient diffuse",
        "Mesh-light diffuse",
        "Specular accents",
        "Emission",
        "Other transport",
    ];
    pub const BASE_COLOR: u32 = 9;
    pub const SHADOW: u32 = 10;
    pub const REFLECTION: u32 = 11;
    pub const LAST_PASS: u32 = Self::REFLECTION;

    pub fn pass_label(pass: u32) -> &'static str {
        match pass {
            0 => "Composite",
            Self::BASE_COLOR => "Material base color",
            Self::SHADOW => "Shadow loss",
            Self::REFLECTION => "Glossy reflection",
            _ => Self::LAYERS[pass as usize - 1],
        }
    }

    pub fn requires_cpu(self) -> bool {
        matches!(self.pass, Self::SHADOW | Self::REFLECTION)
    }
    pub const EMISSION: usize = 6;
    pub const OTHER: usize = 7;

    pub fn weights(self) -> [f32; 8] {
        if self.pass == 0 {
            self.layers
        } else {
            std::array::from_fn(|i| f32::from(self.pass == i as u32 + 1))
        }
    }

    pub fn mix_layers(self, layers: [V3; 8]) -> V3 {
        layers
            .into_iter()
            .zip(self.weights())
            .fold([0.; 3], |sum, (layer, weight)| {
                add(sum, layer.map(|channel| channel * weight))
            })
    }

    // Keep this response in sync with painted_pigment in trace.wgsl.
    pub fn pigment_color(self, base: V3, light: V3, [u, v]: [f32; 2], response: f32) -> V3 {
        let value = dot(light, [0.2126, 0.7152, 0.0722]);
        let lit = smoothstep(0.08, 0.85, value);
        let flow = (u * 28. + v * 17.).sin();
        let wash = (u * 51. - v * 31. + flow).sin();
        let stroke = (v * 143. + u * 39. + 2.5 * flow).sin();
        let density = 1. + response * self.pigment * (0.18 * wash + 0.09 * stroke);
        std::array::from_fn(|i| {
            let tint = self.shadows[i] + (self.highlights[i] - self.shadows[i]) * lit;
            base[i] * (1. + response * (tint - 1.)) * density
        })
    }
}
