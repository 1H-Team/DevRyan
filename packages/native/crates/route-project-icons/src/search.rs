//! lib/fs/search.js `searchFilesystemFiles(rootPath, { limit, query, includeHidden: true, respectGitignore: false })`
//! as the discover route calls it (gitignore off: no `git check-ignore` child is started).
//!
//! A breadth-first walk from the root in batches of five folders (`readdir` with file types, entries in libuv's
//! order: names sorted by bytes; a folder that cannot be listed is empty), hidden entries included, folders whose
//! lower-cased name is excluded skipped, an entry that is neither a folder nor a file (a symbolic link) skipped, each
//! file scored on its root-relative path by the fuzzy scorer; at most `max(limit * 3, 200)` files are collected,
//! then sorted by score (descending), then the relative path's length, then `localeCompare`, and the first `limit`
//! taken. Lengths and indexes are UTF-16 code units of the lower-cased path, as the JavaScript counts them.

use devryan_route_pwa_static::fsx;
use devryan_route_pwa_static::jsx;
use devryan_route_pwa_static::pathjs::{self, units};

use crate::plant::{self, Plant};

const MAX_CONCURRENCY: usize = 5;
const EXCLUDED_DIRS: &[&str] = &["node_modules", ".git", "dist", "build", ".next", ".turbo", ".cache", "coverage", "tmp", "logs"];
const SLASH: u16 = b'/' as u16;

/// One file the search found.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub path: Vec<u16>,
    pub relative_path: Vec<u16>,
    score: i64,
}

/// `fuzzyMatchScoreNormalized(normalizedQuery, candidate)`: `None` where a query character is missing.
pub fn fuzzy_score(query: &[u16], candidate: &[u16]) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    let c = jsx::to_lower(candidate);
    let separator = |unit: u16| matches!(unit, 0x2f | 0x5f | 0x2d | 0x2e | 0x20);
    let length = c.len() as i64;
    if let Some(index) = c.windows(query.len()).position(|window| window == query) {
        let bonus = if index == 0 {
            20
        } else if separator(c[index - 1]) {
            15
        } else {
            0
        };
        return Some(100 + bonus - (index as i64).min(20) - length.div_euclid(5));
    }
    let mut score: i64 = 0;
    let mut last: i64 = -1;
    let mut consecutive = 0;
    for &unit in query {
        if unit == 0x20 {
            continue;
        }
        let from = (last + 1) as usize;
        let index = c.get(from..)?.iter().position(|known| *known == unit)? + from;
        let index = index as i64;
        let gap = index - last - 1;
        consecutive = if gap == 0 { consecutive + 1 } else { 0 };
        score += 10;
        score += (18 - index).max(0);
        score -= gap.min(10);
        if index == 0 {
            score += 12;
        } else if separator(c[index as usize - 1]) {
            score += 10;
        }
        score += if consecutive > 0 { 12 } else { 0 };
        last = index;
    }
    score += (24 - length.div_euclid(3)).max(0);
    Some(score)
}

/// Node's posix `path.relative(from, to)`.
pub fn relative(from: &[u16], to: &[u16]) -> Vec<u16> {
    if from == to {
        return Vec::new();
    }
    let from = pathjs::resolve(&[from]);
    let to = pathjs::resolve(&[to]);
    if from == to {
        return Vec::new();
    }
    let (from_start, to_start) = (1usize, 1usize);
    let from_end = from.len();
    let from_len = from_end - from_start;
    let to_len = to.len() - to_start;
    let length = from_len.min(to_len);
    let mut last_common: isize = -1;
    let mut i = 0usize;
    while i < length {
        let code = from[from_start + i];
        if code != to[to_start + i] {
            break;
        }
        if code == SLASH {
            last_common = i as isize;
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
                last_common = i as isize;
            } else if i == 0 {
                last_common = 0;
            }
        }
    }
    let mut out: Vec<u16> = Vec::new();
    let mut at = (from_start as isize + last_common + 1) as usize;
    while at <= from_end {
        if at == from_end || from[at] == SLASH {
            if out.is_empty() {
                out.extend(units(".."));
            } else {
                out.extend(units("/.."));
            }
        }
        at += 1;
    }
    out.extend_from_slice(&to[(to_start as isize + last_common) as usize..]);
    out
}

/// `normalizeRelativeSearchPath(rootPath, targetPath, path)` (posix: the separator is already `/`).
fn relative_search_path(root: &[u16], target: &[u16]) -> Vec<u16> {
    let relative = relative(root, target);
    let relative = if relative.is_empty() { pathjs::basename(target).to_vec() } else { relative };
    if relative.is_empty() { target.to_vec() } else { relative }
}

/// `shouldSkipSearchDirectory(name, true)`.
fn excluded(name: &[u16]) -> bool {
    let lower = if plant::on(Plant::ExcludedCaseSensitive) {
        name.to_vec()
    } else {
        jsx::to_lower(name)
    };
    EXCLUDED_DIRS.iter().any(|dir| dir.encode_utf16().eq(lower.iter().copied()))
}

/// `listDirectoryEntries(dir)`: a folder that cannot be listed is empty.
fn list(dir: &[u16]) -> Vec<fsx::Entry> {
    fsx::read_dir(dir).unwrap_or_default()
}

/// `searchFilesystemFiles(root, { limit, query, includeHidden: true, respectGitignore: false })`.
pub fn search(root: &[u16], limit: usize, query: &[u16]) -> Vec<Found> {
    let normalized = jsx::to_lower(devryan_config_text::js::trim(query));
    let match_all = normalized.is_empty();
    let mut queue: std::collections::VecDeque<Vec<u16>> = std::collections::VecDeque::from([root.to_vec()]);
    let mut visited: std::collections::HashSet<Vec<u16>> = std::collections::HashSet::from([root.to_vec()]);
    let collect_limit = if match_all { limit } else { (limit * 3).max(200) };
    let mut candidates: Vec<Found> = Vec::new();
    while !queue.is_empty() && candidates.len() < collect_limit {
        let batch: Vec<Vec<u16>> = queue.drain(..queue.len().min(MAX_CONCURRENCY)).collect();
        let listed: Vec<(Vec<u16>, Vec<fsx::Entry>)> = batch
            .into_iter()
            .map(|dir| {
                let entries = list(&dir);
                (dir, entries)
            })
            .collect();
        'dirs: for (dir, entries) in listed {
            for entry in entries {
                if entry.name.is_empty() || (plant::on(Plant::HiddenSkipped) && entry.name.first() == Some(&u16::from(b'.'))) {
                    continue;
                }
                let entry_path = pathjs::join(&[&dir, &entry.name]);
                let (is_dir, is_file) = if plant::on(Plant::LinksFollowed) {
                    let meta = pathjs::to_os(&entry_path).and_then(|os| std::fs::metadata(os).ok());
                    (
                        meta.as_ref().is_some_and(std::fs::Metadata::is_dir),
                        meta.as_ref().is_some_and(std::fs::Metadata::is_file),
                    )
                } else {
                    (entry.is_dir, entry.is_file)
                };
                if is_dir {
                    if excluded(&entry.name) {
                        continue;
                    }
                    if visited.insert(entry_path.clone()) {
                        queue.push_back(entry_path);
                    }
                    continue;
                }
                if !is_file {
                    continue;
                }
                let relative_path = relative_search_path(root, &entry_path);
                let score = if match_all { Some(0) } else { fuzzy_score(&normalized, &relative_path) };
                if let Some(score) = score {
                    candidates.push(Found {
                        path: entry_path,
                        relative_path,
                        score,
                    });
                }
                if candidates.len() >= collect_limit {
                    queue.clear();
                    break 'dirs;
                }
            }
        }
    }
    if !match_all {
        candidates.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.relative_path.len().cmp(&b.relative_path.len()))
                .then_with(|| crate::collation::locale_compare(&a.relative_path, &b.relative_path).unwrap_or_else(|| a.relative_path.cmp(&b.relative_path)))
        });
    }
    if !plant::on(Plant::RankSliceSkipped) {
        candidates.truncate(limit);
    }
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(text: &str) -> Vec<u16> {
        units(text)
    }

    fn js_score(candidate: &str) -> Option<i64> {
        fuzzy_score(&u("favicon"), &u(candidate))
    }

    #[test]
    fn scores_as_the_javascript() {
        // Values printed by search.js's scorer under Node for the query 'favicon'.
        assert_eq!(js_score("favicon.svg"), Some(118));
        assert_eq!(js_score("favicon-000.txt"), Some(117));
        assert_eq!(js_score("deep/favicon.png"), Some(107));
        assert_eq!(js_score("xfavicon.png"), Some(97));
        assert_eq!(js_score("f-a-v-i-c-o-n.png"), Some(251));
        assert_eq!(js_score("README.md"), None);
        assert_eq!(js_score("FAVICON.PNG"), Some(118));
        assert_eq!(fuzzy_score(&[], &u("x")), Some(0));
    }

    #[test]
    fn relative_as_node() {
        let r = |from: &str, to: &str| String::from_utf16_lossy(&relative(&u(from), &u(to)));
        assert_eq!(r("/a/b", "/a/b/c/d"), "c/d");
        assert_eq!(r("/a/b", "/a/b"), "");
        assert_eq!(r("/a/b/", "/a/b/c"), "c");
        assert_eq!(r("/a/b", "/a/c"), "../c");
        assert_eq!(r("/", "/x/y"), "x/y");
        assert_eq!(r("/a/bc", "/a/b"), "../b");
    }
}
