//! Node's posix `path` on JavaScript strings (UTF-16 code units) beyond what devryan-route-image-assets's `pathjs`
//! gives (`resolve`, `basename`, `extname`, `isAbsolute` and the conversions to and from system paths, re-exported
//! here): `normalize` and `join` (lib/path.js of Node 24).

pub use devryan_route_image_assets::pathjs::{basename, extname, from_os, is_absolute, resolve, to_os};

const SLASH: u16 = b'/' as u16;
const DOT: u16 = b'.' as u16;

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

/// `path.normalize(path)`.
pub fn normalize(path: &[u16]) -> Vec<u16> {
    if path.is_empty() {
        return vec![DOT];
    }
    let absolute = path[0] == SLASH;
    let trailing = path[path.len() - 1] == SLASH;
    let mut out = normalize_string(path, !absolute);
    if out.is_empty() {
        if absolute {
            return vec![SLASH];
        }
        return if trailing { vec![DOT, SLASH] } else { vec![DOT] };
    }
    if trailing {
        out.push(SLASH);
    }
    if absolute {
        let mut rooted = vec![SLASH];
        rooted.extend_from_slice(&out);
        rooted
    } else {
        out
    }
}

/// `path.join(...parts)`.
pub fn join(parts: &[&[u16]]) -> Vec<u16> {
    let mut joined: Vec<u16> = Vec::new();
    for part in parts.iter().filter(|part| !part.is_empty()) {
        if !joined.is_empty() {
            joined.push(SLASH);
        }
        joined.extend_from_slice(part);
    }
    if joined.is_empty() {
        return vec![DOT];
    }
    normalize(&joined)
}

/// A Rust text's code units.
pub fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Code units as Rust text (lone surrogates as U+FFFD).
pub fn lossy(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(text: &str) -> String {
        lossy(&normalize(&units(text)))
    }

    #[test]
    fn as_node() {
        assert_eq!(n(".//"), "./");
        assert_eq!(n(".//../../etc/hosts"), "../../etc/hosts");
        assert_eq!(n(".//assets/../sw.js"), "sw.js");
        assert_eq!(n(".///index.html"), "index.html");
        assert_eq!(n("/a/b/../"), "/a/");
        assert_eq!(n(""), ".");
        assert_eq!(lossy(&join(&[&units("/home"), &units("ws/")])), "/home/ws/");
        assert_eq!(lossy(&join(&[&units("/home"), &units("")])), "/home");
        assert_eq!(lossy(&join(&[&units("/d/"), &units("./")])), "/d/");
    }
}
