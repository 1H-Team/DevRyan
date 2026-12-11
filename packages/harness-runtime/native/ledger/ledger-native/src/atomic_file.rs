//! `writeFileAtomic` and `cleanupStaleAtomicFiles` of `lib/atomic-file.js`
//! (their Unix path) on the job layer, for the ledger's content objects
//! (`putBytes`, plan package L3f). L2 ported the same algorithm as blocking
//! calls (`ledger_io::atomic::write_file_atomic`) for the atomic-file
//! differential; the ledger awaits each file call, so this is the
//! JavaScript's async functions step for step: every step through
//! `observed` (an async function of its own, whose progress callback the
//! ledger never passes), the same calls in the same order, the same
//! temporary name (`<file>.tmp-<pid>-<Date.now()>-<uuid without dashes>`),
//! modes (`0o600` for the file, `0o700` for a directory made), the 24 hour
//! stale temporary age, and the clean-up on a failure (the handle closed,
//! the temporary removed, both errors swallowed, the first error thrown).
//!
//! One JavaScript async function is one `async_fn`, one `await` one
//! `.await`. The Windows branch (the private publication authority) is not
//! ported: the native ledger runs on Unix only.
#![forbid(unsafe_code)]

use std::rc::Rc;

use ledger_core::js::number_to_string;

use crate::host;
use crate::js::{self, Promise, Resolution, async_fn};
use crate::node::fs::{self as nfs, Data, FileHandle, Flags, MkdirOptions, RmOptions};
use crate::node::{code_of, odb};
use crate::value::W;

/// `DEFAULT_STALE_TMP_AGE_MS`.
const STALE_TMP_AGE_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;

/// `observed(phase, action)`: an async function (`report` calls an
/// `onProgress` the ledger never passes, so it does nothing).
fn observed<T: Clone + 'static>(action: Promise<T, W>) -> Promise<T, W> {
    async_fn(async move {
        let result = action.await?;
        Ok(Resolution::Value(result))
    })
}

/// `syncDirectory(fsApi, directory)`: an async function.
fn sync_directory(directory: &str) -> Promise<(), W> {
    let directory = directory.to_owned();
    async_fn(async move {
        let handle = nfs::open(&directory, Flags::Str("r"), None).await?;
        let synced = handle.sync().await;
        // finally
        handle.close().await?;
        synced?;
        Ok(Resolution::Value(()))
    })
}

/// `cleanupStaleAtomicFiles(filePath, { now: Date.now })`: an async
/// function resolving the number of temporaries removed.
pub fn cleanup_stale_atomic_files(file_path: &str) -> Promise<f64, W> {
    let file_path = file_path.to_owned();
    async_fn(async move {
        let directory = odb::dirname(&file_path);
        let prefix = format!("{}.tmp-", basename(&file_path));
        let entries = match nfs::readdir_with_file_types(&directory).await {
            Ok(entries) => entries,
            Err(error) if code_of(&error) == "ENOENT" => return Ok(Resolution::Value(0.0)),
            Err(error) => return Err(error),
        };
        let mut removed = 0.0;
        // port: for-of over an awaited value
        for entry in entries {
            if !entry.is_file() || !entry.name.starts_with(&prefix) {
                continue;
            }
            let candidate = odb::join(&[&directory, &entry.name]);
            let attempt: Result<bool, W> = async {
                let stat = nfs::stat(&candidate, false).await?;
                if host::now() - stat.mtime_ms() < STALE_TMP_AGE_MS {
                    return Ok(false);
                }
                nfs::rm(
                    &candidate,
                    RmOptions {
                        recursive: false,
                        force: true,
                    },
                )
                .await?;
                Ok(true)
            }
            .await;
            match attempt {
                Ok(true) => removed += 1.0,
                Ok(false) => {}
                Err(error) if code_of(&error) == "ENOENT" => {}
                Err(error) => return Err(error),
            }
        }
        Ok(Resolution::Value(removed))
    })
}

/// `path.basename(filePath)` of an absolute POSIX path with no trailing
/// separator (the content object paths the ledger writes).
fn basename(file_path: &str) -> &str {
    file_path.rsplit('/').next().unwrap_or(file_path)
}

/// `writeFileAtomic(filePath, data)` with the ledger's options (mode
/// `0o600`, directory mode `0o700`, `Date.now`, `crypto.randomUUID`): an
/// async function.
pub fn write_file_atomic(file_path: &str, data: Rc<Vec<u8>>) -> Promise<(), W> {
    let file_path = file_path.to_owned();
    async_fn(async move {
        let directory = odb::dirname(&file_path);
        let temporary = format!(
            "{file_path}.tmp-{}-{}-{}",
            std::process::id(),
            number_to_string(host::now().floor()),
            odb::random_uuid().replace('-', "")
        );
        let mut handle: Option<FileHandle> = None;
        observed(nfs::mkdir(
            &directory,
            MkdirOptions {
                recursive: true,
                mode: 0o700,
            },
        ))
        .await?;
        observed(cleanup_stale_atomic_files(&file_path)).await?;
        let steps: Result<(), W> = async {
            let opened = observed(nfs::open(&temporary, Flags::Str("wx"), Some(0o600))).await?;
            handle = Some(opened.clone());
            observed(opened.write_file(&Data::Bytes(data.clone()))).await?;
            observed(opened.sync()).await?;
            observed(opened.close()).await?;
            handle = None;
            observed(nfs::rename(&temporary, &file_path)).await?;
            observed(nfs::chmod(&file_path, 0o600)).await?;
            observed(sync_directory(&directory)).await?;
            Ok(())
        }
        .await;
        if let Err(error) = steps {
            // `await handle?.close().catch(() => undefined)`.
            match &handle {
                Some(open) => {
                    let _ = open.close().catch(|_| Ok(Resolution::Value(()))).await;
                }
                None => {
                    let _ = js::value::<W, W>(W::Undefined).await;
                }
            }
            let _ = nfs::rm(
                &temporary,
                RmOptions {
                    recursive: false,
                    force: true,
                },
            )
            .catch(|_| Ok(Resolution::Value(())))
            .await;
            return Err(error);
        }
        Ok(Resolution::Value(()))
    })
}
