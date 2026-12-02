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
    Maximize,
    Minimize,
    Animation,
    Repeat,
    RepeatOnce,
    PingPong,
    ZoomIn,
    ZoomOut,
    FitWidth,
    Retopology,
    UvUnwrap,
    Mcp,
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
            Self::Maximize => "\u{eaea}",
            Self::Minimize => "\u{eaf1}",
            Self::Animation => "\u{eafa}",
            Self::Repeat => "\u{eb72}",
            Self::RepeatOnce => "\u{eb71}",
            Self::PingPong => "\u{eb31}",
            Self::ZoomIn => "\u{eb56}",
            Self::ZoomOut => "\u{eb57}",
            Self::FitWidth => "\u{eb59}",
            Self::Retopology => "\u{efc9}",
            Self::UvUnwrap => "\u{f61c}",
            Self::Mcp => "\u{f00a}",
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

    /// Paint the glyph centered on `center`, for custom-drawn controls.
    pub(crate) fn paint(
        self,
        painter: &egui::Painter,
        center: egui::Pos2,
        size: f32,
        tint: Color32,
    ) {
        painter.text(
            center,
            egui::Align2::CENTER_CENTER,
            self.glyph(),
            FontId::new(size, FontFamily::Name(FONT.into())),
            tint,
        );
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
