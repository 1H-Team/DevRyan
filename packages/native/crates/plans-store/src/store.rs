//! `resolveSessionPlanRevision`, `readPlanRevision` and `writePlanRevision`
//! of `packages/web/server/lib/plans/revisions.js`, step for step: the same
//! file-system calls in the same order, the same names, modes, contents,
//! error codes and messages, and the lock of `withCrossProcessFileLock`
//! (the ledger's port, `crate::atomic`).
//!
//! Everything the JavaScript lets a caller inject is injectable: the file
//! system (`fsApi`, here [`PlanFs`]), `authorize` and `observe`
//! ([`WriteHooks`]); the lock's environment is the ledger's `Env`.
#![forbid(unsafe_code)]
// `Error` carries what the JavaScript's thrown errors carry (a plan error's
// status and version, a file-system error's errno, syscall and paths); the
// storage core is not a hot path, so it is returned unboxed.
#![allow(clippy::result_large_err)]

use std::time::Instant;

use ledger_core::js::JsStr;

use crate::atomic::{self, Env, FileHandle, Fs, LockOptions, RealFs};
use crate::fs::{self as nodefs, OpenFlags, Stat};
use crate::path;
use crate::sha256;
use crate::text::{
    Input, create_project_id_from_path, from_path_text, is_absolute, normalize_path, relative, resolve_plan_project_storage_id, sanitize_plan_path_segment,
    to_path_text, trim,
};

/// `MAX_PLAN_BYTES`: 256 KiB.
pub const MAX_PLAN_BYTES: usize = 256 * 1024;
/// Node's `kReadFileUnknownBufferLength`: a file whose size reads 0 is read
/// in chunks of this many bytes.
const READ_UNKNOWN_CHUNK: usize = 64 * 1024;

/// A thrown error as the JavaScript's caller sees it: `statusCode`, `code`
/// and `message` of a `planError` (with `version` on a conflict), or a
/// file-system error's `code`, `errno`, `syscall`, `path`, `dest` and
/// `message`, or what `authorize` threw.
#[derive(Clone, Debug, PartialEq)]
pub struct Error {
    pub status_code: Option<u16>,
    pub code: String,
    pub message: String,
    pub version: Option<String>,
    pub errno: Option<i32>,
    pub syscall: Option<&'static str>,
    pub path: Option<String>,
    pub dest: Option<String>,
}

impl Error {
    /// `planError(statusCode, code, message = code)`.
    pub fn plan(status_code: u16, code: &str, message: &str) -> Error {
        Error {
            status_code: Some(status_code),
            code: code.to_owned(),
            message: message.to_owned(),
            version: None,
            errno: None,
            syscall: None,
            path: None,
            dest: None,
        }
    }
}

impl From<nodefs::Error> for Error {
    fn from(error: nodefs::Error) -> Error {
        Error {
            status_code: None,
            code: error.code,
            message: error.message,
            version: None,
            errno: error.errno,
            syscall: error.syscall,
            path: error.path,
            dest: error.dest,
        }
    }
}

/// `routeError(statusCode, message)`.
fn route_error(status_code: u16, message: &str) -> Error {
    Error::plan(status_code, "plan_identity_invalid", message)
}

fn missing() -> Error {
    Error::plan(404, "plan_revision_missing", "Plan revision not found")
}

/// What `resolveSessionPlanRevision` returns, and what the other two take.
#[derive(Clone, Debug, PartialEq)]
pub struct Revision {
    pub data_directory: JsStr,
    pub directory: JsStr,
    pub path: JsStr,
}

/// The arguments of `resolveSessionPlanRevision` (`path` is `path.posix`).
#[derive(Clone, Debug, PartialEq)]
pub struct ResolveInput {
    pub data_directory: Input,
    pub directory: Input,
    pub session_created: Input,
    pub session_slug: Input,
    pub source_message_id: Input,
}

/// `/^[A-Za-z0-9_-]{1,200}$/`.
fn is_session_id(units: &[u16]) -> bool {
    (1..=200).contains(&units.len()) && units.iter().all(|unit| matches!(*unit, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x5f | 0x2d))
}

/// `resolveSessionPlanRevision({ dataDirectory, directory, sessionCreated,
/// sessionSlug, sourceMessageID, path })`.
pub fn resolve_session_plan_revision(input: &ResolveInput) -> Result<Revision, Error> {
    let data_directory = normalize_path(&input.data_directory);
    let directory = normalize_path(&input.directory);
    let created = input.session_created.to_number();
    let slug = sanitize_plan_path_segment(input.session_slug.to_string_or_empty().units());
    let source_id = trim(input.source_message_id.to_string_or_empty().units()).to_vec();

    let data_text = to_path_text(&data_directory);
    if data_directory.is_empty() || !is_absolute(&data_text) {
        return Err(route_error(500, "Plan storage is unavailable"));
    }
    if directory.is_empty() || !is_absolute(&to_path_text(&directory)) {
        return Err(route_error(400, "Plan directory must be an absolute path"));
    }
    if !created.is_finite() || created <= 0.0 || created.trunc() != created {
        return Err(route_error(400, "Plan session creation time is invalid"));
    }
    if slug.is_empty() {
        return Err(route_error(400, "Plan session slug is invalid"));
    }
    if !is_session_id(&source_id) {
        return Err(route_error(400, "Plan source message ID is invalid"));
    }

    let project_id = resolve_plan_project_storage_id(&sanitize_plan_path_segment(JsStr::from(create_project_id_from_path(&directory)).units()));
    if project_id.is_empty() {
        return Err(route_error(400, "Plan project identity is invalid"));
    }

    let plans_directory = path::join(&[&data_text, "projects", &project_id, "plans"]);
    let source_id = String::from_utf16_lossy(&source_id);
    let file_name = format!("{}-{slug}-{source_id}.md", ledger_core::js::number_to_string(created.trunc()));
    Ok(Revision {
        data_directory,
        directory: from_path_text(&plans_directory),
        path: from_path_text(&path::join(&[&plans_directory, &file_name])),
    })
}

/// An open plan file as `fs.promises.open` returns it, with the calls
/// `readPlanRevision` makes on it.
pub trait ReadHandle {
    /// `filehandle.stat()`.
    fn stat(&mut self) -> nodefs::Result<Stat>;
    /// `filehandle.readFile()` (Node's `readFileHandle`).
    fn read_file(&mut self) -> nodefs::Result<Vec<u8>>;
    /// `filehandle.close()`.
    fn close(&mut self) -> nodefs::Result<()>;
}

/// The calls of `fsApi` the storage core makes, besides the lock's
/// (`atomic::Fs`), with Node's semantics.
pub trait PlanFs: Fs {
    /// `realpath(path)`.
    fn realpath(&self, path: &str) -> nodefs::Result<String>;
    /// `lstat(path)`.
    fn lstat(&self, path: &str) -> nodefs::Result<Stat>;
    /// `mkdir(path)`: one directory, mode 0o777.
    fn mkdir(&self, path: &str) -> nodefs::Result<()>;
    /// `open(path, flags)` with a numeric `flags` and the default mode.
    fn open_flags(&self, path: &str, flags: i32) -> nodefs::Result<Box<dyn ReadHandle + '_>>;
}

/// The real file system, through the ledger's `fs`.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealPlanFs;

/// A descriptor `RealPlanFs::open_flags` opened.
struct RealReadHandle {
    fd: i32,
}

impl ReadHandle for RealReadHandle {
    fn stat(&mut self) -> nodefs::Result<Stat> {
        nodefs::fstat(self.fd)
    }

    /// `readFileHandle`: a size from `fstat`; a regular file of that size is
    /// read in one `read` of that many bytes (a short read ends it), a size
    /// of 0 reads 64 KiB chunks until the end.
    fn read_file(&mut self) -> nodefs::Result<Vec<u8>> {
        let stat = nodefs::fstat(self.fd)?;
        let size = if stat.is_file() { stat.size as usize } else { 0 };
        if size > 0 {
            return nodefs::read(self.fd, size, None);
        }
        let mut out = Vec::new();
        loop {
            let chunk = nodefs::read(self.fd, READ_UNKNOWN_CHUNK, None)?;
            if chunk.is_empty() {
                return Ok(out);
            }
            out.extend_from_slice(&chunk);
        }
    }

    fn close(&mut self) -> nodefs::Result<()> {
        if self.fd < 0 {
            return Ok(());
        }
        let fd = self.fd;
        self.fd = -1;
        nodefs::close(fd)
    }
}

impl Drop for RealReadHandle {
    fn drop(&mut self) {
        let _ = ReadHandle::close(self);
    }
}

impl Fs for RealPlanFs {
    fn mkdir_recursive(&self, path: &str, mode: u32) -> nodefs::Result<()> {
        RealFs.mkdir_recursive(path, mode)
    }
    fn readdir(&self, path: &str) -> nodefs::Result<Vec<nodefs::DirEntry>> {
        RealFs.readdir(path)
    }
    fn stat(&self, path: &str) -> nodefs::Result<Stat> {
        RealFs.stat(path)
    }
    fn rm_force(&self, path: &str) -> nodefs::Result<()> {
        RealFs.rm_force(path)
    }
    fn open(&self, path: &str, flags: OpenFlags, mode: u32) -> nodefs::Result<Box<dyn FileHandle + '_>> {
        RealFs.open(path, flags, mode)
    }
    fn rename(&self, from: &str, to: &str) -> nodefs::Result<()> {
        RealFs.rename(from, to)
    }
    fn chmod(&self, path: &str, mode: u32) -> nodefs::Result<()> {
        RealFs.chmod(path, mode)
    }
    fn link(&self, from: &str, to: &str) -> nodefs::Result<()> {
        RealFs.link(from, to)
    }
    fn unlink(&self, path: &str) -> nodefs::Result<()> {
        RealFs.unlink(path)
    }
    fn read_file_utf8(&self, path: &str) -> nodefs::Result<JsStr> {
        RealFs.read_file_utf8(path)
    }
}

impl PlanFs for RealPlanFs {
    fn realpath(&self, path: &str) -> nodefs::Result<String> {
        nodefs::realpath(path)
    }
    fn lstat(&self, path: &str) -> nodefs::Result<Stat> {
        nodefs::lstat(path)
    }
    fn mkdir(&self, path: &str) -> nodefs::Result<()> {
        nodefs::mkdir(path, 0o777)
    }
    fn open_flags(&self, path: &str, flags: i32) -> nodefs::Result<Box<dyn ReadHandle + '_>> {
        Ok(Box::new(RealReadHandle {
            fd: nodefs::open_raw(path, flags, 0o666)?,
        }))
    }
}

/// The flags `readPlanRevision` opens with: `O_RDONLY | O_NOFOLLOW`.
pub fn read_flags() -> i32 {
    libc::O_RDONLY | libc::O_NOFOLLOW
}

/// A JavaScript path string as the file system receives it (UTF-8, lone
/// surrogates as U+FFFD).
fn os(text: &JsStr) -> String {
    text.to_string_lossy()
}

/// `assertDirectory(revision, fsApi)` for `data_directory` and `directory`.
fn assert_directory(data_directory: &JsStr, directory: &JsStr, fs: &dyn PlanFs) -> Result<(), Error> {
    let root = fs.realpath(&os(data_directory))?;
    let real = fs.realpath(&os(directory))?;
    let relative = relative(&to_path_text(data_directory), &to_path_text(directory));
    let expected = from_path_text(&path::join(&[&to_path_text(&JsStr::from(root.as_str())), &relative]));
    if relative.starts_with("..") || is_absolute(&relative) || expected != *real.as_str() {
        return Err(Error::plan(409, "plan_path_unsafe", "The canonical plan directory must not be a symlink"));
    }
    Ok(())
}

/// What `readPlanRevision` resolves to.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanRead {
    pub path: JsStr,
    pub content: JsStr,
    pub version: String,
}

/// `versionOf(bytes)`: the SHA-256 of the bytes in hex.
pub fn version_of(bytes: &[u8]) -> String {
    sha256::hex(&sha256::digest(bytes))
}

/// `readPlanRevision(revision, { fsApi })`.
pub fn read_plan_revision(revision: &Revision, fs: &dyn PlanFs) -> Result<PlanRead, Error> {
    match read_inner(revision, fs) {
        Err(error) if error.code == "ENOENT" => Err(missing()),
        other => other,
    }
}

fn read_inner(revision: &Revision, fs: &dyn PlanFs) -> Result<PlanRead, Error> {
    assert_directory(&revision.data_directory, &revision.directory, fs)?;
    let stat = fs.lstat(&os(&revision.path))?;
    if !stat.is_file() || stat.is_symbolic_link() {
        return Err(Error::plan(409, "plan_path_unsafe", "The canonical plan path is not a regular file"));
    }
    let directory = fs.realpath(&os(&revision.directory))?;
    let real = fs.realpath(&os(&revision.path))?;
    let expected = from_path_text(&path::join(&[
        &to_path_text(&JsStr::from(directory.as_str())),
        &path::basename(&to_path_text(&revision.path)),
    ]));
    if expected != *real.as_str() {
        return Err(Error::plan(409, "plan_path_unsafe", "Plan revision escapes its project"));
    }
    let mut handle = fs.open_flags(&os(&revision.path), read_flags())?;
    let outcome = (|| -> Result<PlanRead, Error> {
        let opened = handle.stat()?;
        if !opened.is_file() || opened.size as usize > MAX_PLAN_BYTES {
            return Err(Error::plan(413, "plan_text_too_large", "Plan revision exceeds 256 KiB"));
        }
        let bytes = handle.read_file()?;
        if bytes.len() > MAX_PLAN_BYTES {
            return Err(Error::plan(413, "plan_text_too_large", "plan_text_too_large"));
        }
        Ok(PlanRead {
            path: revision.path.clone(),
            content: JsStr::from_utf8_lossy(&bytes),
            version: version_of(&bytes),
        })
    })();
    handle.close()?;
    outcome
}

/// The options of `writePlanRevision` besides the hooks and `fsApi`.
#[derive(Clone, Debug, PartialEq)]
pub struct WriteRequest {
    pub text: Input,
    pub expected_version: Input,
    /// `create` (the JavaScript reads its truthiness).
    pub create: bool,
}

/// What `writePlanRevision` resolves to: `{ path, created }` or `{ path, saved: true }`, and `version`.
#[derive(Clone, Debug, PartialEq)]
pub enum WriteKind {
    /// `created: false`: the plan already existed.
    Existing,
    /// `created: true`.
    Created,
    /// `saved: true`.
    Saved,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WriteOutcome {
    pub path: JsStr,
    pub kind: WriteKind,
    pub version: String,
}

/// One `observe({ stage, elapsedMs, waitMs, holdMs })` call.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub stage: &'static str,
    pub elapsed_ms: f64,
    pub wait_ms: f64,
    pub hold_ms: Option<f64>,
}

/// `authorize` and `observe` of `writePlanRevision`.
pub trait WriteHooks {
    /// `authorize()`: called under the lock, before reading and before the rename.
    fn authorize(&mut self) -> Result<(), Error> {
        Ok(())
    }
    /// `observe(mark)`: whatever it does is ignored.
    fn observe(&mut self, _mark: &Mark) {}
}

/// The default hooks: `async () => {}` and `() => {}`.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoHooks;

impl WriteHooks for NoHooks {}

/// `validatePlanText(text)`: the text's UTF-8 (`Buffer.from(text)`).
fn validate_plan_text(text: &Input) -> Result<Vec<u8>, Error> {
    let Input::String(text) = text else {
        return Err(Error::plan(400, "plan_text_required", "Plan Markdown must not be blank"));
    };
    if trim(text.units()).is_empty() {
        return Err(Error::plan(400, "plan_text_required", "Plan Markdown must not be blank"));
    }
    let bytes = text.to_utf8();
    if bytes.len() > MAX_PLAN_BYTES {
        return Err(Error::plan(413, "plan_text_too_large", "Plan Markdown exceeds 256 KiB"));
    }
    Ok(bytes)
}

/// `/^[a-f0-9]{64}$/`.
fn is_version(units: &[u16]) -> bool {
    units.len() == 64 && units.iter().all(|unit| matches!(*unit, 0x30..=0x39 | 0x61..=0x66))
}

/// `performance.now()` marks of one write and the hooks they go to.
struct Marker<'a> {
    hooks: &'a mut dyn WriteHooks,
    started: Instant,
    acquired: Option<Instant>,
}

/// `Math.round` of a non-negative number.
fn round(value: f64) -> f64 {
    (value + 0.5).floor()
}

impl Marker<'_> {
    fn mark(&mut self, stage: &'static str) {
        let now = Instant::now();
        let ms = |from: Instant, to: Instant| to.duration_since(from).as_secs_f64() * 1000.0;
        let mark = Mark {
            stage,
            elapsed_ms: round(ms(self.started, now)),
            wait_ms: round(ms(self.started, self.acquired.unwrap_or(now))),
            hold_ms: self.acquired.map(|acquired| round(ms(acquired, now))),
        };
        self.hooks.observe(&mark);
    }
}

/// `writePlanRevision(revision, { text, expectedVersion, create, authorize, fsApi, observe })`.
pub fn write_plan_revision(
    revision: &Revision,
    request: &WriteRequest,
    fs: &dyn PlanFs,
    env: &mut dyn Env,
    hooks: &mut dyn WriteHooks,
) -> Result<WriteOutcome, Error> {
    let bytes = validate_plan_text(&request.text)?;
    let create = request.create;
    let expected = match &request.expected_version {
        Input::String(text) => Some(text.units()),
        _ => None,
    };
    if !create && expected.is_none_or(|units| units.is_empty()) {
        return Err(Error::plan(428, "plan_version_required", "Read the plan before updating it"));
    }
    if !create && !expected.is_some_and(is_version) {
        return Err(Error::plan(400, "plan_version_invalid", "plan_version_invalid"));
    }
    if create {
        let mut directory = to_path_text(&revision.data_directory);
        let relative = relative(&directory, &to_path_text(&revision.directory));
        for segment in relative.split('/') {
            directory = path::join(&[&directory, segment]);
            let made = from_path_text(&directory);
            if let Err(error) = fs.mkdir(&os(&made))
                && error.code != "EEXIST"
            {
                return Err(error.into());
            }
            assert_directory(&revision.data_directory, &made, fs)?;
        }
    }
    match assert_directory(&revision.data_directory, &revision.directory, fs) {
        Err(error) if error.code == "ENOENT" => return Err(missing()),
        Err(error) => return Err(error),
        Ok(()) => {}
    }
    let mut marker = Marker {
        hooks,
        started: Instant::now(),
        acquired: None,
    };
    marker.mark("lock_wait");
    let lock_path = format!("{}.lock", os(&revision.path));
    let locked = atomic::with_cross_process_file_lock(&lock_path, &LockOptions::default(), fs, env, |env| {
        Ok(locked_write(revision, create, expected, &bytes, fs, env, &mut marker))
    });
    marker.mark("lock_settled");
    locked.map_err(Error::from)?
}

/// The lock's callback.
fn locked_write(
    revision: &Revision,
    create: bool,
    expected: Option<&[u16]>,
    bytes: &[u8],
    fs: &dyn PlanFs,
    env: &mut dyn Env,
    marker: &mut Marker<'_>,
) -> Result<WriteOutcome, Error> {
    marker.acquired = Some(Instant::now());
    marker.mark("lock_acquired");
    marker.hooks.authorize()?;
    marker.mark("locked_authorized");
    let current = match read_plan_revision(revision, fs) {
        Ok(current) => Some(current),
        Err(error) if create && error.code == "plan_revision_missing" => None,
        Err(error) => return Err(error),
    };
    if let (true, Some(current)) = (create, &current) {
        return Ok(WriteOutcome {
            path: revision.path.clone(),
            kind: WriteKind::Existing,
            version: current.version.clone(),
        });
    }
    if let (false, Some(current)) = (create, &current)
        && Some(JsStr::from(current.version.as_str()).units()) != expected
    {
        let mut error = Error::plan(409, "plan_version_conflict", "The saved plan changed; reload before saving");
        error.version = Some(current.version.clone());
        return Err(error);
    }
    let version = version_of(bytes);
    let temporary = format!("{}.{}.tmp", os(&revision.path), env.random_uuid()?);
    let mut handle: Option<Box<dyn FileHandle + '_>> = None;
    let outcome = (|| -> Result<(), Error> {
        handle = Some(fs.open(&temporary, OpenFlags::WriteExclusive, 0o600)?);
        let open = handle.as_mut().expect("opened above");
        open.write_file(bytes)?;
        open.sync()?;
        open.close()?;
        handle = None;
        assert_directory(&revision.data_directory, &revision.directory, fs)?;
        marker.mark("precommit_authorizing");
        marker.hooks.authorize()?;
        marker.mark("precommit_authorized");
        fs.rename(&temporary, &os(&revision.path))?;
        marker.mark("published");
        Ok(())
    })();
    if let Some(mut open) = handle.take() {
        let _ = open.close();
    }
    let _ = fs.unlink(&temporary);
    outcome?;
    Ok(WriteOutcome {
        path: revision.path.clone(),
        kind: if create { WriteKind::Created } else { WriteKind::Saved },
        version,
    })
}
