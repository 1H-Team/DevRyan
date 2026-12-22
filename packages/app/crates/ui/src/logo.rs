//! The mark of the loading screen, from the web UI's own file.

use std::sync::OnceLock;

use rune::{El, OwnedIcon, icon};

use crate::theme::Theme;

const FILE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../ui/src/assets/DevRyanLoad.svg"));
/// `RuntimeLoadingScreen.tsx`: 169 px wide, 42 % of a narrow window.
const WIDTH: f32 = 169.0;

/// The file's drawing as an icon that takes its element's colour: the file's style sheet, which icons
/// do not read, becomes attributes (the same ones `RuntimeLoadingScreen.tsx` sets).
fn drawing(file: &str) -> Option<String> {
    let path = |class: &str| {
        file.split_once(&format!("<path class=\"{class}\" d=\""))?
            .1
            .split_once('"')
            .map(|(path, _)| path)
    };
    let view = file.split_once("viewBox=\"")?.1.split_once('"')?.0;
    let (clip, stroke) = (path("cls-1")?, path("cls-2")?);
    Some(format!(
        r##"<svg viewBox="{view}"><defs><clipPath id="clippath"><path d="{clip}"/></clipPath></defs><g clip-path="url(#clippath)"><path d="{stroke}" fill="none" stroke="currentColor" stroke-width="50" stroke-linecap="round" stroke-linejoin="round"/></g></svg>"##
    ))
}

pub fn mark(theme: &Theme, window_width: f32) -> El {
    static MARK: OnceLock<OwnedIcon> = OnceLock::new();
    let mark = MARK.get_or_init(|| OwnedIcon::svg("devryan-mark", drawing(FILE).unwrap_or_default()));
    icon(mark.clone(), WIDTH.min(window_width * 0.42)).color(theme.foreground.into()).a11y_hidden()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_file_holds_the_drawing() {
        let drawing = super::drawing(super::FILE).unwrap();
        assert!(drawing.starts_with(r#"<svg viewBox="0 0 593.11 516.12">"#) && drawing.matches(" d=\"M").count() == 2);
    }
}
