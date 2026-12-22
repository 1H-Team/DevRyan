//! `withCrossProcessFileLock` of `lib/atomic-file.js` (its Unix path) on the
//! job layer, with `publishLock`, `removeObservedLock` and the liveness
//! check, for the ledger's owner lock (plan package L3e). L2 ported the
//! same algorithm as blocking calls (`ledger_io::atomic`) for the lock's
//! differential; the ledger awaits each file call, so this is the
//! JavaScript's async function step for step: the same calls in the same
//! order, the same names (`<lock>.tmp-<pid>-<uuid>`), modes, bytes, retry
//! gap (25 ms, shortened to what is left of the timeout), the 30 s malformed
//! lock age and `LOCK_TIMEOUT`.
//!
//! One JavaScript async function is one `async_fn`, one `await` one
//! `.await`. The owner token is the caller's (`randomToken` of the
//! options); `process.pid` is this process's.
#![forbid(unsafe_code)]

use std::rc::Rc;

use ledger_core::js::JsStr;

use crate::js::{self, Promise, Resolution, async_fn};
use crate::node::fs::{self as nfs, Data, FileHandle, Flags, MkdirOptions, RmOptions};
use crate::node::{code_of, odb};
use crate::signal::Signal;
use crate::value::{JsError, W, js_max, js_min};
use crate::{Ret, WPromise};

/// `DEFAULT_LOCK_RETRY_MS`.
const RETRY_MS: f64 = 25.0;
/// `DEFAULT_MALFORMED_LOCK_STALE_MS`.
const MALFORMED_STALE_MS: f64 = 30_000.0;

/// What `withCrossProcessFileLock` takes of its options here: `timeoutMs`,
/// `signal` and the owner token `randomToken()` gives.
pub struct LockOptions {
    pub timeout_ms: f64,
    pub signal: Option<Signal>,
    pub owner_token: JsStr,
}

fn is_not_found(error: &W) -> bool {
    code_of(error) == "ENOENT"
}

fn lock_timeout() -> W {
    let mut error = JsError::new("Error", "Timed out acquiring cross-process file lock");
    error.set_field("code", W::string("LOCK_TIMEOUT"));
    W::Error(Rc::new(error))
}

/// `${JSON.stringify(owner)}\n`.
fn owner_raw(owner_token: &JsStr, pid: i64, created_at: f64) -> JsStr {
    // port: sync call (JSON.stringify of the owner, no I/O)
    let bytes = ledger_io::atomic::lock_bytes(owner_token, pid, created_at);
    JsStr::from_utf8_lossy(&bytes)
}

/// `parseLockOwner(raw)`'s owner token, or `None` for no owner. A lock
/// nested past the JSON reader's depth is no owner here (L2's documented
/// fail-closed difference; no implementation writes one).
fn parse_owner(raw: &JsStr) -> Option<(JsStr, f64)> {
    // port: sync call (JSON.parse of the text, no I/O)
    match ledger_io::atomic::parse_lock_owner(raw) {
        Ok(Some(owner)) => Some((owner.owner_token, owner.pid)),
        _ => None,
    }
}

/// `isProcessAlive(pid)`: `process.kill(pid, 0)`, synchronous in the
/// JavaScript too.
fn is_process_alive(pid: f64) -> bool {
    // port: sync call (process.kill(pid, 0))
    ledger_io::atomic::is_process_alive(pid)
}

/// `removeObservedLock(fsApi, lockPath, observedRaw, observedOwnerToken)`:
/// an async function resolving whether the lock is gone.
fn remove_observed_lock(
    lock_path: &str,
    observed_raw: JsStr,
    observed_owner_token: Option<JsStr>,
) -> Promise<bool, W> {
    let lock_path = lock_path.to_owned();
    async_fn(async move {
        let body: Result<bool, W> = async {
            let latest_raw = nfs::read_file_utf8(&lock_path).await?;
            let matches = match &observed_owner_token {
                Some(token) => parse_owner(&latest_raw).is_some_and(|(owner, _)| owner == *token),
                None => latest_raw == observed_raw,
            };
            if !matches {
                return Ok(false);
            }
            nfs::unlink(&lock_path).await?;
            Ok(true)
        }
        .await;
        match body {
            Ok(removed) => Ok(Resolution::Value(removed)),
            Err(error) if is_not_found(&error) => Ok(Resolution::Value(true)),
            Err(error) => Err(error),
        }
    })
}

/// `publishLock(fsApi, lockPath, owner)`: an async function.
fn publish_lock(lock_path: &str, raw: JsStr, pid: u32) -> Promise<(), W> {
    let lock_path = lock_path.to_owned();
    async_fn(async move {
        let temporary = format!("{lock_path}.tmp-{pid}-{}", odb::random_uuid());
        let mut handle: Option<FileHandle> = None;
        let body: Result<(), W> = async {
            let opened = nfs::open(&temporary, Flags::Str("wx"), Some(0o600)).await?;
            handle = Some(opened.clone());
            opened.write_file(&Data::Text(raw.clone())).await?;
            opened.sync().await?;
            opened.close().await?;
            handle = None;
            crate::seams::crash_point("owner-lock:before");
            let linked = nfs::link(&temporary, &lock_path).await;
            if linked.is_ok() {
                crate::seams::crash_point("owner-lock:after");
            }
            if let Err(error) = linked {
                // Permission and I/O errors must not silently change publication semantics.
                if !["ENOSYS", "ENOTSUP", "EOPNOTSUPP"].contains(&code_of(&error).as_str()) {
                    return Err(error);
                }
                let fallback = nfs::open(&lock_path, Flags::Str("wx"), Some(0o600)).await?;
                handle = Some(fallback.clone());
                fallback.write_file(&Data::Text(raw.clone())).await?;
                fallback.sync().await?;
            }
            Ok(())
        }
        .await;
        // finally { try { await handle?.close(); } finally { await fsApi.rm(temporary, { force: true }); } }
        let closed = match &handle {
            Some(open) => open.close().await,
            None => js::value::<W, W>(W::Undefined).await.map(|_| ()),
        };
        nfs::rm(
            &temporary,
            RmOptions {
                recursive: false,
                force: true,
            },
        )
        .await?;
        closed?;
        body?;
        Ok(Resolution::Value(()))
    })
}

/// `await callback()`: a value or promise it returns awaited; a throw at
/// once.
// port: inline await (one JavaScript `await` of a call that may throw first)
async fn await_call(called: Ret) -> Result<W, W> {
    match called {
        Ok(resolution) => Promise::resolve(resolution).await,
        Err(reason) => Err(reason),
    }
}

/// `withCrossProcessFileLock(lockPath, callback, options)`: an async
/// function (Unix path). `callback` runs while this process holds the lock;
/// the lock is removed after it settles, by its owner token.
pub fn with_cross_process_file_lock(
    lock_path: &str,
    callback: Box<dyn FnOnce() -> Ret>,
    options: LockOptions,
) -> WPromise {
    let lock_path = lock_path.to_owned();
    async_fn(async move {
        let timeout_ms = js_max(0.0, options.timeout_ms);
        let owner_token = options.owner_token.clone();
        let started_at = crate::host::now();
        let directory = odb::dirname(&lock_path);
        let pid = std::process::id();
        let raw = owner_raw(&owner_token, i64::from(pid), started_at);
        nfs::mkdir(
            &directory,
            MkdirOptions {
                recursive: true,
                mode: 0o700,
            },
        )
        .await?;
        loop {
            if let Some(signal) = &options.signal {
                signal.throw_if_aborted()?;
            }
            let error = match publish_lock(&lock_path, raw.clone(), pid).await {
                Ok(()) => break,
                Err(error) => error,
            };
            if code_of(&error) != "EEXIST" {
                return Err(error);
            }
            // `true`: `continue` (the lock was removed, or it vanished).
            let inspected: Result<bool, W> = async {
                let observed_raw = nfs::read_file_utf8(&lock_path).await?;
                match parse_owner(&observed_raw) {
                    Some((observed_token, observed_pid)) => {
                        if !is_process_alive(observed_pid) {
                            remove_observed_lock(&lock_path, observed_raw, Some(observed_token))
                                .await?;
                            return Ok(true);
                        }
                    }
                    None => {
                        let stat = nfs::stat(&lock_path, false).await?;
                        if crate::host::now() - stat.mtime_ms() >= MALFORMED_STALE_MS {
                            remove_observed_lock(&lock_path, observed_raw, None).await?;
                            return Ok(true);
                        }
                    }
                }
                Ok(false)
            }
            .await;
            match inspected {
                Ok(true) => continue,
                Ok(false) => {}
                Err(inspect_error) if is_not_found(&inspect_error) => continue,
                Err(inspect_error) => return Err(inspect_error),
            }
            if crate::host::now() - started_at >= timeout_ms {
                return Err(lock_timeout());
            }
            let left = timeout_ms - (crate::host::now() - started_at);
            crate::host::sleep::<W>(js_min(RETRY_MS, js_max(1.0, left))).await?;
        }
        // try { options.signal?.throwIfAborted(); return await callback(); }
        let body: Result<W, W> = async {
            if let Some(signal) = &options.signal {
                signal.throw_if_aborted()?;
            }
            await_call(callback()).await
        }
        .await;
        // finally { await removeObservedLock(fsApi, lockPath, `${JSON.stringify(owner)}\n`, ownerToken); }
        remove_observed_lock(&lock_path, raw, Some(owner_token)).await?;
        body.map(Resolution::Value)
    })
}
