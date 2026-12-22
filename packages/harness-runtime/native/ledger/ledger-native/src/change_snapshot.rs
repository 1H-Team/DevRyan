//! The capture half of `lib/session-changes-snapshot.js` (plan package
//! X2d-3b, design file 36 section 1.5), for the change service's runtime
//! (`change_runtime.rs`):
//!
//! - `verifyAncestors`: every existing ancestor of a captured file a real
//!   directory (only `ENOENT` read as absent);
//! - `withChangeIndex`, `retainTree` and `makeChangeTree`: a temporary index
//!   beside the store's repository (`<uuid>.index`, removed with its
//!   `.lock` in `finally`), `read-tree --empty`, `update-index -z
//!   --index-info` fed by the caller's rows as Git reads them, `write-tree`,
//!   and the tree pinned under `refs/devryan/trees/<oid>`; the empty tree is
//!   pinned without its object, as the JavaScript does (D13);
//! - `changedEntries`: `diff --raw --no-abbrev --no-renames -z` of two trees,
//!   pumped by hand two tokens at a time, its iterator returned in
//!   `finally`;
//! - the stat cache (`statCache`): pages `stat-cache/<2 hex>.json` of
//!   `{ file: { signature, oid } }`, one per first byte of `changeKey(file)`
//!   (so at most 256, and the 256-page eviction, which needs a 257th key,
//!   is never reached; it is ported as written), each page refreshed in the
//!   map's order when used (`delete` then `set`), emptied when an entry
//!   would take it past 64 KiB, and every dirty page written at the end
//!   (`writeFileAtomic`, or removed when its JSON passes 64 KiB) in the
//!   map's order; a missing or damaged page only causes rehashing;
//! - `captureSnapshot`: `ls-files -z --cached --others --exclude-standard
//!   --deduplicate` (with `--literal-pathspecs` and the caller's paths),
//!   names decoded as UTF-8 with U+FFFD for an invalid sequence (`gitTokens`,
//!   D3 (a): a non-UTF-8 name is then missing and left out), in batches of
//!   128: `lstat` of each at once (`Promise.all`), the cache, one
//!   `hash-object -w --no-filters --stdin-paths` for the regular files the
//!   cache did not answer (each path written as `JSON.stringify` writes it,
//!   D3 (b): a control character other than `\b\t\n\f\r` becomes `\u00XX`,
//!   which Git's unquoting refuses, failing the capture), one `hash-object
//!   --stdin` per symbolic link, a second `lstat` against the first
//!   (`capture_changed_during_read`); the deadline checked before the
//!   capture, before each batch and after the cache's flush.
//!
//! One JavaScript async function is one `async_fn`, one async generator one
//! `agen::async_gen`, one `await` one `.await`, as in `change_runtime.rs`.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;

use ledger_core::js::JsStr;

use crate::WPromise;
use crate::agen::{self, Abrupt, AsyncGen, AsyncIterator, Co, IntoAsyncIterator};
use crate::atomic_file::write_file_atomic;
use crate::change_runtime::{Repo, for_of, hash, member, safe_change_path, seq};
use crate::ctx::Ctx;
use crate::git::{self, GitOptions, Input, change_error};
use crate::host;
use crate::js::{Promise, Resolution, async_fn};
use crate::node::fs::{self as nfs, RmOptions, Stats};
use crate::node::{code_of, odb};
use crate::store::{byte_length, stringify, stringify_utf8, trim};
use crate::value::{Obj, W, js_str, to_js_string, truthy};

/// A stat-cache page's limit, and an entry's: 64 KiB.
const PAGE_BYTES: f64 = 64.0 * 1024.0;
/// `makeChangeTree`'s `update-index` timeout without a deadline.
const TREE_TIMEOUT_MS: f64 = 120_000.0;
/// A batch of `captureSnapshot`.
const BATCH: usize = 128;

fn text(value: &str) -> W {
    W::String(js_str(value))
}

/// `changeError(code)` (status 409).
fn failure(code: &str) -> W {
    change_error(code, 409.0)
}

/// `Math.max(1, value)`.
fn at_least_one(value: f64) -> f64 {
    if value.is_nan() {
        f64::NAN
    } else {
        value.max(1.0)
    }
}

/// A path the runtime joins: the JavaScript string as Node passes it to the
/// system (`path.join` of strings, then UTF-8).
fn path_of(value: &W) -> String {
    to_js_string(value).to_string_lossy()
}

/// `repo.run(args, extra)`: Git in the storage directory on the store's
/// repository.
pub(crate) fn run(ctx: &Ctx, repo: &Repo, args: Vec<String>, options: &GitOptions) -> WPromise {
    let mut full = vec![String::from("--git-dir"), repo.git_dir.clone()];
    full.extend(args);
    git::git(ctx, &repo.storage, &full, options)
}

/// `buffer.toString().trim()` of a Git command's output.
fn output_text(output: &W) -> JsStr {
    match output {
        W::Bytes(bytes) => trim(&git::utf8_text(bytes)),
        _ => JsStr::new(),
    }
}

/// `signature(stat)`: `[dev, ino, mode, size, mtimeNs, ctimeNs].join(':')`
/// of a `BigIntStats`.
pub(crate) fn signature(stat: &Stats) -> String {
    let big = stat.big();
    format!(
        "{}:{}:{}:{}:{}:{}",
        big.dev,
        big.ino,
        big.mode,
        big.size,
        stat.mtime_ns(),
        stat.ctime_ns()
    )
}

/// `fs.lstat(file, options).catch((error) => { if (<absent>(error.code))
/// return null; throw error; })`.
fn lstat_or_null(
    file: &str,
    bigint: bool,
    absent: &'static [&'static str],
) -> Promise<Option<Stats>, W> {
    nfs::lstat(file, bigint).then(
        |stat| Ok(Resolution::Value(Some(stat))),
        move |error| {
            if absent.contains(&code_of(&error).as_str()) {
                Ok(Resolution::Value(None))
            } else {
                Err(error)
            }
        },
    )
}

/// `verifyAncestors(directory, file)`: an async function.
pub(crate) fn verify_ancestors(directory: &str, file: &W) -> WPromise {
    let (directory, file) = (directory.to_owned(), file.clone());
    async_fn(async move {
        if !safe_change_path(&file) {
            return Err(failure("unsupported_path"));
        }
        let mut parent = odb::dirname(&odb::join(&[&directory, &path_of(&file)]));
        while parent != directory {
            let stat = lstat_or_null(&parent, false, &["ENOENT"]).await?;
            if let Some(stat) = stat
                && (!stat.is_directory() || stat.is_symbolic_link())
            {
                return Err(failure("unsupported_path"));
            }
            parent = odb::dirname(&parent);
        }
        Ok(Resolution::Value(W::Undefined))
    })
}

/// `retainTree(repo, tree)`: an async function. The empty tree is pinned
/// like any other, without its object (D13).
pub(crate) fn retain_tree(ctx: &Ctx, repo: &Repo, tree: String) -> WPromise {
    let (ctx, repo) = (ctx.clone(), repo.clone());
    async_fn(async move {
        run(
            &ctx,
            &repo,
            vec![
                String::from("update-ref"),
                format!("refs/devryan/trees/{tree}"),
                tree.clone(),
            ],
            &GitOptions::default(),
        )
        .await?;
        Ok(Resolution::Value(text(&tree)))
    })
}

/// `makeChangeTree(repo, files, { deadline })`: `withChangeIndex` around
/// its body (not an async function itself: `withChangeIndex`'s promise is
/// returned). `files` is what its rows' `for await` iterates; `deadline`
/// is `undefined` as `None`.
pub(crate) fn make_change_tree(
    ctx: &Ctx,
    repo: &Repo,
    files: Rc<dyn AsyncIterator<W, W>>,
    deadline: Option<f64>,
) -> WPromise {
    let (ctx, repo) = (ctx.clone(), repo.clone());
    // `withChangeIndex(repo, fn)`: an async function.
    async_fn(async move {
        let index = odb::join(&[
            &odb::dirname(&repo.git_dir),
            &format!("{}.index", odb::random_uuid()),
        ]);
        let env = vec![
            (String::from("GIT_INDEX_FILE"), Some(index.clone())),
            (String::from("GIT_WORK_TREE"), Some(repo.directory.clone())),
        ];
        // `return await fn(env)`: `fn` is an async arrow.
        let body = tree_of_rows(&ctx, &repo, env.clone(), files, deadline).await;
        // `finally`
        nfs::rm(
            &index,
            RmOptions {
                recursive: false,
                force: true,
            },
        )
        .await?;
        nfs::rm(
            &format!("{index}.lock"),
            RmOptions {
                recursive: false,
                force: true,
            },
        )
        .await?;
        Ok(Resolution::Value(body?))
    })
}

/// The async arrow `makeChangeTree` gives `withChangeIndex`: the rows read
/// into an empty index, its tree written and pinned.
fn tree_of_rows(
    ctx: &Ctx,
    repo: &Repo,
    env: Vec<(String, Option<String>)>,
    files: Rc<dyn AsyncIterator<W, W>>,
    deadline: Option<f64>,
) -> WPromise {
    let (ctx, repo) = (ctx.clone(), repo.clone());
    async_fn(async move {
        run(
            &ctx,
            &repo,
            vec![String::from("read-tree"), String::from("--empty")],
            &GitOptions {
                env: env.clone(),
                ..GitOptions::default()
            },
        )
        .await?;
        let input = agen::async_gen(move |co: Co<W, W>| async move {
            let rows = agen::for_await(files);
            while let Some(row) = rows.next().await? {
                let (file, entry) = match &row {
                    W::Array(items) => (
                        items.first().cloned().unwrap_or(W::Undefined),
                        items.get(1).cloned().unwrap_or(W::Undefined),
                    ),
                    _ => (W::Undefined, W::Undefined),
                };
                if !safe_change_path(&file) {
                    return Err(rows.close_throw(failure("unsupported_path")).await.into());
                }
                if truthy(&entry) {
                    let mut line = to_js_string(&entry.get("mode"));
                    line.push_str(" ");
                    line.push_units(to_js_string(&entry.get("oid")).units());
                    line.push_str("\t");
                    line.push_units(to_js_string(&file).units());
                    line.push_units(&[0]);
                    let step: Result<(), Abrupt<W, W>> = async {
                        co.yield_(Resolution::Value(W::String(line))).await?;
                        Ok(())
                    }
                    .await;
                    if let Err(abrupt) = step {
                        return Err(rows.exit(abrupt).await);
                    }
                }
            }
            Ok(())
        });
        let timeout = match deadline {
            None => TREE_TIMEOUT_MS,
            Some(deadline) => at_least_one(deadline - host::now()),
        };
        run(
            &ctx,
            &repo,
            vec![
                String::from("update-index"),
                String::from("-z"),
                String::from("--index-info"),
            ],
            &GitOptions {
                env: env.clone(),
                input: Input::Rows(input),
                timeout_ms: Some(timeout),
                ..GitOptions::default()
            },
        )
        .await?;
        let written = run(
            &ctx,
            &repo,
            vec![String::from("write-tree")],
            &GitOptions {
                env: env.clone(),
                ..GitOptions::default()
            },
        )
        .await?;
        let tree = output_text(&written).to_string_lossy();
        // `return retainTree(repo, tree)`: a promise returned.
        Ok(Resolution::Promise(retain_tree(&ctx, &repo, tree)))
    })
}

/// `changedEntries(repo, before, after, paths = null)`: an async
/// generator of `{ file, before, after }`.
pub(crate) fn changed_entries(
    ctx: &Ctx,
    repo: &Repo,
    before: W,
    after: W,
    paths: W,
) -> AsyncGen<W, W> {
    let (ctx, repo) = (ctx.clone(), repo.clone());
    agen::async_gen(move |co: Co<W, W>| async move {
        if seq(&before, &after) {
            return Ok(());
        }
        let allowed = if truthy(&paths) {
            Some(for_of(&paths)?)
        } else {
            None
        };
        let tokens = git::git_tokens(
            &ctx,
            &repo.storage,
            &[
                String::from("--git-dir"),
                repo.git_dir.clone(),
                String::from("diff"),
                String::from("--raw"),
                String::from("--no-abbrev"),
                String::from("--no-renames"),
                String::from("-z"),
                path_of(&before),
                path_of(&after),
            ],
            &GitOptions::default(),
        );
        // `tokens[Symbol.asyncIterator]()` is the generator itself.
        let body: Result<(), Abrupt<W, W>> = async {
            loop {
                // port: manual next
                let header = tokens.next(W::Undefined).await?;
                if header.done {
                    break;
                }
                // port: manual next
                let name = tokens.next(W::Undefined).await?;
                if name.done {
                    return Err(Abrupt::Throw(change_error("invalid_change_record", 503.0)));
                }
                // `header.value.slice(1).split(' ')`
                let header = to_js_string(&header.value);
                let fields: Vec<W> = header
                    .units()
                    .get(1..)
                    .unwrap_or(&[])
                    .split(|unit| *unit == u16::from(b' '))
                    .map(|part| W::String(JsStr::from_units(part.to_vec())))
                    .collect();
                let field = |at: usize| fields.get(at).cloned().unwrap_or(W::Undefined);
                let (before_mode, after_mode, before_oid, after_oid) = (field(0), field(1), field(2), field(3));
                if let Some(allowed) = &allowed
                    && !allowed.iter().any(|entry| seq(entry, &name.value))
                {
                    continue;
                }
                let side = |mode: W, oid: W| {
                    if matches!(&mode, W::String(text) if crate::value::units_are(text.units(), "000000")) {
                        W::Null
                    } else {
                        W::object(vec![("mode", mode), ("oid", oid)])
                    }
                };
                co.yield_(Resolution::Value(W::object(vec![
                    ("file", name.value.clone()),
                    ("before", side(before_mode, before_oid)),
                    ("after", side(after_mode, after_oid)),
                ])))
                .await?;
            }
            Ok(())
        }
        .await;
        // `finally { await iterator.return?.(); }`: its failure replaces the completion.
        tokens.return_(Resolution::Value(W::Undefined)).await?;
        body
    })
}

// --- the stat cache ----------------------------------------------------------

/// A page: `{ files, bytes, dirty }` (`files` an object with no prototype).
struct Page {
    files: Obj,
    bytes: f64,
    dirty: bool,
}

type PageRef = Rc<RefCell<Page>>;

/// `statCache(repo)`: its `pages` (a `Map` in insertion order) and its
/// directory.
#[derive(Clone)]
pub(crate) struct StatCache(Rc<Cache>);

struct Cache {
    directory: String,
    pages: RefCell<Vec<(String, PageRef)>>,
}

impl StatCache {
    pub(crate) fn new(repo: &Repo) -> StatCache {
        StatCache(Rc::new(Cache {
            directory: odb::join(&[&odb::dirname(&repo.git_dir), "stat-cache"]),
            pages: RefCell::new(Vec::new()),
        }))
    }

    fn page_path(&self, key: &str) -> String {
        odb::join(&[&self.0.directory, &format!("{key}.json")])
    }

    /// `flushPage(key, page)`: an async arrow.
    fn flush_page(&self, key: String, page: PageRef) -> WPromise {
        let cache = self.clone();
        async_fn(async move {
            if page.borrow().dirty {
                let files = W::Object(page.borrow().files.clone());
                // port: sync call (JSON.stringify)
                let data = stringify_utf8(&files)
                    .map_err(|_| change_error("ledger_record_too_deep", 503.0))?
                    .unwrap_or_default();
                if data.len() as f64 <= PAGE_BYTES {
                    write_file_atomic(&cache.page_path(&key), Rc::new(data)).await?;
                } else {
                    nfs::rm(
                        &cache.page_path(&key),
                        RmOptions {
                            recursive: false,
                            force: true,
                        },
                    )
                    .await?;
                }
            }
            Ok(Resolution::Value(W::Undefined))
        })
    }

    /// `pageFor(file)`: an async arrow.
    fn page_for(&self, file: &W) -> Promise<PageRef, W> {
        let (cache, file) = (self.clone(), file.clone());
        async_fn(async move {
            let key = hash(&file)?[..2].to_owned();
            let found = cache
                .0
                .pages
                .borrow()
                .iter()
                .find(|(existing, _)| *existing == key)
                .map(|(_, page)| page.clone());
            let page = match found {
                Some(page) => page,
                None => {
                    // Never reached: 256 pages hold every key (two hex digits).
                    if cache.0.pages.borrow().len() >= 256 {
                        let (old_key, old_page) = cache.0.pages.borrow()[0].clone();
                        cache.flush_page(old_key.clone(), old_page).await?;
                        cache
                            .0
                            .pages
                            .borrow_mut()
                            .retain(|(existing, _)| *existing != old_key);
                    }
                    let mut files = Obj::new();
                    let mut bytes = 0.0;
                    let file_path = cache.page_path(&key);
                    let read: Result<(), W> = async {
                        if nfs::stat(&file_path, false).await?.size() <= PAGE_BYTES {
                            let data = nfs::read_file_utf8(&file_path).await?;
                            // port: sync call (JSON.parse)
                            let parsed = git::json_parse(&data)?;
                            if let W::Object(object) = parsed {
                                // `Object.assign(Object.create(null), parsed)`
                                let mut copy = Obj::new();
                                for (name, value) in object.iter() {
                                    copy.set(name.clone(), value.clone());
                                }
                                files = copy;
                                bytes = byte_length(&data) as f64;
                            }
                        }
                        Ok(())
                    }
                    .await;
                    // A missing/damaged cache only causes rehashing.
                    drop(read);
                    Rc::new(RefCell::new(Page {
                        files,
                        bytes,
                        dirty: false,
                    }))
                }
            };
            // `pages.delete(key); pages.set(key, page);`
            let mut pages = cache.0.pages.borrow_mut();
            pages.retain(|(existing, _)| *existing != key);
            pages.push((key, page.clone()));
            drop(pages);
            Ok(Resolution::Value(page))
        })
    }

    /// `get(file, stat)`: an async method.
    pub(crate) fn get(&self, file: &W, stat: &Stats) -> WPromise {
        let (cache, file, signature) = (self.clone(), file.clone(), signature(stat));
        async_fn(async move {
            let page = cache.page_for(&file).await?;
            let entry = page
                .borrow()
                .files
                .get_js(&to_js_string(&file))
                .cloned()
                .unwrap_or(W::Undefined);
            let present = !matches!(entry, W::Undefined | W::Null);
            if present
                && seq(&member(&entry, "signature"), &text(&signature))
                && object_id_text(&to_js_string(&member(&entry, "oid")))
            {
                return Ok(Resolution::Value(member(&entry, "oid")));
            }
            Ok(Resolution::Value(W::Null))
        })
    }

    /// `put(file, stat, oid)`: an async method.
    pub(crate) fn put(&self, file: &W, stat: &Stats, oid: &W) -> WPromise {
        let (cache, file, signature, oid) =
            (self.clone(), file.clone(), signature(stat), oid.clone());
        async_fn(async move {
            let page = cache.page_for(&file).await?;
            let key = to_js_string(&file);
            let entry = W::object(vec![("signature", text(&signature)), ("oid", oid.clone())]);
            let existing = page.borrow().files.get_js(&key).cloned();
            let field = |name: &str| match &existing {
                None | Some(W::Undefined | W::Null) => W::Undefined,
                Some(existing) => member(existing, name),
            };
            if seq(&field("signature"), &text(&signature)) && seq(&field("oid"), &oid) {
                return Ok(Resolution::Value(W::Undefined));
            }
            // port: sync call (JSON.stringify)
            let shown = stringify(&entry)?.unwrap_or_default();
            let size = (byte_length(&shown) + byte_length(&key) + 8) as f64;
            let mut page = page.borrow_mut();
            if page.bytes + size > PAGE_BYTES {
                page.files = Obj::new();
                page.bytes = 0.0;
            }
            page.files.set(key, entry);
            page.bytes += size;
            page.dirty = true;
            Ok(Resolution::Value(W::Undefined))
        })
    }

    /// `flush()`: an async method; every page in the map's order.
    pub(crate) fn flush(&self) -> WPromise {
        let cache = self.clone();
        async_fn(async move {
            // port: for-of over a Map the loop does not change
            let pages: Vec<(String, PageRef)> = cache.0.pages.borrow().clone();
            for (key, page) in pages {
                cache.flush_page(key, page).await?;
            }
            Ok(Resolution::Value(W::Undefined))
        })
    }
}

/// `/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(text)`.
fn object_id_text(text: &JsStr) -> bool {
    let units = text.units();
    (units.len() == 40 || units.len() == 64)
        && units
            .iter()
            .all(|unit| matches!(*unit, 0x30..=0x39 | 0x61..=0x66))
}

// --- captureSnapshot -----------------------------------------------------------

/// A captured candidate: `{ file, stat, oid }`.
#[derive(Clone)]
struct Candidate {
    file: W,
    stat: Stats,
}

/// `captureSnapshot(repo, { paths, deadline })`: an async function
/// resolving the captured tree.
pub(crate) fn capture_snapshot(ctx: &Ctx, repo: &Repo, paths: W, deadline: f64) -> WPromise {
    let (ctx, repo) = (ctx.clone(), repo.clone());
    async_fn(async move {
        if host::now() >= deadline {
            return Err(failure("capture_timeout"));
        }
        // Whether this checkout's metadata calls may run on the loop thread
        // (a local file system), judged off the loop and unobservable.
        host::judge_root(&repo.directory);
        let cache = StatCache::new(&repo);
        let mut args: Vec<String> = [
            "--literal-pathspecs",
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--deduplicate",
        ]
        .iter()
        .map(|arg| (*arg).to_owned())
        .collect();
        if truthy(&paths) {
            args.push(String::from("--"));
            args.extend(for_of(&paths)?.iter().map(path_of));
        }
        let candidates = git::git_tokens(
            &ctx,
            &repo.directory,
            &args,
            &GitOptions {
                timeout_ms: Some(at_least_one(deadline - host::now())),
                ..GitOptions::default()
            },
        );
        let entries = {
            let (ctx, repo, cache) = (ctx.clone(), repo.clone(), cache.clone());
            agen::async_gen(move |co: Co<W, W>| async move {
                let mut batch: Vec<W> = Vec::new();
                let source = agen::for_await(candidates);
                while let Some(file) = source.next().await? {
                    let step: Result<(), Abrupt<W, W>> = async {
                        batch.push(file);
                        if batch.len() == BATCH {
                            let result =
                                capture(&ctx, &repo, &cache, deadline, std::mem::take(&mut batch))
                                    .await?;
                            co.delegate(agen::from_sync(agen::array(items_of(result))))
                                .await?;
                        }
                        Ok(())
                    }
                    .await;
                    if let Err(abrupt) = step {
                        return Err(source.exit(abrupt).await);
                    }
                }
                if !batch.is_empty() {
                    let result = capture(&ctx, &repo, &cache, deadline, batch).await?;
                    co.delegate(agen::from_sync(agen::array(items_of(result))))
                        .await?;
                }
                Ok(())
            })
        };
        let tree =
            make_change_tree(&ctx, &repo, entries.into_async_iterator(), Some(deadline)).await?;
        cache.flush().await?;
        if host::now() >= deadline {
            return Err(failure("capture_timeout"));
        }
        Ok(Resolution::Value(tree))
    })
}

/// The items of an array, for `yield*` over it.
fn items_of(value: W) -> Vec<Resolution<W, W>> {
    match value {
        W::Array(items) => items.into_iter().map(Resolution::Value).collect(),
        _ => Vec::new(),
    }
}

/// `capture(files)` of `captureSnapshot`: an async arrow resolving
/// `[[file, { oid, mode }], …]`.
fn capture(ctx: &Ctx, repo: &Repo, cache: &StatCache, deadline: f64, files: Vec<W>) -> WPromise {
    let (ctx, repo, cache) = (ctx.clone(), repo.clone(), cache.clone());
    async_fn(async move {
        if host::now() >= deadline {
            return Err(failure("capture_timeout"));
        }
        let states = Promise::all(
            files
                .iter()
                .map(|file| Resolution::Promise(candidate(&repo.directory, file)))
                .collect(),
        )
        .await?;
        let mut observed: Vec<(Candidate, W)> = Vec::new();
        // port: for-of over an awaited value
        for state in states {
            let Some(state) = state else {
                continue;
            };
            let oid = cache.get(&state.file, &state.stat).await?;
            observed.push((state, oid));
        }
        let regular: Vec<usize> = observed
            .iter()
            .enumerate()
            .filter(|(_, (entry, oid))| entry.stat.is_file() && !truthy(oid))
            .map(|(at, _)| at)
            .collect();
        let hashes: Vec<W> = if regular.is_empty() {
            Vec::new()
        } else {
            let mut input = JsStr::new();
            for (index, at) in regular.iter().enumerate() {
                if index > 0 {
                    input.push_str("\n");
                }
                let joined = odb::join(&[&repo.directory, &path_of(&observed[*at].0.file)]);
                // port: sync call (JSON.stringify)
                input.push_units(stringify(&text(&joined))?.unwrap_or_default().units());
            }
            input.push_str("\n");
            let output = run(
                &ctx,
                &repo,
                vec![
                    String::from("hash-object"),
                    String::from("-w"),
                    String::from("--no-filters"),
                    String::from("--stdin-paths"),
                ],
                &GitOptions {
                    input: Input::Text(input),
                    timeout_ms: Some(at_least_one(deadline - host::now())),
                    ..GitOptions::default()
                },
            )
            .await?;
            output_text(&output)
                .units()
                .split(|unit| *unit == u16::from(b'\n'))
                .map(|line| W::String(JsStr::from_units(line.to_vec())))
                .collect()
        };
        for (index, at) in regular.iter().enumerate() {
            observed[*at].1 = hashes.get(index).cloned().unwrap_or(W::Undefined);
        }
        let mut result = Vec::new();
        for (entry, mut oid) in observed {
            let target = odb::join(&[&repo.directory, &path_of(&entry.file)]);
            if !truthy(&oid) {
                let link = nfs::readlink(&target).await?;
                let output = run(
                    &ctx,
                    &repo,
                    vec![
                        String::from("hash-object"),
                        String::from("-w"),
                        String::from("--no-filters"),
                        String::from("--stdin"),
                    ],
                    &GitOptions {
                        input: Input::Text(js_str(&link)),
                        ..GitOptions::default()
                    },
                )
                .await?;
                oid = W::String(output_text(&output));
            }
            let current = nfs::lstat(&target, true).await?;
            if signature(&current) != signature(&entry.stat) {
                return Err(failure("capture_changed_during_read"));
            }
            cache.put(&entry.file, &entry.stat, &oid).await?;
            let mode = if entry.stat.is_symbolic_link() {
                "120000"
            } else if entry.stat.big().mode & 0o111 != 0 {
                "100755"
            } else {
                "100644"
            };
            result.push(W::Array(vec![
                entry.file.clone(),
                W::object(vec![("oid", oid), ("mode", text(mode))]),
            ]));
        }
        Ok(Resolution::Value(W::Array(result)))
    })
}

/// The async arrow of `files.map(…)` in `capture`: the file's ancestors
/// verified, then its `lstat` (`null` when absent); a file that is neither
/// regular nor a symbolic link is refused.
fn candidate(directory: &str, file: &W) -> Promise<Option<Candidate>, W> {
    let (directory, file) = (directory.to_owned(), file.clone());
    async_fn(async move {
        verify_ancestors(&directory, &file).await?;
        let target = odb::join(&[&directory, &path_of(&file)]);
        let Some(stat) = lstat_or_null(&target, true, &["ENOENT"]).await? else {
            return Ok(Resolution::Value(None));
        };
        if !stat.is_file() && !stat.is_symbolic_link() {
            return Err(failure("unsupported_file_type"));
        }
        Ok(Resolution::Value(Some(Candidate { file, stat })))
    })
}
