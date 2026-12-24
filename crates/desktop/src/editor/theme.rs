//! Editor colors and shared view types.

use iced::advanced::graphics::text::cosmic_text::Color as CosmicColor;
use iced::{Color, Font, color};

pub use app::{NoteWidthMode, ViewMode};

#[derive(Debug, Clone)]
pub enum ImageState {
    Loading,
    Ready {
        handle: iced::widget::image::Handle,
        width: u32,
        height: u32,
    },
    Unavailable {
        message: String,
    },
}

/// Theme for the document surface.
#[derive(Debug, Clone, PartialEq)]
pub struct EditorTheme {
    pub background: Color,
    pub surface: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub primary: Color,
    pub tint: Color,
    pub hover: Color,
    pub success: Color,
    pub link: Color,
    pub selection: Color,
    pub code_bg: Color,
    pub inline_code_bg: Color,
    pub panel_bg: Color,
    pub border: Color,
    pub quote_bar: Color,
    pub checkbox_border: Color,
    pub checkbox_fill: Color,
    pub error: Color,
    pub warning: Color,
    pub body_size: f32,
    pub code_size: f32,
    pub ui_font: Font,
    pub mono_font: Font,
}

impl EditorTheme {
    pub fn light() -> Self {
        Self {
            background: color!(0xffffff),
            surface: color!(0xffffff),
            text: color!(0x22243a),
            muted: color!(0x62697f),
            accent: color!(0x5142be),
            primary: color!(0x5948ce),
            tint: color!(0xe6e4ff),
            hover: color!(0xe9ebf4),
            success: color!(0x187458),
            link: color!(0x5241c7),
            selection: Color::from_rgba8(97, 82, 223, 0.22),
            code_bg: color!(0xf6f7fb),
            inline_code_bg: color!(0xeeeef8),
            panel_bg: color!(0xf5f6fb),
            border: color!(0xdfe2ee),
            quote_bar: color!(0xa59af1),
            checkbox_border: color!(0x838ba5),
            checkbox_fill: color!(0x5948ce),
            error: color!(0xbc334a),
            warning: color!(0x965600),
            body_size: 16.0,
            code_size: 14.0,
            ui_font: Font::default(),
            mono_font: Font::MONOSPACE,
        }
    }

    pub fn dark() -> Self {
        Self {
            background: color!(0x1b1d28),
            surface: color!(0x232533),
            text: color!(0xe8eaf5),
            muted: color!(0xa5acc5),
            accent: color!(0xbab1ff),
            primary: color!(0x6353d3),
            tint: color!(0x353156),
            hover: color!(0x2a2d3e),
            success: color!(0x7adab7),
            link: color!(0xb5abff),
            selection: Color::from_rgba8(151, 139, 255, 0.32),
            code_bg: color!(0x222532),
            inline_code_bg: color!(0x303346),
            panel_bg: color!(0x151721),
            border: color!(0x343749),
            quote_bar: color!(0x8879df),
            checkbox_border: color!(0x858ea8),
            checkbox_fill: color!(0x6755d4),
            error: color!(0xff90a1),
            warning: color!(0xf4be66),
            body_size: 16.0,
            code_size: 14.0,
            ui_font: Font::default(),
            mono_font: Font::MONOSPACE,
        }
    }

    pub fn for_theme(theme: &iced::Theme) -> Self {
        let bg = theme.palette().background;
        if bg.r + bg.g + bg.b > 1.8 {
            Self::light()
        } else {
            Self::dark()
        }
    }

    pub fn color_hash(&self) -> u64 {
        let mut h = 0xcbf29ce484222325u64;
        let mut mix = |c: Color, size: f32| {
            let [r, g, b, a] = c.into_rgba8();
            for byte in [r, g, b, a, (size * 10.0) as u8, ((size * 100.0) as u32 >> 8) as u8] {
                h ^= byte as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
        };
        mix(self.background, self.body_size);
        mix(self.text, self.body_size);
        mix(self.muted, self.body_size);
        mix(self.accent, self.body_size);
        mix(self.link, self.body_size);
        mix(self.selection, self.body_size);
        mix(self.code_bg, self.code_size);
        mix(self.inline_code_bg, self.code_size);
        mix(self.panel_bg, self.code_size);
        mix(self.border, self.code_size);
        mix(self.quote_bar, self.code_size);
        mix(self.checkbox_border, self.code_size);
        mix(self.checkbox_fill, self.code_size);
        mix(self.error, self.code_size);
        h
    }
}

pub fn to_cosmic_color(color: Color) -> CosmicColor {
    let [r, g, b, a] = color.into_rgba8();
    CosmicColor::rgba(r, g, b, a)
}
