//! Type: the web UI's sans font files and its sizes.

use std::sync::OnceLock;

use rune::TextStyle;

macro_rules! font {
    ($weight:literal) => {
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../ui/node_modules/@fontsource/ibm-plex-sans/files/ibm-plex-sans-latin-",
            $weight,
            "-normal.woff2"
        ))
    };
}

/// The files the web UI loads for its default sans font (`bun install` puts them there; OFL 1.1).
pub const FONTS: &[&[u8]] = &[font!("400"), font!("500"), font!("600")];
/// What the web UI falls back to for text outside those files, too.
pub const FAMILIES: (&str, &str) = ("IBM Plex Sans, -apple-system, sans-serif", "ui-monospace");

const TYPOGRAPHY: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../ui/src/lib/typography.ts"));
/// A rem on the desktop.
const REM: f32 = 16.0;

/// `SEMANTIC_TYPOGRAPHY`'s size for `name`, in points.
fn size(name: &str) -> Option<f32> {
    let table = TYPOGRAPHY.split_once("SEMANTIC_TYPOGRAPHY = {")?.1.split_once('}')?.0;
    let line = table.lines().find_map(|line| line.trim().strip_prefix(name)?.strip_prefix(": '"))?;
    Some(line.split_once("rem'")?.0.parse::<f32>().ok()? * REM)
}

fn ui_label() -> f32 {
    static SIZE: OnceLock<f32> = OnceLock::new();
    // The file is compiled in and `the_sizes_are_the_web_uis` reads it: the fallback never shows in a built app.
    *SIZE.get_or_init(|| size("uiLabel").unwrap_or(14.0))
}

/// A line of a list (`typography-ui-label`, normal).
pub fn line() -> TextStyle {
    TextStyle::new(ui_label(), 400.0).lh(20.0)
}

/// A project's name in the sidebar (`sortableItems.tsx`: 1.08 of a line).
pub fn project() -> TextStyle {
    TextStyle::new(ui_label() * 1.08, 400.0).lh(22.0)
}

/// Buttons (`uiLabel`, medium, tracked by 0.01 em as `button.tsx` has it).
pub fn label() -> TextStyle {
    TextStyle::new(ui_label(), 500.0).lh(20.0).tracking(ui_label() * 0.01)
}

/// A recovery screen's title and its text (`packages/electron/startup-splash.mjs`, the page these screens replace).
pub const TITLE: TextStyle = TextStyle::new(16.0, 600.0).lh(22.0);
pub const BODY: TextStyle = TextStyle::new(13.0, 400.0).lh(18.0);
/// What is typed into a field (`input.tsx`: `typography-ui-label`).
pub const FIELD: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sizes_are_the_web_uis() {
        assert_eq!(size("uiLabel"), Some(14.0));
        assert_eq!(size("uiHeader"), Some(15.0));
        assert_eq!(size("ui"), None);
    }

    #[test]
    fn the_fonts_are_whole() {
        assert!(FONTS.iter().all(|font| font.starts_with(b"wOF2") && font.len() > 10_000));
    }
}
