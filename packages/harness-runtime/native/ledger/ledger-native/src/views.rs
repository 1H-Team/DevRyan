//! The view standbys of `lib/session-mutations.js` as far as plan package
//! L3f (third part) goes: `retire` and `retireView` (`:2059-2063`),
//! `directoryStamps` (`:2068-2083`), `rememberStandby` (`:2114-2141`), the
//! seam method `prewarmView` (`:2151-2189`), and `removeExecutionDirectory`
//! of `lib/execution-cleanup.js` (`:7-20`). `drain` awaits `retiring`
//! (`ledger.rs`).
//!
//! A standby is materialized by copy with the view materializer
//! (`objects.rs`, `copyFile` with `COPYFILE_EXCL | COPYFILE_FICLONE`, as
//! libuv copies), outside any lock, from the last committed tree
//! (`readSnapshot`). Nothing adopts it yet: `takeStandby`,
//! `adoptStandbyView` and `parkView` come with `prepareView` and
//! `cleanupLease`, so a standby's files and directory stamps are kept
//! for them and read by nobody here.
//!
//! One JavaScript async function is one `async_fn`, one `await` one
//! `.await`; `retire`'s `.catch` and `.finally` are the same combinators.
//! The 64-file chunks and every `yieldToEventLoop` are the JavaScript's.
//! The audit table is in the L3f report (part 3).
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use ledger_core::js::JsStr;

use super::super::{Snapshot, body, js, object, permissions, text, valid_id};
use super::{
    Ledger, Mapper, date_now, env_is, list_directory, map_bounded, nullish_or, sync_walks,
};
use crate::WPromise;
use crate::ctx::Ctx;
use crate::git::change_error;
use crate::host;
use crate::iopool::with_execution_io;
use crate::js::{Promise, Resolution, async_fn};
use crate::node::fs::{self as nfs, Flags, MkdirOptions, RmOptions, Stats, constants};
use crate::node::{code_of, odb};
use crate::objects::{Io, create_view_materializer, mutation_stat_stamp};
use crate::value::{W, to_js_string, truthy};

/// `STANDBY_PER_SESSION`.
const STANDBY_PER_SESSION: usize = 4;
/// `STANDBY_LIMIT`.
const STANDBY_LIMIT: usize = 12;
/// `STANDBY_MAX_AGE_MS`.
const STANDBY_MAX_AGE_MS: f64 = 30.0 * 60_000.0;

/// `viewReuse()`: not Windows, and `DEVRYAN_VIEW_REUSE` is not `0`.
fn view_reuse() -> bool {
    !cfg!(windows) && !env_is("DEVRYAN_VIEW_REUSE", "0")
}

/// One parked standby: `{ directory, files, directories, parkedAt }`.
#[derive(Clone)]
pub(super) struct Standby {
    directory: String,
    /// `files`: relative path to `{ entry, stamp }`, in materialization order.
    #[expect(
        dead_code,
        reason = "read by adoptStandbyView, ported with prepareView"
    )]
    files: Rc<Vec<(String, W, String)>>,
    /// `directories`: relative path to the directory's stamp.
    #[expect(
        dead_code,
        reason = "read by adoptStandbyView, ported with prepareView"
    )]
    directories: Rc<Vec<(String, String)>>,
    parked_at: f64,
}

/// The module state: `standbys`, `retiring`, `sweptStandbys`, `prewarms`.
#[derive(Default)]
pub(super) struct Views {
    /// `standbys`: `${root}\0${sessionID}` to its standbys, newest last, in
    /// the `Map`'s insertion order.
    standbys: RefCell<Vec<(JsStr, Vec<Standby>)>>,
    /// `retiring`: the disposals in flight, in insertion order.
    retiring: RefCell<Vec<WPromise>>,
    /// `sweptStandbys`: the roots swept once by this process.
    swept_standbys: RefCell<HashSet<String>>,
    /// `prewarms`: `${root}\0${sessionID}` to the prewarm in flight.
    prewarms: RefCell<Vec<(JsStr, WPromise)>>,
}

/// `` `${root}\0${sessionID}` ``.
fn standby_key(root: &str, session_id: &W) -> JsStr {
    let mut key = js(root);
    key.push_str("\0");
    key.push_units(to_js_string(session_id).units());
    key
}

/// `removeExecutionDirectory(directory)` (`execution-cleanup.js:7-20`): an
/// async function.
fn remove_execution_directory(directory: &str) -> Promise<(), W> {
    let directory = directory.to_owned();
    async_fn(async move {
        let forced = RmOptions {
            recursive: true,
            force: true,
        };
        match nfs::rm(&directory, forced).await {
            Ok(()) => return Ok(Resolution::Value(())),
            // Bun 1.4 reports a read-only subdirectory as ENOTEMPTY on the root instead of EACCES.
            Err(cause) => {
                if !["EACCES", "EPERM", "ENOTEMPTY"].contains(&code_of(&cause).as_str()) {
                    return Err(cause);
                }
            }
        }
        writable(&directory).await?;
        nfs::rm(&directory, forced).await?;
        Ok(Resolution::Value(()))
    })
}

/// `writable(target)` of `removeExecutionDirectory`: an async function.
fn writable(target: &str) -> Promise<(), W> {
    let target = target.to_owned();
    async_fn(async move {
        let stat = nfs::lstat(&target, false)
            .then(
                |stat| Ok(Resolution::Value(Some(stat))),
                |cause| {
                    if code_of(&cause) == "ENOENT" {
                        return Ok(Resolution::Value(None));
                    }
                    Err(cause)
                },
            )
            .await?;
        let Some(stat) = stat.filter(Stats::is_directory) else {
            return Ok(Resolution::Value(()));
        };
        let handle = nfs::open(
            &target,
            Flags::Bits(constants::O_RDONLY | constants::O_DIRECTORY | constants::O_NOFOLLOW),
            None,
        )
        .await?;
        let changed = handle.chmod(stat.mode() as u32 | 0o700).await;
        // finally
        handle.close().await?;
        changed?;
        // port: for-of over an awaited value
        for name in nfs::readdir(&target).await? {
            writable(&odb::join(&[&target, &name])).await?;
        }
        Ok(Resolution::Value(()))
    })
}

/// `lstatEntry(file)`: the synchronous `lstat` (a throw as a rejected
/// promise) when the walks are synchronous, else `fs.lstat`.
fn lstat_entry(file: &str) -> Promise<Option<Stats>, W> {
    if !sync_walks() {
        return nfs::lstat_into(file, true, Some);
    }
    // port: sync call
    match nfs::lstat_sync(file, true) {
        Ok(stat) => crate::js::value(Some(stat)),
        Err(cause) => Promise::reject(cause),
    }
}

/// `directoryStamps(view)`: an async function; the stamps of a view's real
/// directories (never through a link), by relative path, level by level.
fn directory_stamps(view: &str) -> Promise<Rc<Vec<(String, String)>>, W> {
    let view = view.to_owned();
    async_fn(async move {
        let mut stamps: Vec<(String, String)> = Vec::new();
        let mut level = vec![String::new()];
        while !level.is_empty() {
            let mut next = Vec::new();
            for relative in &level {
                let entries = list_directory(&odb::join(&[&view, relative]))?.await?;
                let candidates: Vec<String> = entries
                    .iter()
                    .filter(|entry| {
                        entry.name != ".git" && !entry.is_file() && !entry.is_symbolic_link()
                    })
                    .map(|entry| {
                        if relative.is_empty() {
                            entry.name.clone()
                        } else {
                            format!("{relative}/{}", entry.name)
                        }
                    })
                    .collect();
                let mapper: Mapper<String, Option<Stats>> = {
                    let view = view.clone();
                    Rc::new(move |file: String, _| Ok(lstat_entry(&odb::join(&[&view, &file]))))
                };
                let stats = map_bounded(candidates.clone(), mapper).await?;
                for (index, file) in candidates.iter().enumerate() {
                    let Some(stat) = &stats[index] else { continue };
                    if stat.is_directory() {
                        stamps.push((file.clone(), mutation_stat_stamp(stat)));
                        next.push(file.clone());
                    }
                }
            }
            level = next;
            host::immediate::<W>().await?;
        }
        Ok(Resolution::Value(Rc::new(stamps)))
    })
}

/// What a prewarm's snapshot read materialized: `{ view, files, directories }`.
struct Prepared {
    view: String,
    files: Rc<Vec<(String, W, String)>>,
    directories: Rc<Vec<(String, String)>>,
}

impl Ledger {
    /// `retire(action)`: disposable work off the call path, its failure a
    /// `view_standby` diagnostic, kept in `retiring` until it settles.
    fn retire(self: &Rc<Self>, action: impl FnOnce() -> WPromise) {
        let ledger = self.clone();
        let work = action().then(
            |value| Ok(Resolution::Value(value)),
            move |cause| {
                ledger.diagnostic(object(vec![
                    ("phase", text("view_standby")),
                    ("state", text("failed")),
                    (
                        "code",
                        nullish_or(cause.get("code"), text("view_standby_failed")),
                    ),
                ]));
                Ok(Resolution::Value(W::Undefined))
            },
        );
        self.core.views.retiring.borrow_mut().push(work.clone());
        let (ledger, ours) = (self.clone(), work.clone());
        let _ = work.finally(move || {
            let mut retiring = ledger.core.views.retiring.borrow_mut();
            let before = retiring.len();
            retiring.retain(|known| !known.same(&ours));
            Ok(Resolution::Value(W::Bool(retiring.len() != before)))
        });
    }

    /// `retireView(directory)`.
    fn retire_view(self: &Rc<Self>, directory: &str) {
        let directory = directory.to_owned();
        self.retire(move || {
            remove_execution_directory(&directory).then_ok(|()| Ok(Resolution::Value(W::Undefined)))
        });
    }

    /// The disposals in flight (`...retiring` of `drain`).
    pub(crate) fn retiring(&self) -> Vec<WPromise> {
        self.core.views.retiring.borrow().clone()
    }

    /// `rememberStandby(root, sessionID, standby)`.
    fn remember_standby(self: &Rc<Self>, root: &str, session_id: &W, prepared: Prepared) {
        let parent = odb::join(&[root, "view-standby"]);
        let key = standby_key(root, session_id);
        let mut entries = {
            let mut standbys = self.core.views.standbys.borrow_mut();
            let at = standbys.iter().position(|(known, _)| *known == key);
            at.map(|at| standbys.remove(at).1).unwrap_or_default()
        };
        entries.push(Standby {
            directory: prepared.view,
            files: prepared.files,
            directories: prepared.directories,
            parked_at: date_now(),
        });
        while entries.len() > STANDBY_PER_SESSION {
            let first = entries.remove(0);
            self.retire_view(&first.directory);
        }
        self.core.views.standbys.borrow_mut().push((key, entries));
        let mut total: usize = self
            .core
            .views
            .standbys
            .borrow()
            .iter()
            .map(|(_, list)| list.len())
            .sum();
        // Least recently parked sessions go first; expired standbys are never adopted.
        let mut at = 0;
        loop {
            if at >= self.core.views.standbys.borrow().len() {
                break;
            }
            loop {
                let first = {
                    let mut standbys = self.core.views.standbys.borrow_mut();
                    let list = &mut standbys[at].1;
                    let due = !list.is_empty()
                        && (total > STANDBY_LIMIT
                            || date_now() - list[0].parked_at > STANDBY_MAX_AGE_MS);
                    if due { Some(list.remove(0)) } else { None }
                };
                let Some(first) = first else { break };
                self.retire_view(&first.directory);
                total -= 1;
            }
            let empty = self.core.views.standbys.borrow()[at].1.is_empty();
            if empty {
                self.core.views.standbys.borrow_mut().remove(at);
            } else {
                at += 1;
            }
        }
        // Standbys of an earlier or another process are unknown here: sweep those
        // long past adoption once per ledger and process.
        if self.core.views.swept_standbys.borrow().contains(root) {
            return;
        }
        self.core
            .views
            .swept_standbys
            .borrow_mut()
            .insert(root.to_owned());
        let ledger = self.clone();
        self.retire(move || {
            async_fn(async move {
                let known: HashSet<String> = ledger
                    .core
                    .views
                    .standbys
                    .borrow()
                    .iter()
                    .flat_map(|(_, list)| list.iter().map(|entry| entry.directory.clone()))
                    .collect();
                // port: for-of over an awaited value
                for name in nfs::readdir(&parent).await? {
                    let stale = odb::join(&[&parent, &name]);
                    let stat = nfs::lstat(&stale, false)
                        .then(
                            |stat| Ok(Resolution::Value(Some(stat))),
                            |cause| {
                                if code_of(&cause) == "ENOENT" {
                                    return Ok(Resolution::Value(None));
                                }
                                Err(cause)
                            },
                        )
                        .await?;
                    if let Some(stat) = stat
                        && !known.contains(&stale)
                        && date_now() - stat.ctime_ms() > 2.0 * STANDBY_MAX_AGE_MS
                    {
                        remove_execution_directory(&stale).await?;
                    }
                }
                Ok(Resolution::Value(W::Undefined))
            })
        });
    }

    /// `prewarmView(input)`: not an async function; a promise either way.
    pub(crate) fn prewarm_view(self: &Rc<Self>, input: &W, ctx: Ctx) -> WPromise {
        if !view_reuse()
            || env_is("DEVRYAN_CHILD_VIEW_PREWARM", "0")
            || env_is("DEVRYAN_VIEW_FAST_MATERIALIZE", "0")
            || env_is("DEVRYAN_VIEW_CLONE", "0")
        {
            return crate::js::value(object(vec![("skipped", text("disabled"))]));
        }
        // `input?.sessionID`.
        let session_id = match input {
            W::Undefined | W::Null => W::Undefined,
            input => input.get("sessionID"),
        };
        if !valid_id(&session_id) {
            return Promise::reject(change_error("invalid_capture_identity", 400.0));
        }
        let (ledger, input) = (self.clone(), input.clone());
        let work = async_fn(async move {
            let requested = input.get("directory");
            let resolved = ledger.resolve_repository(&ctx, &requested).await?;
            let root = ledger.root_for(&resolved.directory);
            let key = standby_key(&root, &session_id);
            let busy = ledger
                .core
                .views
                .prewarms
                .borrow()
                .iter()
                .any(|(known, _)| *known == key)
                || ledger
                    .core
                    .views
                    .standbys
                    .borrow()
                    .iter()
                    .any(|(known, list)| *known == key && !list.is_empty());
            if busy {
                return Ok(Resolution::Value(object(vec![(
                    "skipped",
                    text("standby"),
                )])));
            }
            let pending = {
                let (ledger, ctx, root, session_id, requested) = (
                    ledger.clone(),
                    ctx.clone(),
                    root.clone(),
                    session_id.clone(),
                    requested.clone(),
                );
                async_fn(async move {
                    let made: Rc<RefCell<Option<Prepared>>> = Rc::new(RefCell::new(None));
                    let read = {
                        let (ledger, made) = (ledger.clone(), made.clone());
                        body(move |ctx, repo| {
                            let (ledger, ctx, made) = (ledger.clone(), ctx.clone(), made.clone());
                            let repo = repo.expect("a ledger");
                            Ok(Resolution::Promise(async_fn(async move {
                                let paths = ledger.snapshot_paths(&ctx, &repo).await?;
                                let live: Vec<(String, W)> = paths
                                    .entries()
                                    .into_iter()
                                    .filter(|(_, doc)| {
                                        !truthy(&doc.get("published").get("deleted"))
                                    })
                                    .collect();
                                let parent = odb::join(&[&repo.root, "view-standby"]);
                                let view =
                                    odb::join(&[&parent, &crate::seams::draw_uuid("standby")]);
                                nfs::mkdir(
                                    &parent,
                                    MkdirOptions {
                                        recursive: true,
                                        mode: 0o700,
                                    },
                                )
                                .await?;
                                nfs::mkdir(
                                    &view,
                                    MkdirOptions {
                                        recursive: false,
                                        mode: 0o700,
                                    },
                                )
                                .await?;
                                let step: Result<Prepared, W> = async {
                                    let io: Io = {
                                        let (ctx, root) = (ctx.clone(), text(&repo.root));
                                        Rc::new(move |action| {
                                            with_execution_io(&ctx, &root, move || {
                                                Ok(Resolution::Promise(action()))
                                            })
                                        })
                                    };
                                    let materialize =
                                        create_view_materializer(&repo.objects(), &view, Some(io));
                                    let mut files: Vec<(String, W, String)> = Vec::new();
                                    let mut start = 0;
                                    while start < live.len() {
                                        let chunk: Vec<(String, W)> =
                                            live[start..(start + 64).min(live.len())].to_vec();
                                        // Links and entries the materializer defers are copied at preparation.
                                        let mapper: Mapper<(String, W), Option<Stats>> = {
                                            let (ctx, materialize) =
                                                (ctx.clone(), materialize.clone());
                                            Rc::new(move |(file, doc): (String, W), _| {
                                                let published = doc.get("published");
                                                let mode = match permissions(&published) {
                                                    Some(W::Number(mode)) => mode as u32,
                                                    _ => 0o666,
                                                };
                                                Ok(materialize.materialize(
                                                    &ctx,
                                                    &text(&file),
                                                    &published,
                                                    mode,
                                                ))
                                            })
                                        };
                                        let stats = map_bounded(chunk.clone(), mapper).await?;
                                        for (index, (file, doc)) in chunk.iter().enumerate() {
                                            if let Some(stat) = &stats[index] {
                                                files.push((
                                                    file.clone(),
                                                    doc.get("published"),
                                                    mutation_stat_stamp(stat),
                                                ));
                                            }
                                        }
                                        host::immediate::<W>().await?;
                                        start += 64;
                                    }
                                    let directories = directory_stamps(&view).await?;
                                    Ok(Prepared {
                                        view: view.clone(),
                                        files: Rc::new(files),
                                        directories,
                                    })
                                }
                                .await;
                                match step {
                                    Ok(prepared) => {
                                        *made.borrow_mut() = Some(prepared);
                                        Ok(Resolution::Value(W::Undefined))
                                    }
                                    Err(cause) => {
                                        ledger.retire_view(&view);
                                        Err(cause)
                                    }
                                }
                            })))
                        })
                    };
                    let result = ledger.read_snapshot(&ctx, &requested, read).await?;
                    if let Snapshot::Miss(reason) = result {
                        return Ok(Resolution::Value(object(vec![("skipped", text(reason))])));
                    }
                    let prepared = made.borrow_mut().take().expect("the snapshot's value");
                    let count = prepared.files.len();
                    ledger.remember_standby(&root, &session_id, prepared);
                    Ok(Resolution::Value(object(vec![(
                        "prepared",
                        W::Number(count as f64),
                    )])))
                })
            };
            ledger
                .core
                .views
                .prewarms
                .borrow_mut()
                .push((key.clone(), pending.clone()));
            let outcome = pending.await;
            // finally
            ledger
                .core
                .views
                .prewarms
                .borrow_mut()
                .retain(|(known, _)| *known != key);
            outcome.map(Resolution::Value)
        });
        let settled = work.clone();
        self.retire(move || settled.then_ok(|_| Ok(Resolution::Value(W::Undefined))));
        work
    }
}
