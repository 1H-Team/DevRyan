//! Text from `ssh` or from a remote, before anybody sees it: one line, bounded, nothing that is not shown.

/// Characters a screen does not show, or that change how the others are shown.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
            | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// `text` as one line of at most `most` characters.
pub fn plain(text: &str, most: usize) -> String {
    let mut line = String::new();
    let mut length = 0;
    for c in text.chars() {
        let c = if c.is_whitespace() { ' ' } else { c };
        if hidden(c) || (c == ' ' && (line.is_empty() || line.ends_with(' '))) {
            continue;
        }
        if length == most {
            line.push('…');
            break;
        }
        line.push(c);
        length += 1;
    }
    line.truncate(line.trim_end().len());
    line
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn a_line_shows_what_it_holds() {
        assert_eq!(plain("  a\r\n\tb \u{1b}[31mred\u{7}\u{202e}x\u{200b}y\0 ", 50), "a b [31mredxy");
        assert_eq!(plain(&"é".repeat(9), 4), "éééé…");
        assert_eq!(plain("abcd", 4), "abcd");
        assert_eq!(plain("\n\u{85}", 4), "");
    }
}
