//! The group's route (registerSettingsUtilityRoutes in packages/web/server/lib/opencode/core-routes.js) as
//! Express 5's router dispatches it (case-insensitive, an optional trailing slash, the query ignored, HEAD
//! answered by GET), over the theme runtime (lib/opencode/theme-runtime.js) the server composes:
//!
//! - the folder is `path.join(DEVRYAN_USER_CONFIG_ROOT, 'themes')`, the root decided once at the start
//!   (application.js: no runtime bundle binding, so `resolveDevRyanDataRoot({ env: {} })`): `<HOME>/.config/
//!   openchamber` while that legacy folder holds the data (a real folder, or a link whose real path is not the
//!   DevRyan root's), else `<HOME>/.config/devryan` (HOME from the environment, as `os.homedir()` reads it);
//! - `readdir(folder, { withFileTypes: true })`: libuv's scandir, the names sorted by their bytes; any failure
//!   (missing, not a folder, unreadable) answers no themes;
//! - each entry that is a regular file by its directory entry (a link is not) and whose name ends with `.json`
//!   in any letter case: `stat` (a regular file of 512 KiB or less), `readFile(…, 'utf8')`, `JSON.parse`,
//!   `normalizeThemeJson`; a failure of any of them skips the file, as does a theme whose trimmed id an earlier
//!   one had;
//! - `res.json({ themes })`.
//!
//! JSON is devryan-route-common's `value` (V8's parse and stringify on bytes: key order, repeated keys,
//! `__proto__`, numbers, WTF-8 strings), so a theme is answered as JSON.stringify writes the object the runtime
//! made: the parsed theme with its metadata redefined in place (id and name trimmed, description, version,
//! variant, tags). A file is parsed and written in one pass (`value::transcode`), and only `metadata` and
//! `colors` are parsed again as values (`theme_text`), so a deep or large member costs no tree (BH14's measure). The runtime's warnings (console.warn) are not written: no row reads the host's output.

use devryan_config_text::js;
use devryan_route_common::answer::{self, page};
use devryan_route_common::body::{self, Body, JsonReader};
use devryan_route_common::fsjs;
use devryan_route_common::http::{Response, pathname};
use devryan_route_common::json::Thrown;
use devryan_route_common::order::Ticket;
use devryan_route_common::server::{Exchange, Group};
use devryan_route_common::value::{self, Obj, V};

use crate::plant::{self, Plant};

const ROUTE: &str = "/api/config/themes";
/// MAX_THEME_JSON_BYTES.
const MAX_THEME_JSON_BYTES: u64 = 512 * 1024;

/// The 43 colors `normalizeThemeJson` requires, as (group, field); `syntax` groups are `base` and `highlights`.
const REQUIRED: &[(&str, &str)] = &[
    ("primary", "base"),
    ("primary", "foreground"),
    ("surface", "background"),
    ("surface", "foreground"),
    ("surface", "muted"),
    ("surface", "mutedForeground"),
    ("surface", "elevated"),
    ("surface", "elevatedForeground"),
    ("surface", "subtle"),
    ("interactive", "border"),
    ("interactive", "selection"),
    ("interactive", "selectionForeground"),
    ("interactive", "focusRing"),
    ("interactive", "hover"),
    ("status", "error"),
    ("status", "errorForeground"),
    ("status", "errorBackground"),
    ("status", "errorBorder"),
    ("status", "warning"),
    ("status", "warningForeground"),
    ("status", "warningBackground"),
    ("status", "warningBorder"),
    ("status", "success"),
    ("status", "successForeground"),
    ("status", "successBackground"),
    ("status", "successBorder"),
    ("status", "info"),
    ("status", "infoForeground"),
    ("status", "infoBackground"),
    ("status", "infoBorder"),
    ("base", "background"),
    ("base", "foreground"),
    ("base", "keyword"),
    ("base", "string"),
    ("base", "number"),
    ("base", "function"),
    ("base", "variable"),
    ("base", "type"),
    ("base", "comment"),
    ("base", "operator"),
    ("highlights", "diffAdded"),
    ("highlights", "diffRemoved"),
    ("highlights", "lineNumber"),
];

/// The route reads nothing of its request; a body a shared parser takes (a path spelled outside `/api`, which
/// gets the 50 MB limit) is only checked, as the parser checks it before the route runs.
#[derive(Debug)]
pub struct Unread;

impl JsonReader for Unread {
    type Value = ();
    fn utf8(bytes: &[u8]) -> Result<(), Thrown> {
        value::parse_limited(bytes, false, Some(0)).map(|_| ()).map_err(|_| Thrown)
    }
    fn units(text: &[u16]) -> Result<(), Thrown> {
        value::from_units(text, Some(0)).map(|_| ()).map_err(|_| Thrown)
    }
    fn empty() {}
}

/// `^\/api\/config\/themes\/?$`, case-insensitively.
pub fn is_route(path: &str) -> bool {
    let path = path.strip_suffix('/').unwrap_or(path);
    if plant::on(Plant::CaseSensitiveRoute) {
        return path == ROUTE;
    }
    path.len() == ROUTE.len() && path.eq_ignore_ascii_case(ROUTE)
}

// ------------------------------------------------------------------ the config root

/// `fs.realpathSync(target)`, or None.
fn real(target: &str) -> Option<std::path::PathBuf> {
    std::fs::canonicalize(target).ok()
}

/// `resolveDevRyanDataRoot({ env: {} })` for `home`: `<home>/.config/openchamber` while it holds the data (a real
/// folder, or a link that resolves somewhere other than the DevRyan root), else `<home>/.config/devryan`.
pub fn config_root(home: &str) -> String {
    let config = fsjs::join(home, ".config");
    let root = fsjs::join(&config, "devryan");
    let legacy = fsjs::join(&config, "openchamber");
    if plant::on(Plant::LegacyIgnored) {
        return root;
    }
    let in_place = match std::fs::symlink_metadata(&legacy) {
        Err(_) => false,
        Ok(stat) if stat.is_dir() => true,
        Ok(stat) if !stat.file_type().is_symlink() => false,
        Ok(_) => match real(&legacy) {
            None => plant::on(Plant::LegacyDanglingTaken),
            Some(target) => Some(target) != real(&root),
        },
    };
    if in_place { legacy } else { root }
}

// ------------------------------------------------------------------ JavaScript strings (WTF-8)

/// The code point at `at` of well-formed WTF-8 and its length.
fn point_at(text: &[u8], at: usize) -> (u32, usize) {
    let first = text[at];
    let (length, initial) = match first {
        0x00..=0x7f => return (u32::from(first), 1),
        0xc0..=0xdf => (2, u32::from(first & 0x1f)),
        0xe0..=0xef => (3, u32::from(first & 0x0f)),
        _ => (4, u32::from(first & 0x07)),
    };
    let mut point = initial;
    for byte in text.iter().skip(at + 1).take(length - 1) {
        point = (point << 6) | u32::from(byte & 0x3f);
    }
    (point, length)
}

/// Whether a code point is one `String.prototype.trim` removes.
fn is_space(point: u32) -> bool {
    if plant::on(Plant::TrimAsciiOnly) {
        return matches!(point, 0x09..=0x0d | 0x20);
    }
    u16::try_from(point).is_ok_and(js::is_space)
}

/// `text.trim()` of a WTF-8 string.
pub fn trim(text: &[u8]) -> &[u8] {
    let mut start = 0;
    while start < text.len() {
        let (point, length) = point_at(text, start);
        if !is_space(point) {
            break;
        }
        start += length;
    }
    let mut end = text.len();
    while end > start {
        let mut at = end - 1;
        while at > start && text[at] & 0xc0 == 0x80 {
            at -= 1;
        }
        if !is_space(point_at(text, at).0) {
            break;
        }
        end = at;
    }
    &text[start..end]
}

/// `isNonEmptyString(value)`: a string with a character `trim` keeps.
fn non_empty_string(value: Option<&V>) -> bool {
    matches!(value, Some(V::Str(text)) if !trim(text).is_empty())
}

// ------------------------------------------------------------------ normalizeThemeJson

/// `value.field` of an object value, as the runtime reads it (no other value has a property the theme names).
fn field<'a>(value: Option<&'a V>, key: &str) -> Option<&'a V> {
    match value {
        Some(V::Obj(object)) => object.get(key.as_bytes()),
        _ => None,
    }
}

/// `normalizeThemeJson(raw)`: the theme to answer (its metadata redefined in place) and its id, or None.
pub fn normalize(mut raw: V) -> Option<(V, Vec<u8>)> {
    // `!raw || typeof raw !== 'object'`, then `raw.metadata` and `raw.colors` objects: an array has neither.
    let V::Obj(theme) = &mut raw else { return None };
    let metadata = theme.get(b"metadata");
    let colors = theme.get(b"colors");
    if !matches!(metadata, Some(V::Obj(_))) || !matches!(colors, Some(V::Obj(_))) {
        return None;
    }
    let variant_ok = match field(metadata, "variant") {
        Some(V::Str(variant)) if plant::on(Plant::VariantAnyCase) => variant.eq_ignore_ascii_case(b"light") || variant.eq_ignore_ascii_case(b"dark"),
        Some(V::Str(variant)) => variant == b"light" || variant == b"dark",
        _ => false,
    };
    if !non_empty_string(field(metadata, "id")) || !non_empty_string(field(metadata, "name")) || !variant_ok {
        return None;
    }
    let syntax = field(colors, "syntax");
    for (group, key) in REQUIRED {
        if plant::on(Plant::LineNumberOptional) && *key == "lineNumber" {
            continue;
        }
        let owner = match *group {
            "base" | "highlights" => field(syntax, group),
            _ => field(colors, group),
        };
        let color = field(owner, key);
        let valid = if plant::on(Plant::BlankColorAccepted) {
            matches!(color, Some(V::Str(_)))
        } else {
            non_empty_string(color)
        };
        if !valid {
            return None;
        }
    }

    let Some(V::Obj(metadata)) = theme.get_mut(b"metadata") else { return None };
    let id = trimmed(metadata.get(b"id"), Plant::IdUntrimmed);
    // The id as the file gives it (the duplicate plant compares it untrimmed).
    let raw_id = match metadata.get(b"id") {
        Some(V::Str(text)) => text.clone(),
        _ => Vec::new(),
    };
    let name = trimmed(metadata.get(b"name"), Plant::NameUntrimmed);
    let tags = match metadata.get(b"tags") {
        Some(V::Arr(items)) if plant::on(Plant::TagsUnfiltered) => items.iter().filter(|item| matches!(item, V::Str(_))).map(copy_string).collect(),
        Some(V::Arr(items)) => items.iter().filter(|item| non_empty_string(Some(item))).map(copy_string).collect(),
        _ => Vec::new(),
    };
    let description = match metadata.get(b"description") {
        Some(V::Str(text)) => Some(text.clone()),
        _ if plant::on(Plant::NoDescriptionDefault) => None,
        _ => Some(Vec::new()),
    };
    let version = match metadata.get(b"version") {
        Some(V::Str(text)) if !trim(text).is_empty() => {
            if plant::on(Plant::VersionTrimmed) {
                trim(text).to_vec()
            } else {
                text.clone()
            }
        }
        _ if plant::on(Plant::VersionDefault10) => b"1.0".to_vec(),
        _ => b"1.0.0".to_vec(),
    };
    let variant = metadata.get(b"variant").map(copy_string).unwrap_or(V::Null);
    let answered_id = if plant::on(Plant::IdUntrimmed) { id.clone() } else { trim(&id).to_vec() };
    if plant::on(Plant::MetadataKeysAppended) {
        // The rewritten keys move to the end instead of keeping their places.
        let mut moved = Obj::new();
        for (key, value) in metadata.entries() {
            if !matches!(key.as_slice(), b"id" | b"name" | b"description" | b"version" | b"variant" | b"tags") {
                moved.define(key, copy_value(value));
            }
        }
        **metadata = moved;
    }
    metadata.define(b"id".to_vec(), V::Str(answered_id.clone()));
    metadata.define(b"name".to_vec(), V::Str(name));
    if let Some(description) = description {
        metadata.define(b"description".to_vec(), V::Str(description));
    }
    metadata.define(b"version".to_vec(), V::Str(version));
    metadata.define(b"variant".to_vec(), variant);
    metadata.define(b"tags".to_vec(), V::Arr(tags));
    let seen = if plant::on(Plant::DuplicateUntrimmed) { raw_id } else { answered_id };
    if plant::on(Plant::MetadataMovedLast) {
        // The theme's metadata moves to the end instead of keeping its place.
        let mut moved = Obj::new();
        let mut kept = V::Null;
        for (key, value) in theme.entries() {
            if key == b"metadata" {
                kept = copy_value(value);
            } else {
                moved.define(key, copy_value(value));
            }
        }
        moved.define(b"metadata".to_vec(), kept);
        **theme = moved;
    }
    Some((raw, seen))
}

/// The text of a string value (trimmed unless the plant keeps it).
fn trimmed(value: Option<&V>, keep: Plant) -> Vec<u8> {
    match value {
        Some(V::Str(text)) if plant::on(keep) => text.clone(),
        Some(V::Str(text)) => trim(text).to_vec(),
        _ => Vec::new(),
    }
}

/// A copy of a string value (the only values the rewrite copies are strings).
fn copy_string(value: &V) -> V {
    match value {
        V::Str(text) => V::Str(text.clone()),
        _ => V::Null,
    }
}

/// A copy of a value (plants only: deep values are not copied on the normal path).
fn copy_value(value: &V) -> V {
    value.clone()
}

// ------------------------------------------------------------------ readCustomThemesFromDisk

/// One entry of the folder: its name's bytes and whether its directory entry says a regular file.
struct Entry {
    name: Vec<u8>,
    file: bool,
}

/// `readdir(folder, { withFileTypes: true })`: libuv's scandir (every entry but `.` and `..`, sorted by bytes),
/// or None when it fails (the whole call fails on any error, as scandir does).
fn list(folder: &str) -> Option<Vec<Entry>> {
    use std::os::unix::ffi::OsStrExt;
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(folder).ok()? {
        let entry = entry.ok()?;
        let kind = entry.file_type().ok()?;
        let file = if plant::on(Plant::LinksFollowed) {
            std::fs::metadata(entry.path()).map(|stat| stat.is_file()).unwrap_or(false)
        } else {
            kind.is_file()
        };
        entries.push(Entry {
            name: entry.file_name().as_bytes().to_vec(),
            file,
        });
    }
    if plant::on(Plant::OrderCaseInsensitive) {
        entries.sort_by_key(|entry| entry.name.to_ascii_lowercase());
    } else if !plant::on(Plant::OrderUnsorted) {
        entries.sort_by(|a, b| a.name.cmp(&b.name));
    }
    Some(entries)
}

/// Whether `name` ends with `.json` once lower-cased (`entry.name.toLowerCase().endsWith('.json')`).
fn json_name(name: &str) -> bool {
    if plant::on(Plant::ExtensionCaseSensitive) {
        return name.ends_with(".json");
    }
    name.to_lowercase().ends_with(".json")
}

/// One theme file: `stat`, `readFile(…, 'utf8')`, `JSON.parse`, `normalizeThemeJson`; the theme's text as
/// JSON.stringify writes it and its id, or None when any fails.
fn theme_file(path: &str) -> Option<(Vec<u8>, Vec<u8>)> {
    let stat = std::fs::metadata(path).ok()?;
    if !stat.is_file() {
        return None;
    }
    let over = if plant::on(Plant::LimitOffByOne) {
        stat.len() >= MAX_THEME_JSON_BYTES
    } else {
        stat.len() > MAX_THEME_JSON_BYTES
    };
    if over && !plant::on(Plant::LimitIgnored) {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let bytes = if plant::on(Plant::BomStripped) {
        bytes.strip_prefix(&[0xef, 0xbb, 0xbf][..]).map(<[u8]>::to_vec).unwrap_or(bytes)
    } else {
        bytes
    };
    theme_text(&bytes)
}

/// `JSON.stringify(normalizeThemeJson(JSON.parse(text)))` and the theme's id. The text is parsed and written in
/// one pass (`value::transcode`: the parsed value as JSON.stringify writes it, whatever its depth, with no tree
/// built), and only the two members the check reads, `metadata` and `colors`, are parsed again as values; the
/// rewritten metadata is written in the place of the old one (`{ ...raw, metadata }` keeps its key's place).
/// Under a planted variant of the shared JSON rules the tree is used throughout.
pub fn theme_text(bytes: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let Some(done) = value::transcode(bytes, 0, usize::MAX, usize::MAX).ok()? else {
        let (theme, id) = normalize(value::parse(bytes, false).ok()?.value?)?;
        return Some((value::stringify(&theme, 0, usize::MAX), id));
    };
    let out = done.out;
    // Only an object can have the members (an array has neither, a scalar or null is refused first).
    if out.first() != Some(&b'{') {
        return None;
    }
    let members = members(&out)?;
    let span = |name: &[u8]| {
        members
            .iter()
            .find(|member| &out[member.key.0 + 1..member.key.1 - 1] == name)
            .map(|member| member.value)
    };
    let (metadata, colors) = (span(b"metadata")?, span(b"colors")?);
    let mut checked = Obj::new();
    checked.define(b"metadata".to_vec(), value::parse(&out[metadata.0..metadata.1], false).ok()?.value?);
    checked.define(b"colors".to_vec(), value::parse(&out[colors.0..colors.1], false).ok()?.value?);
    let (normalized, id) = normalize(V::Obj(Box::new(checked)))?;
    let V::Obj(normalized) = &normalized else { return None };
    let written = value::stringify(normalized.get(b"metadata")?, 0, usize::MAX);
    let mut text = Vec::with_capacity(out.len() + written.len());
    if plant::on(Plant::MetadataMovedLast) {
        // The member is left out where it was and written last.
        let at = members.iter().position(|member| member.value == metadata)?;
        let (from, to) = (members[at].key.0, members[at].value.1);
        let (from, to) = if at + 1 < members.len() {
            (from, to + 1)
        } else if at > 0 {
            (from - 1, to)
        } else {
            (from, to)
        };
        text.extend_from_slice(&out[..from]);
        text.extend_from_slice(&out[to..out.len() - 1]);
        if text.len() > 1 {
            text.push(b',');
        }
        text.extend_from_slice(b"\"metadata\":");
        text.extend_from_slice(&written);
        text.push(b'}');
    } else {
        text.extend_from_slice(&out[..metadata.0]);
        text.extend_from_slice(&written);
        text.extend_from_slice(&out[metadata.1..]);
    }
    Some((text, id))
}

/// One member of a written object: the spans of its key (quotes included) and of its value.
struct Member {
    key: (usize, usize),
    value: (usize, usize),
}

/// The members of the top-level object of a text JSON.stringify wrote (no whitespace, each key once).
fn members(text: &[u8]) -> Option<Vec<Member>> {
    let mut found = Vec::new();
    let mut at = 1;
    if text.get(at) == Some(&b'}') {
        return Some(found);
    }
    loop {
        let key = (at, skip_string(text, at)?);
        if text.get(key.1) != Some(&b':') {
            return None;
        }
        let start = key.1 + 1;
        let value = (start, skip_value(text, start)?);
        found.push(Member { key, value });
        match text.get(value.1) {
            Some(b',') => at = value.1 + 1,
            Some(b'}') => return Some(found),
            _ => return None,
        }
    }
}

/// The end of the string that starts at `at` (just after its closing quote).
fn skip_string(text: &[u8], at: usize) -> Option<usize> {
    if text.get(at) != Some(&b'"') {
        return None;
    }
    let mut at = at + 1;
    loop {
        match text.get(at)? {
            b'\\' => at += 2,
            b'"' => return Some(at + 1),
            _ => at += 1,
        }
    }
}

/// The end of the written value that starts at `at`.
fn skip_value(text: &[u8], at: usize) -> Option<usize> {
    match text.get(at)? {
        b'"' => skip_string(text, at),
        b'[' | b'{' => {
            let mut depth = 0usize;
            let mut at = at;
            loop {
                match text.get(at)? {
                    b'"' => {
                        at = skip_string(text, at)?;
                        continue;
                    }
                    b'[' | b'{' => depth += 1,
                    b']' | b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(at + 1);
                        }
                    }
                    _ => {}
                }
                at += 1;
            }
        }
        _ => Some(at + text[at..].iter().position(|byte| matches!(byte, b',' | b'}' | b']')).unwrap_or(text.len() - at)),
    }
}

/// `readCustomThemesFromDisk()`: the themes of the folder (as JSON.stringify writes each), in its order, each id once.
fn read_themes(folder: &str) -> Result<Vec<Vec<u8>>, ()> {
    let Some(entries) = list(folder) else {
        return if plant::on(Plant::MissingFolderFails) && std::fs::symlink_metadata(folder).is_err() {
            Err(())
        } else {
            Ok(Vec::new())
        };
    };
    let mut themes: Vec<Vec<u8>> = Vec::new();
    let mut seen: Vec<Vec<u8>> = Vec::new();
    for entry in entries {
        if !entry.file {
            continue;
        }
        let name = String::from_utf8_lossy(&entry.name);
        if !json_name(&name) {
            continue;
        }
        let Some((theme, id)) = theme_file(&fsjs::join(folder, &name)) else {
            if plant::on(Plant::UnreadableFails) && std::fs::read(fsjs::join(folder, &name)).is_err() {
                return Err(());
            }
            continue;
        };
        if let Some(at) = seen.iter().position(|known| *known == id) {
            if plant::on(Plant::DuplicateLastWins) {
                themes[at] = theme;
            }
            continue;
        }
        seen.push(id);
        themes.push(theme);
    }
    Ok(themes)
}

pub struct Themes {
    folder: String,
}

impl Group for Themes {
    type Reader = Unread;
    const COMMAND: &'static str = "devryan-route-themes";

    fn plant_ids() -> Vec<&'static str> {
        plant::ids()
    }

    /// The data root is not the group's: its folder lives under HOME.
    fn new(_data_root: &str) -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_owned());
        Themes {
            folder: fsjs::join(&config_root(&home), "themes"),
        }
    }

    fn handle(&self, exchange: &Exchange, body: Result<Body<()>, body::Refusal>, envelope: Result<(), String>, ticket: &Ticket) -> Response {
        // The route writes nothing: its place in the order of writes is given back at once.
        ticket.release();
        let Exchange { method, target, headers } = *exchange;
        let path = pathname(target);
        if let Err(refusal) = body {
            return page(method, refusal.status, &refusal.message);
        }
        if let Err(message) = envelope {
            return answer::json(method, headers, 400, answer::error_body(&message));
        }
        if !is_route(path) || !matches!(method, "GET" | "HEAD") {
            return page(method, 404, &format!("Cannot {method} {path}"));
        }
        match read_themes(&self.folder) {
            Ok(themes) => {
                // `res.json({ themes })`: each theme's text as written, joined.
                let size = themes.iter().map(Vec::len).sum::<usize>() + themes.len() + 12;
                let mut out = Vec::with_capacity(size);
                let bare = plant::on(Plant::BareList);
                out.extend_from_slice(if bare { &b"["[..] } else { &b"{\"themes\":["[..] });
                for (at, theme) in themes.iter().enumerate() {
                    if at > 0 {
                        out.push(b',');
                    }
                    out.extend_from_slice(theme);
                }
                out.extend_from_slice(if bare { &b"]"[..] } else { &b"]}"[..] });
                answer::json(method, headers, 200, out)
            }
            Err(()) => answer::json(method, headers, 500, answer::error_body("Failed to load custom themes")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_like_express() {
        assert!(is_route("/api/config/themes"));
        assert!(is_route("/API/Config/Themes/"));
        assert!(!is_route("/api/config/themes//"));
        assert!(!is_route("/api/config/them%65s"));
        assert!(!is_route("//api/config/themes"));
    }

    #[test]
    fn trims_like_javascript() {
        assert_eq!(trim(b""), b"");
        assert_eq!(trim(b" \t\n"), b"");
        assert_eq!(trim("\u{3000}\u{feff}a b\u{a0}\u{2028}".as_bytes()), b"a b");
        assert_eq!(trim("\u{85}x\u{180e}".as_bytes()), "\u{85}x\u{180e}".as_bytes());
        // A lone surrogate (WTF-8) is not a space.
        assert_eq!(trim(b" \xed\xa0\x80 "), b"\xed\xa0\x80");
        assert_eq!(trim(" 😀 ".as_bytes()), "😀".as_bytes());
    }

    fn parsed(text: &str) -> V {
        value::parse(text.as_bytes(), false).unwrap().value.unwrap()
    }

    /// The tree path: `JSON.stringify(normalizeThemeJson(JSON.parse(text)))`.
    fn by_tree(text: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
        let (theme, id) = normalize(value::parse(text, false).ok()?.value?)?;
        Some((value::stringify(&theme, 0, usize::MAX), id))
    }

    #[test]
    fn one_pass_writes_what_the_tree_writes() {
        let colors = valid_colors();
        let deep = format!("{}0{}", "[".repeat(20000), "]".repeat(20000));
        let texts = [
            format!("{{\"metadata\":{{\"id\":\" a \",\"name\":\"A\",\"variant\":\"dark\"}},\"colors\":{colors}}}"),
            format!(
                "{{\"z\":1,\"10\":2,\"2\":[1e400,-0,\"\\ud800\"],\"__proto__\":{{\"x\":1}},\"colors\":{colors},\"metadata\":{{\"9\":0,\"id\":\"k\",\"name\":\"N\",\"variant\":\"light\",\"id\":\"k2\",\"tags\":[\" \",\"t\"],\"version\":\" \"}},\"z\":3,\"deep\":{deep}}}"
            ),
            format!(
                "{{\"metadata\":{{\"id\":\"x\",\"name\":\"x\",\"variant\":\"dark\"}},\"colors\":{colors},\"metadata\":{{\"id\":\"y\",\"name\":\"y\",\"variant\":\"dark\",\"description\":\"\\\"}}]\"}}}}"
            ),
            format!("{{\"meta\\u0064ata\":{{\"id\":\"e\",\"name\":\"e\",\"variant\":\"dark\"}},\"colors\":{colors}}}"),
            format!("[{{\"metadata\":{{\"id\":\"a\",\"name\":\"A\",\"variant\":\"dark\"}},\"colors\":{colors}}}]"),
            format!("{{\"metadata\":{{\"id\":\"a\",\"name\":\"A\",\"variant\":\"Dark\"}},\"colors\":{colors}}}"),
            "{}".to_owned(),
            "null".to_owned(),
            "\"x\"".to_owned(),
            "{\"metadata\":{},\"colors\":[]}".to_owned(),
        ];
        for text in &texts {
            assert_eq!(theme_text(text.as_bytes()), by_tree(text.as_bytes()), "{}", &text[..text.len().min(200)]);
        }
        assert!(theme_text(texts[0].as_bytes()).is_some());
        assert!(theme_text(texts[1].as_bytes()).is_some());
        assert!(theme_text(b"{,}").is_none());
    }

    /// The 43 colours as a `colors` object of `#1`s.
    fn valid_colors() -> String {
        let mut groups: Vec<(String, Vec<String>)> = Vec::new();
        for (group, key) in REQUIRED {
            match groups.iter_mut().find(|(name, _)| name == group) {
                Some((_, keys)) => keys.push(format!("\"{key}\":\"#1\"")),
                None => groups.push(((*group).to_owned(), vec![format!("\"{key}\":\"#1\"")])),
            }
        }
        let object = |name: &str| format!("\"{name}\":{{{}}}", groups.iter().find(|(group, _)| group == name).unwrap().1.join(","));
        format!(
            "{{{},{},{},{},\"syntax\":{{{},{}}}}}",
            object("primary"),
            object("surface"),
            object("interactive"),
            object("status"),
            object("base"),
            object("highlights")
        )
    }

    #[test]
    fn rewrites_metadata_in_place() {
        let mut groups: Vec<(String, Vec<String>)> = Vec::new();
        for (group, key) in REQUIRED {
            match groups.iter_mut().find(|(name, _)| name == group) {
                Some((_, keys)) => keys.push(format!("\"{key}\":\"#1\"")),
                None => groups.push(((*group).to_owned(), vec![format!("\"{key}\":\"#1\"")])),
            }
        }
        let object = |name: &str| format!("\"{name}\":{{{}}}", groups.iter().find(|(group, _)| group == name).unwrap().1.join(","));
        let colors = format!(
            "{{{},{},{},{},\"syntax\":{{{},{}}}}}",
            object("primary"),
            object("surface"),
            object("interactive"),
            object("status"),
            object("base"),
            object("highlights")
        );
        let theme = parsed(&format!(
            "{{\"x\":1,\"metadata\":{{\"tags\":[\" a \",\"\",2],\"id\":\" t \",\"name\":\"N\",\"variant\":\"dark\"}},\"colors\":{colors}}}"
        ));
        let (theme, id) = normalize(theme).unwrap();
        assert_eq!(id, b"t");
        let text = String::from_utf8(value::stringify(&theme, 0, usize::MAX)).unwrap();
        assert!(text.starts_with("{\"x\":1,\"metadata\":{\"tags\":[\" a \"],\"id\":\"t\",\"name\":\"N\",\"variant\":\"dark\",\"description\":\"\",\"version\":\"1.0.0\"},\"colors\":"), "{text}");
    }
}
