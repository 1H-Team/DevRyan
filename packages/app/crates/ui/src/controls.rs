//! Controls with the web UI's measures (`packages/ui/src/components/ui/button.tsx`).

use rune::{Cx, El, IntoPressHandler, text};

use crate::theme::Theme;
use crate::type_;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The way on: tinted in the primary colour, and what Return presses.
    Default,
    Outline,
}

/// Focus for a whole window, as the web UI has it: Tab goes through every control and shows a ring.
pub fn focus<S: 'static>(theme: &Theme, cx: &mut Cx<S>) {
    cx.web_focus();
    cx.focus_ring(3.0, 0.0, theme.focus.faded(0.5).into());
}

/// A button named by its words. `key` finds it again: for the test driver and for keyboard focus.
pub fn button<M>(theme: &Theme, key: &'static str, words: &str, kind: Kind, press: impl IntoPressHandler<M>) -> El {
    let primary = |share: f32| {
        if theme.dark {
            theme.primary.faded(share)
        } else {
            theme.primary.over(share, theme.background)
        }
    };
    let (colour, border, fill, hover, down) = match (kind, theme.dark) {
        (Kind::Default, false) => (theme.primary, theme.primary.faded(0.12), primary(0.10), primary(0.16), primary(0.22)),
        (Kind::Default, true) => (theme.primary, theme.primary.faded(0.20), primary(0.16), primary(0.22), primary(0.30)),
        (Kind::Outline, _) => (theme.foreground, theme.border.faded(0.6), theme.elevated, theme.hover, theme.hover),
    };
    let words_shown = text(words).font(type_::label()).color(colour.into()).nowrap();
    let button = rune::row()
        .child(words_shown)
        .key(key)
        .role("button")
        .label(words)
        .fill(fill.into())
        .hover_fill(hover.into())
        .press_fill(down.into())
        .border(1.0, border.into())
        .radius(10.0)
        .h(36.0)
        .px(14.0)
        .center()
        .focusable(true)
        .on_press(press);
    if kind == Kind::Default { button.default_button() } else { button }
}
