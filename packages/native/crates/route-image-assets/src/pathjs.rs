//! Node's `path` (posix) and `os.tmpdir()` on JavaScript strings (UTF-16 code units), as the group calls them:
//! `resolve`, `relative`, `isAbsolute`, `extname`, `basename` (lib/path.js of Node 24), and the conversions between
//! a JavaScript path string and the bytes a system call takes (libuv encodes the string as UTF-8, a lone surrogate
//! as U+FFFD) or gives back (decoded as UTF-8 with replacement).

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;

const SLASH: u16 = b'/' as u16;
const DOT: u16 = b'.' as u16;

/// `path.isAbsolute(path)`.
pub fn is_absolute(path: &[u16]) -> bool {
    path.first() == Some(&SLASH)
}

/// lib/path.js `normalizeString(path, allowAboveRoot, '/', isPosixPathSeparator)`.
fn normalize_string(path: &[u16], allow_above_root: bool) -> Vec<u16> {
    let mut res: Vec<u16> = Vec::new();
    let mut last_segment_length: usize = 0;
    let mut last_slash: isize = -1;
    let mut dots: i32 = 0;
    let mut code: u16 = 0;
    let len = path.len();
    let mut i = 0usize;
    while i <= len {
        if i < len {
            code = path[i];
        } else if code == SLASH {
            break;
        } else {
            code = SLASH;
        }
        if code == SLASH {
            if last_slash == i as isize - 1 || dots == 1 {
                // nothing
            } else if dots == 2 {
                let ends_dot_dot = res.len() >= 2 && last_segment_length == 2 && res[res.len() - 1] == DOT && res[res.len() - 2] == DOT;
                if !ends_dot_dot {
                    if res.len() > 2 {
                        match res.iter().rposition(|unit| *unit == SLASH) {
                            None => {
                                res.clear();
                                last_segment_length = 0;
                            }
                            Some(index) => {
                                res.truncate(index);
                                let last = res.iter().rposition(|unit| *unit == SLASH).map_or(-1, |at| at as isize);
                                last_segment_length = (res.len() as isize - 1 - last) as usize;
                            }
                        }
                        last_slash = i as isize;
                        dots = 0;
                        i += 1;
                        continue;
                    } else if !res.is_empty() {
                        res.clear();
                        last_segment_length = 0;
                        last_slash = i as isize;
                        dots = 0;
                        i += 1;
                        continue;
                    }
                }
                if allow_above_root {
                    if !res.is_empty() {
                        res.push(SLASH);
                    }
                    res.extend_from_slice(&[DOT, DOT]);
                    last_segment_length = 2;
                }
            } else {
                let segment = &path[(last_slash + 1) as usize..i];
                if !res.is_empty() {
                    res.push(SLASH);
                }
                res.extend_from_slice(segment);
                last_segment_length = (i as isize - last_slash - 1) as usize;
            }
            last_slash = i as isize;
            dots = 0;
        } else if code == DOT && dots != -1 {
            dots += 1;
        } else {
            dots = -1;
        }
        i += 1;
    }
    res
}

/// `process.cwd()` as a JavaScript string.
fn cwd() -> Vec<u16> {
    std::env::current_dir().map(|dir| from_os(dir.into_os_string())).unwrap_or_else(|_| vec![SLASH])
}

/// `path.resolve(...parts)`.
pub fn resolve(parts: &[&[u16]]) -> Vec<u16> {
    let mut resolved: Vec<u16> = Vec::new();
    let mut absolute = false;
    for part in parts.iter().rev() {
        if part.is_empty() {
            continue;
        }
        let mut next = part.to_vec();
        next.push(SLASH);
        next.extend_from_slice(&resolved);
        resolved = next;
        absolute = part[0] == SLASH;
        if absolute {
            break;
        }
    }
    if !absolute {
        let mut next = cwd();
        absolute = next.first() == Some(&SLASH);
        next.push(SLASH);
        next.extend_from_slice(&resolved);
        resolved = next;
    }
    let normalized = normalize_string(&resolved, !absolute);
    if absolute {
        let mut out = vec![SLASH];
        out.extend_from_slice(&normalized);
        out
    } else if normalized.is_empty() {
        vec![DOT]
    } else {
        normalized
    }
}

/// `path.relative(from, to)`.
pub fn relative(from: &[u16], to: &[u16]) -> Vec<u16> {
    if from == to {
        return Vec::new();
    }
    let from = resolve(&[from]);
    let to = resolve(&[to]);
    if from == to {
        return Vec::new();
    }
    let from_start = 1usize;
    let from_end = from.len();
    let from_len = from_end - from_start;
    let to_start = 1usize;
    let to_len = to.len() - to_start;
    let length = from_len.min(to_len);
    let mut last_common_sep: isize = -1;
    let mut i = 0usize;
    while i < length {
        let code = from[from_start + i];
        if code != to[to_start + i] {
            break;
        } else if code == SLASH {
            last_common_sep = i as isize;
        }
        i += 1;
    }
    if i == length {
        if to_len > length {
            if to[to_start + i] == SLASH {
                return to[to_start + i + 1..].to_vec();
            }
            if i == 0 {
                return to[to_start + i..].to_vec();
            }
        } else if from_len > length {
            if from[from_start + i] == SLASH {
                last_common_sep = i as isize;
            } else if i == 0 {
                last_common_sep = 0;
            }
        }
    }
    let mut out: Vec<u16> = Vec::new();
    let mut at = (from_start as isize + last_common_sep + 1) as usize;
    while at <= from_end {
        if at == from_end || from[at] == SLASH {
            if !out.is_empty() {
                out.push(SLASH);
            }
            out.extend_from_slice(&[DOT, DOT]);
        }
        at += 1;
    }
    out.extend_from_slice(&to[(to_start as isize + last_common_sep) as usize..]);
    out
}

/// `path.extname(path)`.
pub fn extname(path: &[u16]) -> &[u16] {
    let mut start_dot: isize = -1;
    let mut start_part: usize = 0;
    let mut end: isize = -1;
    let mut matched_slash = true;
    let mut pre_dot_state = 0;
    for i in (0..path.len()).rev() {
        let code = path[i];
        if code == SLASH {
            if !matched_slash {
                start_part = i + 1;
                break;
            }
            continue;
        }
        if end == -1 {
            matched_slash = false;
            end = i as isize + 1;
        }
        if code == DOT {
            if start_dot == -1 {
                start_dot = i as isize;
            } else if pre_dot_state != 1 {
                pre_dot_state = 1;
            }
        } else if start_dot != -1 {
            pre_dot_state = -1;
        }
    }
    if start_dot == -1 || end == -1 || pre_dot_state == 0 || (pre_dot_state == 1 && start_dot == end - 1 && start_dot == start_part as isize + 1) {
        return &[];
    }
    &path[start_dot as usize..end as usize]
}

/// `path.basename(path)`.
pub fn basename(path: &[u16]) -> &[u16] {
    let mut start = 0usize;
    let mut end: isize = -1;
    let mut matched_slash = true;
    for i in (0..path.len()).rev() {
        if path[i] == SLASH {
            if !matched_slash {
                start = i + 1;
                break;
            }
        } else if end == -1 {
            matched_slash = false;
            end = i as isize + 1;
        }
    }
    if end == -1 {
        return &[];
    }
    &path[start..end as usize]
}

/// `os.tmpdir()` (posix): `TMPDIR`, `TMP`, `TEMP` or `/tmp`, without one trailing slash.
pub fn tmpdir() -> Vec<u16> {
    let found = ["TMPDIR", "TMP", "TEMP"]
        .iter()
        .find_map(|name| std::env::var_os(name).filter(|value| !value.is_empty()));
    let mut path = found.map(from_os).unwrap_or_else(|| "/tmp".encode_utf16().collect());
    if path.len() > 1 && path.last() == Some(&SLASH) {
        path.pop();
    }
    path
}

/// The bytes libuv hands the system for a JavaScript path string (UTF-8, a lone surrogate as U+FFFD); None when
/// it holds a NUL (Node refuses the argument: ERR_INVALID_ARG_VALUE).
pub fn to_os(path: &[u16]) -> Option<PathBuf> {
    let bytes = devryan_config_text::js::to_utf8(path);
    if bytes.contains(&0) {
        return None;
    }
    Some(PathBuf::from(OsString::from_vec(bytes)))
}

/// A path the system gave back, as Node decodes it (UTF-8 with replacement).
pub fn from_os(path: OsString) -> Vec<u16> {
    devryan_config_text::js::from_utf8(path.as_os_str().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    fn s(units: &[u16]) -> String {
        String::from_utf16_lossy(units)
    }

    #[test]
    fn path_functions_as_node() {
        assert_eq!(s(&resolve(&[&u("/a/b"), &u("../c/./d/")])), "/a/c/d");
        assert_eq!(s(&resolve(&[&u("/w"), &u("/x//y/..")])), "/x");
        assert_eq!(s(&resolve(&[&u("/")])), "/");
        assert_eq!(s(&relative(&u("/a/b"), &u("/a/b/c/d"))), "c/d");
        assert_eq!(s(&relative(&u("/a/b"), &u("/a/bc"))), "../bc");
        assert_eq!(s(&relative(&u("/a/b"), &u("/a/b/..foo"))), "..foo");
        assert_eq!(s(&relative(&u("/a/b"), &u("/x"))), "../../x");
        assert_eq!(s(&relative(&u("/"), &u("/x/y"))), "x/y");
        assert_eq!(s(&relative(&u("/a"), &u("/a"))), "");
        assert_eq!(s(extname(&u("/a/b.PNG"))), ".PNG");
        assert_eq!(s(extname(&u("/a/.png"))), "");
        assert_eq!(s(extname(&u("/a/b."))), ".");
        assert_eq!(s(extname(&u("/a/..png"))), ".png");
        assert_eq!(s(basename(&u("/a/b.png/"))), "b.png");
        assert_eq!(s(basename(&u("/"))), "");
    }
}
