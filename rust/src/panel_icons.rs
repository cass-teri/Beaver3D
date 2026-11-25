use eframe::egui::{self, Color32, FontFamily, FontId, RichText, TextStyle, WidgetText};

const FONT: &str = "tabler-icons";

#[derive(Clone, Copy)]
pub(crate) enum Icon {
    Asset,
    Scene,
    Project,
    Camera,
    Lighting,
    Material,
    Output,
    Presets,
    Menu,
    Frame,
}

impl Icon {
    fn glyph(self) -> &'static str {
        // Tabler Icons v3.53.0 outline font; see assets/README.md.
        match self {
            Self::Asset => "\u{ea45}",
            Self::Scene => "\u{f2c9}",
            Self::Project => "\u{faf7}",
            Self::Camera => "\u{ea54}",
            Self::Lighting => "\u{ea51}",
            Self::Material => "\u{eb01}",
            Self::Output => "\u{eb62}",
            Self::Presets => "\u{ea03}",
            Self::Menu => "\u{ec42}",
            Self::Frame => "\u{ebd3}",
        }
    }

    fn font() -> FontId {
        FontId::new(15., FontFamily::Name(FONT.into()))
    }

    pub(crate) fn label(self, ui: &egui::Ui, label: &str, tint: Color32) -> WidgetText {
        use egui::text::{LayoutJob, TextFormat};

        let mut text = LayoutJob::default();
        text.append(self.glyph(), 0., TextFormat::simple(Self::font(), tint));
        text.append(
            label,
            6.,
            TextFormat::simple(TextStyle::Button.resolve(ui.style()), Color32::PLACEHOLDER),
        );
        text.into()
    }

    pub(crate) fn symbol(self) -> RichText {
        RichText::new(self.glyph()).font(Self::font())
    }
}

pub(crate) fn install(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        FONT.into(),
        egui::FontData::from_static(include_bytes!("../assets/tabler-icons.ttf")).into(),
    );
    fonts
        .families
        .insert(FontFamily::Name(FONT.into()), vec![FONT.into()]);
    ctx.set_fonts(fonts);
}
