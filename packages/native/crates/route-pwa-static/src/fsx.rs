//! Node's `fs.promises` calls the settings runtime and the project icon store make, on JavaScript path strings:
//! a failure is `Err(Failure)` carrying whether its code was ENOENT (the callers only ever test that code) and, where
//! it is known, the thrown error's message (Node's text for the write, rename and mkdir of a settings write).

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use crate::pathjs;

/// A rejected call: `enoent` when its code is `ENOENT`; `message` the thrown error's message when it is known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub enoent: bool,
    pub message: Option<String>,
}

impl Failure {
    /// A thrown error (not ENOENT) with its message.
    pub fn thrown(message: impl Into<String>) -> Self {
        Failure {
            enoent: false,
            message: Some(message.into()),
        }
    }

    /// A failed system call as Node words it (`uvException`).
    fn io(error: &std::io::Error, syscall: &str, path: &[u16]) -> Self {
        Failure {
            enoent: error.kind() == ErrorKind::NotFound,
            message: Some(devryan_route_common::uv::fs_message(error, syscall, Some(&pathjs::lossy(path)))),
        }
    }
}

pub type Result<T> = std::result::Result<T, Failure>;

/// A failure that is not ENOENT (a thrown error of another kind).
pub const THROWN: Failure = Failure { enoent: false, message: None };

fn os(path: &[u16]) -> Result<PathBuf> {
    // A NUL in a path is Node's ERR_INVALID_ARG_VALUE: a throw.
    pathjs::to_os(path).ok_or(THROWN)
}

fn failure(error: &std::io::Error) -> Failure {
    Failure {
        enoent: error.kind() == ErrorKind::NotFound,
        message: None,
    }
}

/// `fsPromises.readFile(path)`.
pub fn read(path: &[u16]) -> Result<Vec<u8>> {
    fs::read(os(path)?).map_err(|error| failure(&error))
}

/// `fsPromises.readFile(path)` with Node's message on failure: an `open` failure names the path, a failed `read` (a
/// folder's EISDIR) does not, as Electron's Node words them (Node 26 names the path in both).
pub fn read_worded(path: &[u16]) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut file = fs::File::open(os(path)?).map_err(|error| Failure::io(&error, "open", path))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|error| Failure {
        enoent: error.kind() == ErrorKind::NotFound,
        message: Some(devryan_route_common::uv::fs_message(&error, "read", None)),
    })?;
    Ok(bytes)
}

/// `fsPromises.writeFile(path, bytes)` (mode 0666 before the umask).
pub fn write(path: &[u16], bytes: &[u8]) -> Result<()> {
    let target = os(path)?;
    devryan_route_common::fsjs::write_file(&target.to_string_lossy(), bytes, 0o666).map_err(Failure::thrown)?;
    Ok(())
}

/// `fsPromises.mkdir(path, { recursive: true })`.
pub fn mkdir_recursive(path: &[u16]) -> Result<()> {
    fs::create_dir_all(os(path)?).map_err(|error| Failure::io(&error, "mkdir", path))
}

/// `fsPromises.rename(from, to)`.
pub fn rename(from: &[u16], to: &[u16]) -> Result<()> {
    fs::rename(os(from)?, os(to)?).map_err(|error| {
        let mut failure = Failure::io(&error, "rename", from);
        failure.message = failure.message.map(|message| format!("{message} -> '{}'", pathjs::lossy(to)));
        failure
    })
}

/// `fsPromises.rm(path, { force: true })`: a missing path is no error; a folder is (no `recursive`). The unlink is
/// tried first (one call for a file or a missing path); only when it fails is the path looked at, to tell a folder.
pub fn rm_force(path: &[u16]) -> Result<()> {
    let target = os(path)?;
    match fs::remove_file(&target) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => match fs::symlink_metadata(&target) {
            Err(lookup) if lookup.kind() == ErrorKind::NotFound => Ok(()),
            Ok(meta) if meta.is_dir() => Err(THROWN),
            _ => Err(failure(&error)),
        },
    }
}

/// `fsPromises.rm(path, { recursive: true, force: true })`.
pub fn rm_recursive(path: &[u16]) -> Result<()> {
    let target = os(path)?;
    match fs::symlink_metadata(&target) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(failure(&error)),
        Ok(meta) if meta.is_dir() => match fs::remove_dir_all(&target) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(failure(&error)),
        },
        Ok(_) => match fs::remove_file(&target) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(failure(&error)),
        },
    }
}

/// `fsPromises.access(path)` (F_OK: the path, links followed, exists), with Node's message on failure (a link to
/// itself: `ELOOP: too many symbolic links encountered, access '<path>'`).
pub fn access(path: &[u16]) -> Result<()> {
    fs::metadata(os(path)?).map(|_| ()).map_err(|error| Failure::io(&error, "access", path))
}

/// One `readdir(path, { withFileTypes: true })` entry: its name and what its directory entry says it is.
pub struct Entry {
    pub name: Vec<u16>,
    pub is_file: bool,
    pub is_dir: bool,
}

/// `fsPromises.readdir(path, { withFileTypes: true })`, in libuv's scandir order (names sorted by bytes).
pub fn read_dir(path: &[u16]) -> Result<Vec<Entry>> {
    use std::os::unix::ffi::OsStrExt;
    let entries = fs::read_dir(os(path)?).map_err(|error| failure(&error))?;
    let mut listed: Vec<(Vec<u8>, bool, bool)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| failure(&error))?;
        let kind = entry.file_type().map_err(|error| failure(&error))?;
        listed.push((entry.file_name().as_bytes().to_vec(), kind.is_file(), kind.is_dir()));
    }
    listed.sort();
    Ok(listed
        .into_iter()
        .map(|(name, is_file, is_dir)| Entry {
            name: devryan_config_text::js::from_utf8(&name),
            is_file,
            is_dir,
        })
        .collect())
}

/// A temporary file name's suffix as the runtime makes it: `${process.pid}-${Date.now()}-${random}`.
pub fn temporary_suffix() -> String {
    let uuid = devryan_route_common::fsjs::random_uuid().replace('-', "");
    format!("{}-{}-{}", std::process::id(), devryan_route_common::fsjs::now_ms() as u64, &uuid[..6])
}
