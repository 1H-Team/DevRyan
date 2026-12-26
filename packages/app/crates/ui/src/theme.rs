//! The default theme's colours, read from the theme files the web UI is built with.

use std::sync::OnceLock;

use rune::Color;
use serde_json::Value;

const LIGHT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../ui/src/lib/theme/themes/devryan-default-light.json"
));
const DARK: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../ui/src/lib/theme/themes/devryan-default-dark.json"
));

/// A theme file's colour, kept in sRGB bytes: CSS's `color-mix(in srgb, …)` mixes those.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tone([u8; 4]);

impl Tone {
    /// `#RRGGBB` or `#RRGGBBAA`.
    fn read(text: &str) -> Option<Self> {
        let digits = text.strip_prefix('#').filter(|digits| digits.bytes().all(|byte| byte.is_ascii_hexdigit()))?;
        let value = u32::from_str_radix(digits, 16).ok()?;
        match digits.len() {
            6 => Some(Self((value << 8 | 0xff).to_be_bytes())),
            8 => Some(Self(value.to_be_bytes())),
            _ => None,
        }
    }
    /// `color-mix(in srgb, self share, on)`, both opaque.
    pub fn over(self, share: f32, on: Tone) -> Self {
        let mix = |index: usize| (f32::from(self.0[index]) * share + f32::from(on.0[index]) * (1.0 - share)).round() as u8;
        Self([mix(0), mix(1), mix(2), 0xff])
    }
    /// `color-mix(in srgb, self share, transparent)`.
    pub fn faded(self, share: f32) -> Self {
        let [red, green, blue, alpha] = self.0;
        Self([red, green, blue, (f32::from(alpha) * share).round() as u8])
    }
}

impl From<Tone> for Color {
    fn from(Tone([red, green, blue, alpha]): Tone) -> Self {
        Color::srgba_u8(red, green, blue, alpha)
    }
}

#[derive(Debug)]
pub struct Theme {
    pub dark: bool,
    pub background: Tone,
    pub foreground: Tone,
    pub muted: Tone,
    pub elevated: Tone,
    pub border: Tone,
    pub hover: Tone,
    pub primary: Tone,
    pub on_primary: Tone,
    /// Behind a list at the side of a window.
    pub sidebar: Tone,
    pub info: Tone,
    pub warning: Tone,
    pub success: Tone,
    pub error: Tone,
    pub focus: Tone,
}

impl Theme {
    /// The default theme for the system's appearance.
    pub fn of(dark: bool) -> &'static Theme {
        static THEMES: OnceLock<[Theme; 2]> = OnceLock::new();
        // The files are compiled in and `every_colour_is_there` reads both: this cannot fail in a built app.
        let themes = THEMES.get_or_init(|| [LIGHT, DARK].map(|file| Self::read(file).unwrap_or_else(|missing| panic!("the theme file has no {missing}"))));
        &themes[usize::from(dark)]
    }

    fn read(file: &str) -> Result<Self, String> {
        let file: Value = serde_json::from_str(file).map_err(|error| error.to_string())?;
        let tone = |path: &str| file.pointer(path).and_then(Value::as_str).and_then(Tone::read).ok_or_else(|| path.to_owned());
        Ok(Self {
            dark: file.pointer("/metadata/variant").and_then(Value::as_str) == Some("dark"),
            background: tone("/colors/surface/background")?,
            foreground: tone("/colors/surface/foreground")?,
            muted: tone("/colors/surface/mutedForeground")?,
            elevated: tone("/colors/surface/elevated")?,
            border: tone("/colors/interactive/border")?,
            hover: tone("/colors/interactive/hover")?,
            primary: tone("/colors/primary/base")?,
            on_primary: tone("/colors/primary/foreground")?,
            sidebar: tone("/colors/surface/muted")?,
            info: tone("/colors/status/info")?,
            warning: tone("/colors/status/warning")?,
            success: tone("/colors/status/success")?,
            error: tone("/colors/status/error")?,
            focus: tone("/colors/interactive/focus")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_colour_is_there() {
        assert!(!Theme::of(false).dark && Theme::of(true).dark);
        assert_ne!(Theme::of(false).background, Theme::of(true).background);
    }

    #[test]
    fn colours_mix_as_css_does() {
        let blue = Tone::read("#0072C3").unwrap();
        assert_eq!(blue.over(0.1, Tone::read("#FFFFFF").unwrap()), Tone::read("#E6F1F9").unwrap());
        assert_eq!(Tone::read("#33B1FF").unwrap().faded(0.2), Tone::read("#33B1FF33").unwrap());
        assert_eq!(Tone::read("blue"), None);
    }
}
