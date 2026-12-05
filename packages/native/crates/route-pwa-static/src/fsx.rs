//! Node's `fs.promises` calls the settings runtime and the project icon store make, on JavaScript path strings:
//! a failure is `Err(Failure)` carrying whether its code was ENOENT (the callers only ever test that code).

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use crate::pathjs;

/// A rejected call: `enoent` when its code is `ENOENT`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub enoent: bool,
}

pub type Result<T> = std::result::Result<T, Failure>;

/// A failure that is not ENOENT (a thrown error of another kind).
pub const THROWN: Failure = Failure { enoent: false };

fn os(path: &[u16]) -> Result<PathBuf> {
    // A NUL in a path is Node's ERR_INVALID_ARG_VALUE: a throw.
    pathjs::to_os(path).ok_or(THROWN)
}

fn failure(error: &std::io::Error) -> Failure {
    Failure {
        enoent: error.kind() == ErrorKind::NotFound,
    }
}

/// `fsPromises.readFile(path)`.
pub fn read(path: &[u16]) -> Result<Vec<u8>> {
    fs::read(os(path)?).map_err(|error| failure(&error))
}

/// `fsPromises.writeFile(path, bytes)` (mode 0666 before the umask).
pub fn write(path: &[u16], bytes: &[u8]) -> Result<()> {
    let target = os(path)?;
    devryan_route_common::fsjs::write_file(&target.to_string_lossy(), bytes, 0o666).map_err(|_| THROWN)?;
    Ok(())
}

/// `fsPromises.mkdir(path, { recursive: true })`.
pub fn mkdir_recursive(path: &[u16]) -> Result<()> {
    fs::create_dir_all(os(path)?).map_err(|error| failure(&error))
}

/// `fsPromises.rename(from, to)`.
pub fn rename(from: &[u16], to: &[u16]) -> Result<()> {
    fs::rename(os(from)?, os(to)?).map_err(|error| failure(&error))
}

/// `fsPromises.rm(path, { force: true })`: a missing path is no error; a folder is (no `recursive`).
pub fn rm_force(path: &[u16]) -> Result<()> {
    let target = os(path)?;
    match fs::symlink_metadata(&target) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(failure(&error)),
        Ok(meta) if meta.is_dir() => Err(THROWN),
        Ok(_) => match fs::remove_file(&target) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(failure(&error)),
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

/// `fsPromises.access(path)` (F_OK: the path, links followed, exists).
pub fn access(path: &[u16]) -> Result<()> {
    fs::metadata(os(path)?).map(|_| ()).map_err(|error| failure(&error))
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
