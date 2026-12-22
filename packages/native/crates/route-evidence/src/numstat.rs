//! evidence-runtime.js `parseNumstat(raw)`: `git diff --numstat -z` read as the JavaScript reads it. With a NUL in
//! the text, the fields split at NUL, each header matched by `/^(-|\d+)\t(-|\d+)\t(.*)$/s` (a rename's header has
//! an empty path: the two fields after it are the old and new paths); without one, the lines matched by
//! `/^(-|\d+)\t(-|\d+)\t(.+)$/` (no line terminator in the path). `-` counts are `null` and make the file binary.

use devryan_js_layer::js::{JsObject, JsStr, Value};

use crate::plant::{self, Plant};

/// One file of the summary.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub path: Vec<u16>,
    pub old_path: Option<Vec<u16>>,
    pub additions: Option<f64>,
    pub deletions: Option<f64>,
    pub binary: bool,
}

impl Entry {
    /// The entry as the answer writes it: `{ path, oldPath?, changeType?, additions, deletions, binary }`.
    pub fn value(&self) -> JsObject {
        let mut object = JsObject::new();
        object.set("path", Value::String(JsStr::from_units(self.path.clone())));
        if let Some(old) = &self.old_path {
            object.set("oldPath", Value::String(JsStr::from_units(old.clone())));
            object.set("changeType", Value::string("renamed"));
        }
        let count = |value: Option<f64>| value.map_or(Value::Null, Value::Number);
        object.set("additions", count(self.additions));
        object.set("deletions", count(self.deletions));
        object.set("binary", Value::Bool(self.binary));
        object
    }
}

const TAB: u16 = 0x09;
const DASH: u16 = b'-' as u16;

/// `(-|\d+)` at the start of `text`: its length, or None.
fn count_at(text: &[u16]) -> Option<usize> {
    if text.first() == Some(&DASH) {
        return Some(1);
    }
    let digits = text.iter().take_while(|unit| (u16::from(b'0')..=u16::from(b'9')).contains(*unit)).count();
    (digits > 0).then_some(digits)
}

/// `/^(-|\d+)\t(-|\d+)\t(.*)$/` (with `s`, or `.+` without line terminators when `line`): the two counts and the rest.
fn header(text: &[u16], line: bool) -> Option<(&[u16], &[u16], &[u16])> {
    let first = count_at(text)?;
    if text.get(first) != Some(&TAB) {
        return None;
    }
    let rest = &text[first + 1..];
    let second = count_at(rest)?;
    if rest.get(second) != Some(&TAB) {
        return None;
    }
    let path = &rest[second + 1..];
    if line && (path.is_empty() || path.iter().any(|unit| matches!(unit, 0x0a | 0x0d | 0x2028 | 0x2029))) {
        return None;
    }
    Some((&text[..first], &rest[..second], path))
}

/// `match[n] === '-' ? null : Number(match[n])`.
fn count(text: &[u16]) -> Option<f64> {
    if text == [DASH] {
        return None;
    }
    Some(String::from_utf16_lossy(text).parse::<f64>().unwrap_or(f64::NAN))
}

fn entry(additions: &[u16], deletions: &[u16], path: Vec<u16>, old_path: Option<Vec<u16>>) -> Entry {
    let binary = additions == [DASH] || deletions == [DASH];
    Entry {
        path,
        old_path,
        additions: if plant::on(Plant::BinaryCountsZero) && binary {
            Some(0.0)
        } else {
            count(additions)
        },
        deletions: if plant::on(Plant::BinaryCountsZero) && binary {
            Some(0.0)
        } else {
            count(deletions)
        },
        binary,
    }
}

/// `parseNumstat(raw)`.
pub fn parse(raw: &[u16]) -> Vec<Entry> {
    let mut files = Vec::new();
    if raw.contains(&0) {
        let fields: Vec<&[u16]> = raw.split(|unit| *unit == 0).collect();
        let mut index = 0;
        while index < fields.len() {
            let field = fields[index];
            if field.is_empty() {
                index += 1;
                continue;
            }
            let Some((additions, deletions, path)) = header(field, false) else {
                index += 1;
                continue;
            };
            let mut file_path = path.to_vec();
            let mut old_path = None;
            if file_path.is_empty() {
                old_path = fields.get(index + 1).filter(|old| !old.is_empty()).map(|old| old.to_vec());
                file_path = fields.get(index + 2).map(|new| new.to_vec()).unwrap_or_default();
                index += 2;
            }
            index += 1;
            if file_path.is_empty() {
                continue;
            }
            if plant::on(Plant::RenameOldPathDropped) {
                old_path = None;
            }
            files.push(entry(additions, deletions, file_path, old_path));
        }
        return files;
    }
    for line in raw.split(|unit| *unit == 0x0a) {
        if let Some((additions, deletions, path)) = header(line, true) {
            files.push(entry(additions, deletions, path.to_vec(), None));
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn as_the_javascript_reads_it() {
        let files = parse(&u("1\t1\ta.txt\u{0}1\t0\tc.txt\u{0}-\t-\tbin.png\u{0}0\t0\t\u{0}old.txt\u{0}new.txt\u{0}"));
        assert_eq!(files.len(), 4);
        assert_eq!(files[0].path, u("a.txt"));
        assert_eq!(files[2].additions, None);
        assert!(files[2].binary);
        assert_eq!(files[3].old_path, Some(u("old.txt")));
        assert_eq!(files[3].path, u("new.txt"));
        assert_eq!(parse(&u("")), Vec::new());
        // Without NUL: lines, a path without line terminators.
        let lines = parse(&u("2\t3\tx y\n4\t5\t\nbad\n"));
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].additions, Some(2.0));
        // A path may hold tabs and line breaks with -z.
        assert_eq!(parse(&u("1\t1\ta\tb\nc\0"))[0].path, u("a\tb\nc"));
    }
}
