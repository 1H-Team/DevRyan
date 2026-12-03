//! Reconciliation and the restores of `lib/session-mutations.js` as far as
//! plan package L3f (third part) goes: `reconcile` (`:1179-1201`) and the
//! seam method `restoreForeign` (`:3191-3211`) that reaches it;
//! `projection` (`:931-945`), `activePathsFor` (`:1025-1054`, with the
//! committed index's `byPath`), `materializationTargets` in its preview
//! form (`:1355-1373`), `fileRestoreSelection` and `fileRestoreProof`
//! (`:2912-2998`) and the seam method `previewFileRestore` (`:2999-3002`)
//! that reaches them; `fileRestoreProof`'s `inputs` and the selection's
//! members are read by `settleRevert` and `prepareFileRestore`
//! (`transactions.rs`, plan package L3h).
//!
//! `localeCompare` (the staged keys, the proof's rows) is ledger-core's
//! root collation, which covers ASCII: a path outside it is refused with
//! `ledger_native_collation_unmodelled` rather than ordered differently.
//!
//! One JavaScript async function is one `async_fn`, one `await` one
//! `.await`; the 64-file yield is the JavaScript's. The audit table is in
//! the L3f report (part 3).
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use ledger_core::js::JsStr;
use ledger_core::paths::safe_change_path;

use super::super::{
    Label, LockedOptions, body, equal, invalid_arg_type, js, key, object, prop, received, text,
    valid_id,
};
use super::{
    Ledger, Names, Paths, RecordInput, Repo, Walk, advance_file_epoch, assign, core_text, env_is,
    next, nullish_or, number_or_zero, path_key, record_cache_off,
};
use crate::WPromise;
use crate::agen;
use crate::ctx::{Ctx, check_execution_admission, type_error};
use crate::git::change_error;
use crate::host;
use crate::js::{Promise, Resolution, async_fn};
use crate::node::odb;
use crate::value::{JsError, Obj, W, is_safe_integer, to_js_string, to_number, truthy};

/// `digest(bytes)` and `putBytes`' bytes: a `Buffer`, or a string as UTF-8;
/// anything else is the `TypeError` `createHash().update` throws.
fn side_bytes(value: &W) -> Result<Rc<Vec<u8>>, W> {
    match value {
        W::Bytes(bytes) => Ok(bytes.clone()),
        W::String(text) => Ok(Rc::new(text.to_utf8())),
        other => Err(invalid_arg_type(format!(
            "The \"data\" argument must be of type string or an instance of Buffer, TypedArray, or DataView. {}",
            received(other)
        ))),
    }
}

/// `(current?.hash ?? null) === (side?.hash ?? null) && (current?.mode ?? null) === (side?.mode ?? null)`.
fn same(current: &W, side: &W) -> bool {
    let field = |value: &W, name: &str| match value {
        W::Undefined | W::Null => W::Null,
        value => nullish_or(value.get(name), W::Null),
    };
    super::super::seq(&field(current, "hash"), &field(side, "hash"))
        && super::super::seq(&field(current, "mode"), &field(side, "mode"))
}

impl Ledger {
    /// `reconcile(repo, selected)`: an async function resolving `{ inputs }`.
    pub(super) fn reconcile(
        self: &Rc<Self>,
        ctx: &Ctx,
        repo: &Repo,
        selected: Option<Vec<String>>,
    ) -> Promise<Rc<HashSet<String>>, W> {
        let (ledger, ctx, repo) = (self.clone(), ctx.clone(), repo.clone());
        async_fn(async move {
            let paths = ledger.active_paths(&ctx, &repo).await?;
            let disabled = ledger.inactive(&ctx, &repo).await?;
            let walk = Rc::new(Walk {
                excluded: None,
                classifier: RefCell::new(None),
                strict: false,
                inputs: RefCell::new(HashSet::new()),
                max_files: f64::INFINITY,
                max_entries: f64::INFINITY,
                assert_current: None,
            });
            let mut names = Names::default();
            for file in selected.iter().flatten() {
                names.add(file);
            }
            let mut names = names.order;
            if selected.is_none() {
                let classifier = ledger
                    .classifier_for(&ctx, &repo.directory, repo.vcs, false)
                    .await?;
                *walk.classifier.borrow_mut() = classifier;
                names = (*ledger
                    .observed_names(&ctx, &repo.directory, paths.clone(), walk.clone())
                    .await?)
                    .clone();
            }
            let mut visited = 0u64;
            // port: for-of over an awaited value
            for file in &names {
                check_execution_admission(&ctx)?;
                visited += 1;
                if visited.is_multiple_of(64) {
                    host::immediate::<W>().await?;
                }
                let doc = paths.get(file).cloned();
                let entry = Ledger::inspect(&ctx, &repo, file).await?;
                if doc.is_none() && !truthy(&entry) {
                    continue;
                }
                let published = doc
                    .as_ref()
                    .map_or(W::Undefined, |doc| doc.get("published"));
                if equal(&published, &entry) {
                    continue;
                }
                let mut operation = match &doc {
                    Some(_) => object(vec![
                        ("id", text(&crate::seams::draw_uuid("operation"))),
                        ("sequence", W::Number(next(&repo))),
                        ("active", W::Bool(true)),
                        ("origin", text("external")),
                        ("scope", W::Null),
                    ]),
                    None => W::Null,
                };
                let mut changed = ledger
                    .record_file(
                        &ctx,
                        &repo,
                        RecordInput {
                            doc: doc.unwrap_or(W::Undefined),
                            entry: entry.clone(),
                            file: file.clone(),
                            operation: operation.clone(),
                            disabled: disabled.clone(),
                            before_runs: None,
                            base_entry: W::Undefined,
                            base_path: W::Undefined,
                            whole_by_complexity: None,
                        },
                    )
                    .await?;
                let published = if truthy(&entry) {
                    let mut out = Obj::new();
                    super::super::spread_into(&mut out, &entry);
                    out.set(JsStr::from("path"), text(file));
                    out.set(
                        JsStr::from("sequence"),
                        nullish_or(operation.get("sequence"), W::Number(0.0)),
                    );
                    W::Object(out)
                } else {
                    W::Null
                };
                assign(&mut changed, "published", published);
                let id = changed.get("id");
                repo.db.set(&key("files", &id)?, &changed)?;
                if truthy(&operation) {
                    assign(&mut operation, "files", W::Array(vec![id]));
                    repo.db
                        .set(&key("operations", &operation.get("id"))?, &operation)?;
                }
                advance_file_epoch(&repo);
            }
            let inputs = walk.inputs.borrow().clone();
            Ok(Resolution::Value(Rc::new(inputs)))
        })
    }

    /// `restoreForeign(input)`: `locked(input.directory, …)`, the
    /// compare-and-swap restoration of foreign content.
    pub(crate) fn restore_foreign(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = prop(input, "directory")?;
        let (ledger, input) = (self.clone(), input.clone());
        Ok(self.locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ledger, ctx, input) = (ledger.clone(), ctx.clone(), input.clone());
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(async_fn(async move {
                    let (mut files, mut conflicts, mut written) =
                        (Vec::new(), Vec::new(), Vec::new());
                    let changes = match input.get("files") {
                        W::Undefined | W::Null => W::Array(Vec::new()),
                        other => other,
                    };
                    for change in super::super::for_of(&changes)? {
                        let path = match &change {
                            W::Undefined | W::Null => W::Undefined,
                            change => change.get("path"),
                        };
                        let file = match &path {
                            W::String(file) if safe_change_path(file.units()) => {
                                file.to_string_lossy()
                            }
                            _ => return Err(change_error("invalid_change_record", 409.0)),
                        };
                        check_execution_admission(&ctx)?;
                        let expected = ledger
                            .describe_side(&repo, &prop(&change, "expected")?, false)
                            .await?;
                        let target = ledger
                            .describe_side(&repo, &prop(&change, "target")?, true)
                            .await?;
                        let current = Ledger::inspect(&ctx, &repo, &file).await?;
                        if same(&current, &target) {
                            files.push(object(vec![("path", path), ("status", text("unchanged"))]));
                            continue;
                        }
                        if !same(&current, &expected) {
                            conflicts.push(object(vec![("path", path)]));
                            continue;
                        }
                        Ledger::write(&ctx, &repo, &file, &target).await?;
                        if !same(&Ledger::inspect(&ctx, &repo, &file).await?, &target) {
                            return Err(change_error("mutation_recovery_required", 503.0));
                        }
                        written.push(file);
                        let status = if !truthy(&target) {
                            "deleted"
                        } else if !truthy(&expected) {
                            "added"
                        } else {
                            "modified"
                        };
                        files.push(object(vec![("path", path), ("status", text(status))]));
                    }
                    if !written.is_empty() {
                        ledger.reconcile(&ctx, &repo, Some(written)).await?;
                    }
                    Ok(Resolution::Value(object(vec![
                        ("files", W::Array(files)),
                        ("conflicts", W::Array(conflicts)),
                    ])))
                })))
            }),
            LockedOptions::default(),
        ))
    }

    /// `describeSide(side, store)` of `restoreForeign`: an async arrow.
    fn describe_side(self: &Rc<Self>, repo: &Repo, side: &W, store: bool) -> WPromise {
        let (root, side) = (repo.root.clone(), side.clone());
        async_fn(async move {
            if !truthy(&side) {
                return Ok(Resolution::Value(W::Null));
            }
            let bytes = side_bytes(&side.get("bytes"));
            let hash = if store {
                // `putBytes` throws its digest's TypeError inside its own async body.
                let stored = match bytes {
                    Ok(bytes) => super::super::maintenance::put_bytes(&root, bytes),
                    Err(reason) => Promise::reject(reason),
                };
                text(&stored.await?.to_string_lossy())
            } else {
                text(&odb::sha256_hex(&bytes?))
            };
            let mode = side.get("mode");
            let mut out = vec![("hash", hash), ("mode", mode.clone())];
            if !super::super::seq_str(&mode, "120000") {
                let permissions = if super::super::seq_str(&mode, "100755") {
                    0o755
                } else {
                    0o644
                };
                out.push(("permissions", W::Number(f64::from(permissions))));
            }
            Ok(Resolution::Value(object(out)))
        })
    }
}

// --- the file-restore proof ------------------------------------------------------

/// `x ?? null`.
fn or_null(value: W) -> W {
    nullish_or(value, W::Null)
}

/// `disabled.has(owner)`: only a string can be in the set.
fn disabled_has(disabled: &HashSet<JsStr>, owner: &W) -> bool {
    matches!(owner, W::String(owner) if disabled.contains(owner))
}

/// `value?.published?.path` as the path a `Map` of strings is keyed by
/// (`None` when it is not a string: no string key equals it).
fn published_path(value: &W) -> Option<String> {
    match value {
        W::Undefined | W::Null => None,
        value => match value.get("published") {
            W::Undefined | W::Null => None,
            published => match published.get("path") {
                W::String(path) => Some(path.to_string_lossy()),
                _ => None,
            },
        },
    }
}

/// `(winner.published.sequence ?? 0) < (value.published.sequence ?? 0)`.
fn later_than(value: &W, winner: &W) -> bool {
    number_or_zero(winner.get("published").get("sequence"))
        < number_or_zero(value.get("published").get("sequence"))
}

/// `a.localeCompare(b)` under the root collation, for the text it covers;
/// a string outside it is refused (`ledger_native_collation_unmodelled`).
fn locale_order(a: &JsStr, b: &JsStr) -> Result<std::cmp::Ordering, W> {
    ledger_core::collate::locale_compare(a.units(), b.units()).map_err(|_| {
        let mut error = JsError::new("Error", "ledger_native_collation_unmodelled");
        error.set_field("code", text("ledger_native_collation_unmodelled"));
        W::Error(Rc::new(error))
    })
}

/// A sort by `compare` that may refuse (V8's sort with a comparator that
/// throws: the first refusal is thrown).
fn sort_checked<T>(
    items: &mut [T],
    compare: impl Fn(&T, &T) -> Result<std::cmp::Ordering, W>,
) -> Result<(), W> {
    let mut refused = None;
    items.sort_by(|a, b| match compare(a, b) {
        Ok(ordering) => ordering,
        Err(reason) => {
            refused.get_or_insert(reason);
            std::cmp::Ordering::Equal
        }
    });
    refused.map_or(Ok(()), Err)
}

/// A `Map` keyed by strings, in insertion order (`map.set` keeps a known key's place).
fn map_set(map: &mut Vec<(JsStr, W)>, key: JsStr, value: W) {
    match map.iter_mut().find(|(known, _)| *known == key) {
        Some(slot) => slot.1 = value,
        None => map.push((key, value)),
    }
}

/// `new Set()` of values, in insertion order (SameValueZero).
pub(super) fn set_add(set: &mut Vec<W>, value: W) {
    if !set
        .iter()
        .any(|known| super::super::same_value_zero(known, &value))
    {
        set.push(value);
    }
}

/// `materializationTargets`' answer: `{ paths, updates, rows }`, a row
/// as `(path, before, after)` and its `documentID` (`undefined` where the
/// row has none) at the same index of `document_ids`.
struct Targets {
    paths: Rc<Vec<String>>,
    updates: Vec<(JsStr, W)>,
    rows: Vec<(String, W, W)>,
    document_ids: Vec<W>,
}

/// `fileRestoreSelection`'s answer: `{ members, operations }`.
pub(super) struct Selection {
    pub(super) members: Vec<W>,
    pub(super) operations: Rc<Vec<W>>,
}

/// `fence(path)` of `materializationTargets`: true withholds the document
/// (only `settleRevert`, plan package L3h, passes one).
pub(super) type Fence = Rc<dyn Fn(&W) -> bool>;

impl Ledger {
    /// `projection(repo, doc, disabled, { preview })`: an async function.
    fn projection(
        self: &Rc<Self>,
        ctx: &Ctx,
        repo: &Repo,
        doc: &W,
        disabled: &Rc<HashSet<JsStr>>,
        preview: bool,
    ) -> WPromise {
        let (ledger, ctx, repo, doc, disabled) = (
            self.clone(),
            ctx.clone(),
            repo.clone(),
            doc.clone(),
            disabled.clone(),
        );
        async_fn(async move {
            let all = ledger.revisions_for(&ctx, &repo, &doc.get("id")).await?;
            let revisions: Vec<&W> = all
                .iter()
                .filter(|revision| {
                    let owner = revision.get("owner");
                    matches!(owner, W::Null) || !disabled_has(&disabled, &owner)
                })
                .collect();
            let Some(latest) = revisions.last() else {
                return Ok(Resolution::Value(W::Null));
            };
            let last_with = |name: &str| {
                revisions
                    .iter()
                    .rev()
                    .find(|revision| !revision.get(name).is_undefined())
            };
            let first = |name: &str| {
                all.first()
                    .map_or(W::Undefined, |revision| revision.get(name))
            };
            let name = match last_with("path") {
                Some(revision) => nullish_or(revision.get("path"), first("path")),
                None => first("path"),
            };
            let mode = match last_with("mode") {
                Some(revision) => nullish_or(revision.get("mode"), first("mode")),
                None => first("mode"),
            };
            let access = last_with("permissions")
                .map_or(W::Undefined, |revision| revision.get("permissions"));
            if truthy(&latest.get("deleted")) {
                return Ok(Resolution::Value(object(vec![
                    ("path", name),
                    ("sequence", latest.get("sequence")),
                    ("deleted", W::Bool(true)),
                ])));
            }
            let sequence = latest.get("sequence");
            let content = last_with("hash").map(|revision| (*revision).clone());
            let binary = content
                .as_ref()
                .is_some_and(|content| truthy(&content.get("binary")));
            let bytes = if binary {
                None
            } else {
                let runs = ledger.runs_for(&ctx, &repo, &doc.get("id")).await?;
                Some(Rc::new(core_text::mutation_text(&runs, &disabled)))
            };
            let hash = match (bytes, content) {
                (None, Some(content)) => content.get("hash"),
                (Some(bytes), _) if preview => text(&odb::sha256_hex(&bytes)),
                (Some(bytes), _) => text(
                    &super::super::maintenance::put_bytes(&repo.root, bytes)
                        .await?
                        .to_string_lossy(),
                ),
                (None, None) => W::Undefined,
            };
            let mut out = vec![("path", name), ("mode", mode)];
            if !access.is_undefined() {
                out.push(("permissions", access));
            }
            out.push(("hash", hash));
            out.push(("sequence", sequence));
            Ok(Resolution::Value(object(out)))
        })
    }

    /// `activePathsFor(repo, paths, overrides)`: an async function; the
    /// winner of each path among the committed documents this transaction
    /// has not staged and the staged ones (with `overrides`).
    fn active_paths_for(
        self: &Rc<Self>,
        ctx: &Ctx,
        repo: &Repo,
        paths: Rc<Vec<String>>,
        overrides: Rc<Vec<(JsStr, W)>>,
    ) -> Promise<Rc<Paths>, W> {
        let (ledger, ctx, repo) = (self.clone(), ctx.clone(), repo.clone());
        async_fn(async move {
            if env_is("DEVRYAN_LEDGER_PATH_WINNERS", "0") || record_cache_off() {
                let mut result = Paths::default();
                let mut seen: HashSet<JsStr> = HashSet::new();
                let consider = |result: &mut Paths, value: &W| {
                    let Some(file) = published_path(value) else {
                        return;
                    };
                    if !paths.contains(&file) {
                        return;
                    }
                    let wins = result
                        .get(&file)
                        .is_none_or(|known| later_than(value, known));
                    if wins {
                        result.set(&file, value.clone());
                    }
                };
                let entries = agen::for_await(repo.db.entries(&ctx, &text("files")));
                while let Some(entry) = entries.next().await? {
                    let document = to_js_string(&entry.get("key"));
                    seen.insert(document.clone());
                    match overrides.iter().find(|(known, _)| *known == document) {
                        Some((_, value)) => consider(&mut result, value),
                        None => consider(&mut result, &entry.get("value")),
                    }
                }
                for (document, value) in overrides.iter() {
                    if !seen.contains(document) {
                        consider(&mut result, value);
                    }
                }
                return Ok(Resolution::Value(Rc::new(result)));
            }
            let staged = repo.db.staged(&ctx, &text("files")).await?;
            let index = ledger.committed_file_index(&ctx, &repo).await?;
            let mut staged_map: Vec<(JsStr, W)> = Vec::new();
            // port: for-of over an awaited value
            for pair in super::super::for_of(&staged)? {
                map_set(&mut staged_map, to_js_string(&pair.get("0")), pair.get("1"));
            }
            for (document, value) in overrides.iter() {
                map_set(&mut staged_map, document.clone(), value.clone());
            }
            let mut ordered = staged_map.clone();
            sort_checked(&mut ordered, |(a, _), (b, _)| locale_order(a, b))?;
            let mut result = Paths::default();
            // port: for-of over an awaited value
            for file in paths.iter() {
                let mut winner: Option<W> = None;
                let mut consider = |value: &W| {
                    if published_path(value).as_deref() == Some(file.as_str())
                        && winner.as_ref().is_none_or(|known| later_than(value, known))
                    {
                        winner = Some(value.clone());
                    }
                };
                // port: for-of over an awaited value
                for (document, value) in index.by_path.get(file).into_iter().flatten() {
                    if !staged_map.iter().any(|(known, _)| known == document) {
                        consider(value);
                    }
                }
                for (_, value) in &ordered {
                    consider(value);
                }
                if let Some(winner) = winner {
                    result.set(file, winner);
                }
            }
            Ok(Resolution::Value(Rc::new(result)))
        })
    }

    /// `materializationTargets(repo, documents, disabled, { fence, preview })`:
    /// an async function.
    fn materialization_targets(
        self: &Rc<Self>,
        ctx: &Ctx,
        repo: &Repo,
        documents: Vec<W>,
        disabled: Rc<HashSet<JsStr>>,
        fence: Option<Fence>,
        preview: bool,
    ) -> Promise<Rc<Targets>, W> {
        let (ledger, ctx, repo) = (self.clone(), ctx.clone(), repo.clone());
        async_fn(async move {
            let mut paths = Names::default();
            let mut updates: Vec<(JsStr, W)> = Vec::new();
            for doc in &documents {
                if let Some(fence) = &fence
                    && truthy(&doc.get("published"))
                    && fence(&prop(&doc.get("published"), "path")?)
                {
                    continue;
                }
                let after = ledger
                    .projection(&ctx, &repo, doc, &disabled, preview)
                    .await?;
                if let Some(fence) = &fence
                    && truthy(&after)
                    && fence(&after.get("path"))
                {
                    continue;
                }
                let published = doc.get("published");
                if truthy(&published) {
                    paths.add(&path_key(&published.get("path")));
                }
                if truthy(&after) {
                    paths.add(&path_key(&after.get("path")));
                }
                let mut update = Obj::new();
                super::super::spread_into(&mut update, doc);
                update.set(JsStr::from("published"), after);
                map_set(
                    &mut updates,
                    to_js_string(&key("files", &doc.get("id"))?),
                    W::Object(update),
                );
            }
            let paths = Rc::new(paths.order);
            let winners = ledger
                .active_paths_for(&ctx, &repo, paths.clone(), Rc::new(updates.clone()))
                .await?;
            let mut rows = Vec::new();
            let mut document_ids = Vec::new();
            // port: for-of over an awaited value
            for file in paths.iter() {
                let winner = winners
                    .get(file)
                    .map_or(W::Undefined, |doc| doc.get("published"));
                let after = if truthy(&winner.get("deleted")) {
                    W::Null
                } else {
                    or_null(winner)
                };
                let before = Ledger::inspect_with(&ctx, &repo, file, preview).await?;
                // `...(after && winners.get(file) ? { documentID: winners.get(file).id } : {})`.
                let document = match winners.get(file) {
                    Some(doc) if truthy(&after) => doc.get("id"),
                    _ => W::Undefined,
                };
                rows.push((file.clone(), before, after));
                document_ids.push(document);
            }
            Ok(Resolution::Value(Rc::new(Targets {
                paths,
                updates,
                rows,
                document_ids,
            })))
        })
    }

    /// `materialize(repo, documents, accept, { fence })`: an async function
    /// resolving the published files `{ path, status }`, sorted by path.
    /// `accept` is called with them before the commit (`await accept?.(files)`).
    pub(super) fn materialize(
        self: &Rc<Self>,
        ctx: &Ctx,
        repo: &Repo,
        documents: Vec<W>,
        accept: Option<Rc<dyn Fn(W) -> crate::Ret>>,
        fence: Option<Fence>,
    ) -> WPromise {
        let (ledger, ctx, repo) = (self.clone(), ctx.clone(), repo.clone());
        async_fn(async move {
            let disabled = ledger.inactive(&ctx, &repo).await?;
            let targets = ledger
                .materialization_targets(&ctx, &repo, documents, disabled, fence, false)
                .await?;
            for (document, doc) in &targets.updates {
                repo.db.set(&W::String(document.clone()), doc)?;
            }
            let mut rows: Vec<(String, W, W, W)> = Vec::new();
            for (index, (file, before, after)) in targets.rows.iter().enumerate() {
                if !equal(before, after) {
                    rows.push((
                        file.clone(),
                        before.clone(),
                        after.clone(),
                        targets.document_ids[index].clone(),
                    ));
                }
            }
            if !rows.is_empty() {
                let id = crate::seams::draw_uuid("materialization");
                let values = rows
                    .iter()
                    .map(|(file, before, after, document)| {
                        let mut row = vec![
                            ("path", text(file)),
                            ("before", before.clone()),
                            ("after", after.clone()),
                        ];
                        if !document.is_undefined() {
                            row.push(("documentID", document.clone()));
                        }
                        object(row)
                    })
                    .collect();
                repo.db
                    .set_list(
                        &ctx,
                        &text(&format!("materializations/{id}")),
                        crate::store::Values::Array(values),
                        false,
                        0.0,
                        None,
                    )
                    .await?;
                repo.db.set(
                    &text("materialization.json"),
                    &object(vec![("id", text(&id))]),
                )?;
                advance_file_epoch(&repo);
            }
            let mut files: Vec<(String, &'static str)> = rows
                .iter()
                .map(|(file, before, after, _)| {
                    let status = if !truthy(before) {
                        "added"
                    } else if !truthy(after) {
                        "deleted"
                    } else {
                        "modified"
                    };
                    (file.clone(), status)
                })
                .collect();
            // `left.path < right.path`: UTF-16 code unit order.
            files.sort_by(|(a, _), (b, _)| js(a).units().cmp(js(b).units()));
            let files = W::Array(
                files
                    .into_iter()
                    .map(|(file, status)| {
                        object(vec![("path", text(&file)), ("status", text(status))])
                    })
                    .collect(),
            );
            // Commit the result and decision in the same durable intent as its writes.
            // Recovery must not rediscover an empty diff and lose the original receipt.
            match &accept {
                Some(accept) => {
                    super::super::await_call(accept(files.clone())).await?;
                }
                None => super::super::await_undefined().await?,
            }
            let meta = repo.meta.borrow().clone();
            repo.db.set(&text("meta.json"), &meta)?;
            // Snapshot readers answer from the tree before this intent until it is
            // applied (readSnapshot); only while this owner applies it.
            if !rows.is_empty()
                && let Some(tree) = repo.db.tree()
                && !repo.snapshot
            {
                let mut materializing = ledger.materializing.borrow_mut();
                materializing.retain(|(root, _)| *root != repo.root);
                materializing.push((repo.root.clone(), tree));
            }
            let outcome: Result<(), W> = async {
                repo.db.commit(&ctx, None).await?;
                ledger.recover(&ctx, repo.clone()).await?;
                Ok(())
            }
            .await;
            // finally
            if !rows.is_empty() {
                ledger
                    .materializing
                    .borrow_mut()
                    .retain(|(root, _)| *root != repo.root);
            }
            outcome?;
            Ok(Resolution::Value(files))
        })
    }

    /// `fileRestoreSelection(repo, input)`: an async function resolving the
    /// selected operations and the sessions of their lineage (`{ members,
    /// operations }`, each a `Set` in insertion order).
    pub(super) fn file_restore_selection(
        self: &Rc<Self>,
        ctx: &Ctx,
        repo: Option<Repo>,
        input: &W,
    ) -> Promise<Rc<Selection>, W> {
        let (ctx, input) = (ctx.clone(), input.clone());
        async_fn(async move {
            let calls = input.get("calls");
            let mut invalid = !valid_id(&input.get("sessionID"))
                || !valid_id(&input.get("revision"))
                || !matches!(&calls, W::Array(items) if !items.is_empty());
            if !invalid {
                for call in super::super::for_of(&calls)? {
                    if !valid_id(&prop(&call, "sessionID")?)
                        || !valid_id(&prop(&call, "callID")?)
                        || !valid_id(&prop(&call, "messageID")?)
                    {
                        invalid = true;
                        break;
                    }
                }
            }
            if invalid {
                return Err(change_error("mutation_history_unavailable", 409.0));
            }
            let session_id = input.get("sessionID");
            let mut members: Vec<W> = vec![session_id.clone()];
            let mut operations: Vec<W> = Vec::new();
            for call in super::super::for_of(&calls)? {
                let Some(repo) = repo.as_ref() else {
                    return Err(type_error("Cannot read properties of null (reading 'db')"));
                };
                let scope_key = {
                    let mut scope_key = to_js_string(&call.get("sessionID"));
                    scope_key.push_str("\0");
                    scope_key.push_units(to_js_string(&call.get("callID")).units());
                    W::String(scope_key)
                };
                let entry = repo.get(&ctx, key("calls", &scope_key)?).await?;
                let lease = if truthy(&entry) {
                    repo.get(&ctx, key("leases", &prop(&entry, "token")?)?)
                        .await?
                } else {
                    entry.clone()
                };
                let cancelled = repo.get(&ctx, key("cancelled-calls", &scope_key)?).await?;
                // No-start receipts have no operation to restore.
                if super::super::never_started_call(
                    &call,
                    &call.get("sessionID"),
                    &repo.logical_directory,
                    &entry,
                    &lease,
                    &cancelled,
                )? {
                    continue;
                }
                let result = match &lease {
                    W::Undefined | W::Null => W::Undefined,
                    lease => lease.get("result"),
                };
                let operation = match &result {
                    W::Undefined | W::Null => W::Undefined,
                    result => result.get("operationID"),
                };
                if !super::super::seq_str(&or_null(lease.get("state")), "published")
                    || !truthy(&operation)
                {
                    return Err(change_error("mutation_history_unavailable", 409.0));
                }
                if !super::super::seq(
                    &call.get("messageID"),
                    &prop(&prop(&lease, "scope")?, "messageID")?,
                ) {
                    return Err(change_error("capture_identity_mismatch", 409.0));
                }
                let mut id = call.get("sessionID");
                let mut seen: Vec<W> = Vec::new();
                while !super::super::seq(&id, &session_id) {
                    if !truthy(&id)
                        || seen
                            .iter()
                            .any(|known| super::super::same_value_zero(known, &id))
                    {
                        return Err(change_error("invalid_session_lineage", 409.0));
                    }
                    seen.push(id.clone());
                    set_add(&mut members, id.clone());
                    let session = repo.get(&ctx, key("sessions", &id)?).await?;
                    id = match &session {
                        W::Undefined | W::Null => W::Undefined,
                        session => session.get("parentID"),
                    };
                }
                set_add(&mut operations, operation);
            }
            if operations.is_empty() {
                return Err(change_error("mutation_history_unavailable", 409.0));
            }
            Ok(Resolution::Value(Rc::new(Selection {
                members,
                operations: Rc::new(operations),
            })))
        })
    }

    /// `fileRestoreProof(repo, input, operations, inputs = new Set())`: an
    /// async function resolving `{ version: 1, digest }` (a preview's and
    /// `prepareFileRestore`'s with no inputs, `settleRevert`'s with the
    /// inputs its reconciliation found).
    pub(super) fn file_restore_proof(
        self: &Rc<Self>,
        ctx: &Ctx,
        repo: &Repo,
        input: &W,
        operations: Rc<Vec<W>>,
        inputs: Rc<HashSet<String>>,
    ) -> WPromise {
        let (ledger, ctx, repo, input) = (self.clone(), ctx.clone(), repo.clone(), input.clone());
        async_fn(async move {
            let session_id = input.get("sessionID");
            // Any live writable view may publish a later edit based on the bytes being restored.
            let leases = agen::for_await(repo.db.entries(&ctx, &text("leases")));
            while let Some(row) = leases.next().await? {
                let step: Result<bool, W> = async {
                    let lease = row.get("value");
                    let state = prop(&lease, "state")?;
                    if !super::super::one_of(&state, &["preparing", "ready"])
                        || super::super::one_of(&lease.get("preparation"), &["none", "read-only"])
                    {
                        return Ok(true);
                    }
                    let mut id = prop(&prop(&lease, "scope")?, "sessionID")?;
                    let mut seen: Vec<W> = Vec::new();
                    while truthy(&id)
                        && !super::super::seq(&id, &session_id)
                        && !seen
                            .iter()
                            .any(|known| super::super::same_value_zero(known, &id))
                    {
                        seen.push(id.clone());
                        let session = repo.get(&ctx, key("sessions", &id)?).await?;
                        id = match &session {
                            W::Undefined | W::Null => W::Undefined,
                            session => session.get("parentID"),
                        };
                    }
                    Ok(super::super::seq(&id, &session_id))
                }
                .await;
                match step {
                    Ok(true) => {}
                    Ok(false) => {
                        return Err(leases
                            .close_throw(change_error("restore_proof_stale", 409.0))
                            .await);
                    }
                    Err(reason) => return Err(leases.close_throw(reason).await),
                }
            }
            let mut disabled: HashSet<JsStr> = (*ledger.inactive(&ctx, &repo).await?).clone();
            let mut documents: Vec<W> = Vec::new();
            let mut selected_ops: Vec<(W, W)> = Vec::new();
            // port: for-of over an awaited value
            for id in operations.iter() {
                let op = repo.get(&ctx, key("operations", id)?).await?;
                if !truthy(&op) || !matches!(op.get("files"), W::Array(_)) {
                    return Err(change_error("mutation_history_unavailable", 409.0));
                }
                let conflicts = op.get("conflicts");
                if truthy(&conflicts) {
                    let listed = agen::for_await(repo.db.list(&ctx, &conflicts));
                    if listed.next().await?.is_some() {
                        return Err(listed
                            .close_throw(change_error("mutation_history_unavailable", 409.0))
                            .await);
                    }
                }
                match selected_ops
                    .iter_mut()
                    .find(|(known, _)| super::super::same_value_zero(known, id))
                {
                    Some(slot) => slot.1 = op.clone(),
                    None => selected_ops.push((id.clone(), op.clone())),
                }
                let name = to_js_string(id);
                if truthy(&input.get("redo")) && truthy(&op.get("active")) {
                    disabled.remove(&name);
                } else {
                    disabled.insert(name);
                }
                for file in super::super::for_of(&op.get("files"))? {
                    set_add(&mut documents, file);
                }
            }
            let mut selected = Vec::new();
            for id in &documents {
                let doc = repo.get(&ctx, key("files", id)?).await?;
                if !truthy(&doc) {
                    return Err(change_error("mutation_history_unavailable", 409.0));
                }
                selected.push(doc);
            }
            let disabled = Rc::new(disabled);
            let targets = ledger
                .materialization_targets(
                    &ctx,
                    &repo,
                    selected.clone(),
                    disabled.clone(),
                    None,
                    true,
                )
                .await?;
            for doc in &selected {
                let revisions = ledger.revisions_for(&ctx, &repo, &doc.get("id")).await?;
                let update_key = to_js_string(&key("files", &doc.get("id"))?);
                let projected = targets
                    .updates
                    .iter()
                    .find(|(known, _)| *known == update_key)
                    .map_or(W::Undefined, |(_, update)| update.get("published"));
                let field = |value: &W, name: &str| match value {
                    W::Undefined | W::Null => W::Undefined,
                    value => value.get(name),
                };
                let published = doc.get("published");
                if (equal(&published, &projected)
                    && super::super::seq(&field(&published, "path"), &field(&projected, "path"))
                    && super::super::seq(
                        &field(&published, "sequence"),
                        &field(&projected, "sequence"),
                    ))
                    || revisions
                        .iter()
                        .any(|revision| truthy(&revision.get("binary")))
                {
                    continue;
                }
                // port: for-of over an awaited value
                for revision in &revisions {
                    let owner = revision.get("owner");
                    if !truthy(&owner)
                        || operations
                            .iter()
                            .any(|known| super::super::same_value_zero(known, &owner))
                        || disabled_has(&disabled, &owner)
                    {
                        continue;
                    }
                    let later = repo.get(&ctx, key("operations", &owner)?).await?;
                    if !truthy(&later) {
                        return Err(change_error("mutation_history_unavailable", 409.0));
                    }
                    for (_, selected_op) in &selected_ops {
                        if !super::super::includes(
                            &selected_op.get("files"),
                            &doc.get("id"),
                            "selectedOp.files",
                        )? {
                            continue;
                        }
                        let (later_sequence, selected_sequence) =
                            (later.get("sequence"), selected_op.get("sequence"));
                        if !is_safe_integer(&later_sequence) || !is_safe_integer(&selected_sequence)
                        {
                            return Err(change_error("mutation_history_unavailable", 409.0));
                        }
                        if to_number(&later_sequence) <= to_number(&selected_sequence) {
                            continue;
                        }
                        // A later edit based on this owner may have reused its unchanged runs.
                        let base = later.get("baseSequence");
                        if !is_safe_integer(&base)
                            || to_number(&base) >= to_number(&selected_sequence)
                        {
                            return Err(change_error("mutation_history_unavailable", 409.0));
                        }
                    }
                }
            }
            let current = ledger
                .active_paths_for(&ctx, &repo, targets.paths.clone(), Rc::new(Vec::new()))
                .await?;
            let mut sorted = targets.rows.clone();
            sort_checked(&mut sorted, |(a, _, _), (b, _, _)| {
                locale_order(&js(a), &js(b))
            })?;
            let side = |entry: &W| {
                if !truthy(entry) {
                    return entry.clone();
                }
                W::Array(vec![
                    entry.get("hash"),
                    entry.get("mode"),
                    super::super::permissions(entry).unwrap_or(W::Null),
                ])
            };
            let mut rows = Vec::new();
            // port: for-of over an awaited value
            for (file, actual, after) in &sorted {
                if super::under_input(file, &inputs) {
                    return Err(change_error("restore_proof_stale", 409.0));
                }
                let published = current
                    .get(file)
                    .map_or(W::Undefined, |doc| doc.get("published"));
                let before = if truthy(&published.get("deleted")) {
                    W::Null
                } else {
                    or_null(published)
                };
                if !equal(&before, actual) {
                    return Err(change_error("working_tree_changed", 409.0));
                }
                rows.push(W::Array(vec![text(file), side(&before), side(after)]));
            }
            let graph = Promise::all(
                ["operations", "files", "runs", "revisions"]
                    .iter()
                    .map(|prefix| {
                        Resolution::Promise(repo.db.committed_identity(&ctx, &text(prefix)))
                    })
                    .collect(),
            )
            .await?;
            let mut calls: Vec<(JsStr, W)> = Vec::new();
            for call in super::super::for_of(&input.get("calls"))? {
                let triple = vec![
                    call.get("sessionID"),
                    call.get("messageID"),
                    call.get("callID"),
                ];
                let mut shown = JsStr::new();
                for (index, part) in triple.iter().enumerate() {
                    if index > 0 {
                        shown.push_str(",");
                    }
                    shown.push_units(to_js_string(part).units());
                }
                calls.push((shown, W::Array(triple)));
            }
            calls.sort_by(|(a, _), (b, _)| a.units().cmp(b.units()));
            let mut operation_ids: Vec<W> = operations.iter().cloned().collect();
            operation_ids.sort_by(|a, b| to_js_string(a).units().cmp(to_js_string(b).units()));
            let proof = W::Array(vec![
                session_id,
                input.get("revision"),
                W::Bool(matches!(input.get("redo"), W::Bool(true))),
                W::Array(calls.into_iter().map(|(_, call)| call).collect()),
                W::Array(operation_ids),
                W::Array(graph),
                W::Array(rows),
            ]);
            let serialized = super::super::stringify(&proof)?.unwrap_or_default();
            Ok(Resolution::Value(object(vec![
                ("version", W::Number(1.0)),
                ("digest", text(&odb::sha256_hex(&serialized.to_utf8()))),
            ])))
        })
    }

    /// `previewFileRestore(input)`: `locked(input.directory, …, { requireExisting: true })`.
    pub(crate) fn preview_file_restore(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = prop(input, "directory")?;
        let (ledger, input) = (self.clone(), input.clone());
        Ok(self.locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ledger, ctx, input) = (ledger.clone(), ctx.clone(), input.clone());
                Ok(Resolution::Promise(async_fn(async move {
                    let selection = ledger
                        .file_restore_selection(&ctx, repo.clone(), &input)
                        .await?;
                    let repo = repo.expect("a selection without a ledger throws");
                    Ok(Resolution::Promise(ledger.file_restore_proof(
                        &ctx,
                        &repo,
                        &input,
                        selection.operations.clone(),
                        Rc::new(HashSet::new()),
                    )))
                })))
            }),
            LockedOptions {
                require_existing: true,
                ..LockedOptions::default()
            },
        ))
    }
}
