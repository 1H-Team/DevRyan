//! The git the group starts, as the JavaScript starts it:
//!
//! - runtime.js `resolvePrimaryRepository(directory)`: `git rev-parse --git-common-dir` (`promisify(execFile)`, stdin
//!   a pipe left open, a 10 s timeout) in `path.resolve(directory)`, its output trimmed and resolved against that
//!   folder, and the parent of what it names; a failure is thrown as Node's error (its message and code: the exit
//!   status, or the spawn's code);
//! - evidence-git.js `run(cwd, args)` (`execFile` with stdin ended at once, a 30 s timeout): a failure is an
//!   `EvidenceGitError` (`EVIDENCE_GIT_FAILED`) whose message is git's stderr trimmed, else Node's message
//!   (`EVIDENCE_TIMEOUT` when the timeout stopped it); with `allowFailure`, any failure is only `failed`;
//! - `diffSummary`, `diffFile`, `fileMetadata` (the two `cat-file -e`, `cat-file -s` chains at once, `rev-parse`, then
//!   `cat-file blob` with stdin `/dev/null`, hashed by SHA-256) and `deleteRef` (the ref must start with
//!   `refs/devryan/evidence/` once trimmed; the raw ref is passed).

use std::time::Duration;

use devryan_js_layer::js::JsStr;
use devryan_route_pwa_static::pathjs::{self, units};

use crate::node::{self, NodeError, Ran, Stdin};
use crate::plant::{self, Plant};
use crate::thrown::{Code, Thrown};

const REV_PARSE_TIMEOUT: Duration = Duration::from_secs(10);
const EVIDENCE_TIMEOUT: Duration = Duration::from_secs(30);
pub const REF_PREFIX: &str = "refs/devryan/evidence/";

/// Node's `encoding: 'utf8'` text of a child's output.
pub fn text(bytes: &[u8]) -> Vec<u16> {
    devryan_config_text::js::from_utf8(bytes)
}

/// `String.prototype.trim`.
pub fn trim(text: &[u16]) -> &[u16] {
    devryan_config_text::js::trim(text)
}

/// `typeof value === 'string' && value.trim() ? value.trim() : ''` on a string's units.
pub fn arg(text: &str) -> Vec<u16> {
    units(text)
}

// ------------------------------------------------------------------ the primary repository

/// `resolvePrimaryRepository(directory)` (the directory already resolved: the cache's key).
pub fn primary_repository(resolved: &[u16]) -> Result<Vec<u16>, Thrown> {
    let args = vec![arg("rev-parse"), arg("--git-common-dir")];
    let stdin = if plant::on(Plant::RevParseStdinEnded) {
        Stdin::EndedPipe
    } else {
        Stdin::OpenPipe
    };
    let ran = node::git(resolved, &args, stdin, REV_PARSE_TIMEOUT).map_err(|NodeError { message, code }| Thrown::coded(message, &code))?;
    if ran.failed() {
        let stderr = String::from_utf16_lossy(&text(&ran.stderr));
        return Err(Thrown {
            message: JsStr::from(node::command_failed(&args, &stderr)),
            code: match ran.status {
                Some(status) if status != 0 => Code::Number(f64::from(status)),
                _ => Code::Absent,
            },
            status: None,
        });
    }
    let out = text(&ran.stdout);
    let out = if plant::on(Plant::CommonDirUntrimmed) { &out[..] } else { trim(&out) };
    let common = resolve(resolved, out);
    Ok(dirname(&common))
}

/// The process's working folder, as `process.cwd()` gives it.
fn cwd() -> Vec<u16> {
    use std::os::unix::ffi::OsStrExt;
    std::env::current_dir()
        .map(|dir| text(dir.as_os_str().as_bytes()))
        .unwrap_or_else(|_| vec![u16::from(b'/')])
}

/// `path.resolve(from, to)` (posix): `to` when absolute, else `to` after `from`, `from` itself resolved against the
/// working folder when relative; normalized, without a trailing slash. An empty `to` is skipped.
pub fn resolve(from: &[u16], to: &[u16]) -> Vec<u16> {
    let slash = u16::from(b'/');
    let mut joined: Vec<u16> = Vec::new();
    for part in [to, from] {
        if part.is_empty() {
            continue;
        }
        if joined.is_empty() {
            joined = part.to_vec();
        } else {
            let mut longer = part.to_vec();
            longer.push(slash);
            longer.extend_from_slice(&joined);
            joined = longer;
        }
        if joined[0] == slash {
            break;
        }
    }
    if joined.first() != Some(&slash) {
        let mut rooted = cwd();
        if !joined.is_empty() {
            rooted.push(slash);
            rooted.extend_from_slice(&joined);
        }
        joined = rooted;
    }
    let mut normal = pathjs::normalize(&joined);
    while normal.len() > 1 && normal.last() == Some(&slash) {
        normal.pop();
    }
    normal
}

/// `path.dirname(path)` (posix) of an absolute path.
pub fn dirname(path: &[u16]) -> Vec<u16> {
    let slash = u16::from(b'/');
    if path.is_empty() {
        return vec![u16::from(b'.')];
    }
    let mut end: Option<usize> = None;
    let mut matched_slash = true;
    for at in (1..path.len()).rev() {
        if path[at] == slash {
            if !matched_slash {
                end = Some(at);
                break;
            }
        } else {
            matched_slash = false;
        }
    }
    let absolute = path[0] == slash;
    match end {
        None if absolute => vec![slash],
        None => vec![u16::from(b'.')],
        Some(1) if absolute => vec![slash, slash],
        Some(end) => path[..end].to_vec(),
    }
}

// ------------------------------------------------------------------ evidence-git.js run()

/// What `run` gives back with `allowFailure`: the output, or that it failed.
pub enum Outcome {
    Ok(Ran),
    Failed,
}

fn evidence_error(message: impl Into<JsStr>, code: &str) -> Thrown {
    Thrown::coded(message, code)
}

/// evidence-git.js `run(cwd, args, { allowFailure })`.
fn run(cwd: &[u16], args: &[Vec<u16>], allow_failure: bool) -> Result<Outcome, Thrown> {
    outcome(node::git(cwd, args, Stdin::EndedPipe, EVIDENCE_TIMEOUT), args, allow_failure)
}

/// What `run` makes of a child's end.
fn outcome(ran: Result<Ran, NodeError>, args: &[Vec<u16>], allow_failure: bool) -> Result<Outcome, Thrown> {
    match ran {
        Ok(ran) if !ran.failed() => Ok(Outcome::Ok(ran)),
        _ if allow_failure => Ok(Outcome::Failed),
        Err(NodeError { message, .. }) => Err(evidence_error(message, "EVIDENCE_GIT_FAILED")),
        Ok(ran) if ran.killed => Err(evidence_error("Git evidence capture timed out", "EVIDENCE_TIMEOUT")),
        Ok(ran) => {
            let stderr = text(&ran.stderr);
            let trimmed = if plant::on(Plant::GitStderrUntrimmed) { &stderr[..] } else { trim(&stderr) };
            if !trimmed.is_empty() {
                return Err(evidence_error(JsStr::from_units(trimmed.to_vec()), "EVIDENCE_GIT_FAILED"));
            }
            Err(evidence_error(
                node::command_failed(args, &String::from_utf16_lossy(&stderr)),
                "EVIDENCE_GIT_FAILED",
            ))
        }
    }
}

fn run_ok(cwd: &[u16], args: &[Vec<u16>]) -> Result<Ran, Thrown> {
    match run(cwd, args, false)? {
        Outcome::Ok(ran) => Ok(ran),
        Outcome::Failed => Err(evidence_error("Git evidence command failed", "EVIDENCE_GIT_FAILED")),
    }
}

/// `asString(value)` of a JavaScript value: its trimmed text when it is a string with any, else empty.
pub fn as_string(value: &devryan_js_layer::js::Value) -> Vec<u16> {
    match value {
        devryan_js_layer::js::Value::String(text) => trim(text.units()).to_vec(),
        _ => Vec::new(),
    }
}

/// A checkpoint's two commits and folder, as `getDiff` hands them to the git runtime.
pub struct Commits<'a> {
    pub directory: &'a devryan_js_layer::js::Value,
    pub before: &'a devryan_js_layer::js::Value,
    pub after: &'a devryan_js_layer::js::Value,
}

impl Commits<'_> {
    /// `path.resolve(asString(directory))`, `asString(before)`, `asString(after)`.
    fn read(&self) -> (Vec<u16>, Vec<u16>, Vec<u16>) {
        (resolve(&as_string(self.directory), &[]), as_string(self.before), as_string(self.after))
    }
}

/// `diffSummary`: `git diff --find-renames --numstat -z <before> <after>`'s output.
pub fn diff_summary(commits: &Commits<'_>) -> Result<Vec<u16>, Thrown> {
    let (directory, before, after) = commits.read();
    if before.is_empty() || after.is_empty() {
        return Err(evidence_error("beforeCommit and afterCommit are required", "EVIDENCE_INPUT_INVALID"));
    }
    let mut args = vec![arg("diff")];
    if !plant::on(Plant::RenamesNotFound) {
        args.push(arg("--find-renames"));
    }
    args.extend([arg("--numstat"), arg("-z"), before, after]);
    Ok(text(&run_ok(&directory, &args)?.stdout))
}

/// `diffFile`: the file's patch (`--binary`, `--no-ext-diff`), the old path first for a rename.
pub fn diff_file(commits: &Commits<'_>, file: &[u16], before_file: &devryan_js_layer::js::Value) -> Result<Vec<u16>, Thrown> {
    let (directory, before, after) = commits.read();
    let file = trim(file).to_vec();
    let mut before_file = as_string(before_file);
    if before_file.is_empty() {
        before_file = file.clone();
    }
    if before.is_empty() || after.is_empty() || file.is_empty() {
        return Err(evidence_error("beforeCommit, afterCommit, and file are required", "EVIDENCE_INPUT_INVALID"));
    }
    let mut args = vec![
        arg("diff"),
        arg("--find-renames"),
        arg("--binary"),
        arg("--no-ext-diff"),
        before,
        after,
        arg("--"),
    ];
    if before_file != file && !plant::on(Plant::OldPathDropped) {
        args.push(before_file);
    }
    args.push(file);
    Ok(text(&run_ok(&directory, &args)?.stdout))
}

/// `fileMetadata`'s answer.
pub struct Metadata {
    pub size: f64,
    pub before_size: Option<f64>,
    pub after_size: Option<f64>,
    pub sha256: String,
}

/// `inspectSpec(spec)`'s first child, `cat-file -e`, started (the two sides' are started in order, as
/// `Promise.all` calls them).
fn start_exists(directory: &[u16], spec: &[u16]) -> (Vec<Vec<u16>>, Result<node::Started, NodeError>) {
    let args = vec![arg("cat-file"), arg("-e"), spec.to_vec()];
    let started = node::start(directory, &args, Stdin::EndedPipe, EVIDENCE_TIMEOUT);
    (args, started)
}

/// The rest of `inspectSpec(spec)`: the `cat-file -e` waited for, then (it exists) `cat-file -s`, `parseInt(…, 10) || 0`.
fn inspect_spec(directory: &[u16], spec: &[u16], (args, started): (Vec<Vec<u16>>, Result<node::Started, NodeError>)) -> Result<Option<f64>, Thrown> {
    if let Outcome::Failed = outcome(started.and_then(node::Started::finish), &args, true)? {
        return Ok(None);
    }
    let size = run_ok(directory, &[arg("cat-file"), arg("-s"), spec.to_vec()])?;
    Ok(Some(parse_int(trim(&text(&size.stdout)))))
}

/// `Number.parseInt(text, 10) || 0` of a trimmed text.
pub fn parse_int(text: &[u16]) -> f64 {
    let (negative, digits) = match text.first() {
        Some(&unit) if unit == u16::from(b'-') => (true, &text[1..]),
        Some(&unit) if unit == u16::from(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let end = digits
        .iter()
        .position(|unit| !(u16::from(b'0')..=u16::from(b'9')).contains(unit))
        .unwrap_or(digits.len());
    if end == 0 {
        return 0.0;
    }
    let value: f64 = String::from_utf16_lossy(&digits[..end]).parse().unwrap_or(0.0);
    let value = if negative { -value } else { value };
    if value == 0.0 { 0.0 } else { value }
}

/// `fileMetadata`: the sizes of the file on both sides (both chains at once), the side to describe (after, else
/// before), its object (`rev-parse`, unused by the answer), and the SHA-256 of its bytes (`cat-file blob`).
pub fn file_metadata(commits: &Commits<'_>, file: &[u16], before_file: &devryan_js_layer::js::Value) -> Result<Metadata, Thrown> {
    let (directory, before, after) = commits.read();
    let file = trim(file).to_vec();
    let mut before_file = as_string(before_file);
    if before_file.is_empty() {
        before_file = file.clone();
    }
    if before.is_empty() || after.is_empty() || file.is_empty() {
        return Err(evidence_error("beforeCommit, afterCommit, and file are required", "EVIDENCE_INPUT_INVALID"));
    }
    let spec = |commit: &[u16], path: &[u16]| {
        let mut out = commit.to_vec();
        out.push(u16::from(b':'));
        out.extend_from_slice(path);
        out
    };
    let before_spec = spec(&before, &before_file);
    let after_spec = spec(&after, &file);
    let before_exists = start_exists(&directory, &before_spec);
    let after_exists = start_exists(&directory, &after_spec);
    let (before_state, after_state) = std::thread::scope(|scope| {
        let side = scope.spawn(|| inspect_spec(&directory, &before_spec, before_exists));
        let after_state = inspect_spec(&directory, &after_spec, after_exists);
        (side.join().unwrap_or(Ok(None)), after_state)
    });
    // Promise.all: the first rejection in argument order once both have settled here.
    let before_state = before_state?;
    let after_state = after_state?;
    let selected = if plant::on(Plant::MetadataBeforeFirst) {
        before_state.map(|size| (&before_spec, size)).or(after_state.map(|size| (&after_spec, size)))
    } else {
        after_state.map(|size| (&after_spec, size)).or(before_state.map(|size| (&before_spec, size)))
    };
    let Some((selected_spec, size)) = selected else {
        return Err(evidence_error("Evidence file is missing from both checkpoints", "EVIDENCE_FILE_NOT_FOUND"));
    };
    run_ok(&directory, &[arg("rev-parse"), selected_spec.clone()])?;
    let sha256 = blob_sha256(&directory, selected_spec)?;
    Ok(Metadata {
        size,
        before_size: before_state,
        after_size: after_state,
        sha256,
    })
}

/// `spawn('git', ['cat-file', 'blob', spec], { stdio: ['ignore', 'pipe', 'pipe'] })` hashed: a spawn that fails at
/// once is thrown as Node threw it; one reported later is an `EvidenceGitError`; a failed exit rejects with the
/// untrimmed stderr.
fn blob_sha256(directory: &[u16], spec: &[u16]) -> Result<String, Thrown> {
    let stdin = if plant::on(Plant::BlobStdinPipe) { Stdin::EndedPipe } else { Stdin::Ignore };
    let ran = match node::git(directory, &[arg("cat-file"), arg("blob"), spec.to_vec()], stdin, EVIDENCE_TIMEOUT) {
        Ok(ran) => ran,
        Err(NodeError { message, code }) => {
            let reported = message.starts_with("spawn git ");
            return Err(if reported {
                evidence_error(message, "EVIDENCE_GIT_FAILED")
            } else {
                Thrown::coded(message, &code)
            });
        }
    };
    if ran.killed {
        return Err(evidence_error("Git evidence metadata timed out", "EVIDENCE_TIMEOUT"));
    }
    if ran.failed() {
        let stderr = text(&ran.stderr);
        return Err(if stderr.is_empty() {
            evidence_error("Git evidence metadata failed", "EVIDENCE_GIT_FAILED")
        } else {
            evidence_error(JsStr::from_units(stderr), "EVIDENCE_GIT_FAILED")
        });
    }
    let hex = devryan_plans_store::sha256::hex(&devryan_plans_store::sha256::digest(&ran.stdout));
    Ok(if plant::on(Plant::Sha256Uppercase) { hex.to_ascii_uppercase() } else { hex })
}

/// `deleteRef({ directory, ref })`: refused (no child) unless the trimmed ref starts with the evidence prefix; the
/// raw ref is deleted with `git update-ref -d` in `path.resolve(directory)`. Its failure is the caller's to ignore.
pub fn delete_ref(directory: &devryan_js_layer::js::Value, reference: &devryan_js_layer::js::Value) -> Result<(), Thrown> {
    let trimmed = as_string(reference);
    if !plant::on(Plant::RefPrefixUnchecked) && !trimmed.starts_with(&units(REF_PREFIX)) {
        return Err(evidence_error("Evidence ref is invalid", "EVIDENCE_REF_INVALID"));
    }
    let raw = match reference {
        devryan_js_layer::js::Value::String(text) if !plant::on(Plant::RefTrimmedArg) => text.units().to_vec(),
        _ => trimmed,
    };
    // path.resolve(directory): the record's directory is a string (validateEvidenceRecord).
    let directory = match directory {
        devryan_js_layer::js::Value::String(text) => text.units().to_vec(),
        other => other.to_js_string().into_units(),
    };
    run_ok(&resolve(&directory, &[]), &[arg("update-ref"), arg("-d"), raw])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirnames() {
        let d = |text: &str| String::from_utf16(&dirname(&units(text))).unwrap();
        assert_eq!(d("/a/b/.git"), "/a/b");
        assert_eq!(d("/a/b/"), "/a");
        assert_eq!(d("/a"), "/");
        assert_eq!(d("/"), "/");
        assert_eq!(d("//a"), "//");
    }

    #[test]
    fn resolves() {
        let r = |from: &str, to: &str| String::from_utf16(&resolve(&units(from), &units(to))).unwrap();
        assert_eq!(r("/a/b", ".git"), "/a/b/.git");
        assert_eq!(r("/a/b", "/c/.git/"), "/c/.git");
        assert_eq!(r("/a/b/", "../.git"), "/a/.git");
        assert_eq!(r("//a//b/", ""), "/a/b");
        assert_eq!(r("/", ""), "/");
        assert!(r("rel", "").ends_with("/rel"));
    }

    #[test]
    fn parse_ints() {
        assert_eq!(parse_int(&units("123")), 123.0);
        assert_eq!(parse_int(&units("12ab")), 12.0);
        assert_eq!(parse_int(&units("")), 0.0);
        assert_eq!(parse_int(&units("x")), 0.0);
        assert_eq!(parse_int(&units("-0")), 0.0);
    }
}
