//! `lib/session-changes-receipts.js` as far as plan package X2d-3c needs it:
//! `receiptInputFingerprint`, `receiptPath` and `storeSessionChangeReceipt`
//! (an exact receipt stored as two change trees, its patches one record each
//! under `receipt-patches/<id>/`), with `changeTreeEntries` of
//! `session-changes-snapshot.js`. `recordReceipts`, `recordReceipt`,
//! `importHistorical` and `recordExecution` call them from
//! `change_runtime.rs`.
//!
//! A receipt's bytes reach Git as the JavaScript sends them: a text or a
//! `Buffer` in one write, a confined receipt's `byteStream` (an input stream
//! the process pulls from the host, `proto`) chunk by chunk into `hash-object
//! -w --stdin --no-filters` (`git::Input::Stream`). Patches are sorted by
//! UTF-16 code unit (decision D25, X2d-0), never by a locale.
//!
//! One JavaScript async function is one `async_fn`, one `await` one
//! `.await`, as in `change_runtime.rs`.
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use ledger_core::js::JsStr;

use crate::WPromise;
use crate::agen::{self, Abrupt, Co};
use crate::change_runtime::{
    Repo, equal_entry, lower_hex, member, nullish_or, prop, safe_change_path, seq, seq_str, spread,
    trim,
};
use crate::change_snapshot::{self, make_change_tree};
use crate::change_tools::session_change_patch_files;
use crate::ctx::{Ctx, type_error};
use crate::git::{self, GitOptions, Input, change_error};
use crate::host;
use crate::js::{Resolution, async_fn};
use crate::node::odb;
use crate::store::{change_key, stringify};
use crate::value::{W, to_js_string, truthy};

fn text(value: &str) -> W {
    W::string(value)
}

/// `receiptPatchesKey(id)`.
pub(crate) fn receipt_patches_key(id: &W) -> W {
    text(&format!("receipt-patches/{}", to_js_string(id)))
}

/// `MODES.has(value)`.
fn known_mode(value: &W) -> bool {
    ["100644", "100755", "120000"]
        .iter()
        .any(|mode| seq_str(value, mode))
}

/// `typeof value?.byteStream?.[Symbol.asyncIterator] === 'function'`.
fn byte_stream(value: &W) -> Option<Rc<dyn crate::value::Stream>> {
    match value.get("byteStream") {
        W::Stream(stream) => Some(stream),
        _ => None,
    }
}

/// `Buffer.isBuffer(value?.bytes)`.
fn buffer(value: &W) -> Option<Rc<Vec<u8>>> {
    match value.get("bytes") {
        W::Bytes(bytes) => Some(bytes),
        _ => None,
    }
}

/// `/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(value)`: the value as `test`
/// converts it to a string.
fn object_id(value: &W) -> bool {
    let shown = W::String(to_js_string(value));
    lower_hex(&shown, 40) || lower_hex(&shown, 64)
}

/// `value !== null && typeof value === 'object'`.
fn is_object(value: &W) -> bool {
    matches!(
        value,
        W::Object(_) | W::Array(_) | W::Bytes(_) | W::Error(_) | W::Stream(_)
    )
}

/// `isObjectEntry(value)`.
fn is_object_entry(value: &W) -> bool {
    is_object(value) && object_id(&value.get("oid")) && known_mode(&value.get("mode"))
}

/// `typeof value === 'string'`.
fn is_string(value: &W) -> bool {
    matches!(value, W::String(_))
}

/// `Object.hasOwn(value, key)` of a value already known to be an object.
fn has_own(value: &W, key: &str) -> bool {
    match value {
        W::Object(object) => object.get(key).is_some(),
        W::Error(error) => error.field(key).is_some(),
        _ => false,
    }
}

/// `receiptInputFingerprint(input)`: the hex digest of a receipt's fields
/// (a byte stream by its declared hash and mode, a `Buffer` by its bytes),
/// or `null` when its files are not an array of well-formed files.
pub(crate) fn receipt_input_fingerprint(input: &W) -> Result<W, W> {
    let W::Array(files) = input.get("files") else {
        return Ok(W::Null);
    };
    let mut digest = odb::Sha256::new();
    let add = |digest: &mut odb::Sha256, value: &W| -> Result<(), W> {
        if byte_stream(value).is_some() {
            let line = format!(
                "stream:{}:{}",
                to_js_string(&value.get("sha256")).to_string_lossy(),
                to_js_string(&value.get("mode")).to_string_lossy()
            );
            digest.update(line.as_bytes());
        } else if let Some(bytes) = buffer(value) {
            let mut head = format!("b{}:", bytes.len()).into_bytes();
            head.extend_from_slice(&to_js_string(&value.get("mode")).to_utf8());
            head.push(b':');
            digest.update(&head);
            digest.update(&bytes);
        } else if let W::String(value) = value {
            let bytes = value.to_utf8();
            digest.update(format!("s{}:", bytes.len()).as_bytes());
            digest.update(&bytes);
        } else {
            let value = nullish_or(value.clone(), || W::Null);
            let json = stringify(&value)?.unwrap_or_default();
            digest.update(&json.to_utf8());
        }
        digest.update(&[0]);
        Ok(())
    };
    add(
        &mut digest,
        &W::Bool(!matches!(input.get("complete"), W::Bool(false))),
    )?;
    if !matches!(input.get("publicationSequence"), W::Undefined) {
        add(&mut digest, &text("publicationSequence"))?;
        add(&mut digest, &input.get("publicationSequence"))?;
    }
    for file in &files {
        if !truthy(file) || !is_object(file) {
            return Ok(W::Null);
        }
        if !is_string(&file.get("path"))
            || (!is_string(&file.get("patch"))
                && (!has_own(file, "before") || !has_own(file, "after")))
        {
            return Ok(W::Null);
        }
        for key in ["path", "oldPath", "patch", "before", "after"] {
            add(&mut digest, &file.get(key))?;
        }
    }
    Ok(text(&digest.digest_hex()))
}

/// `receiptPath(directory, inputDirectory, canonicalInputDirectory, file)`:
/// the file relative to the project, refused unless safe.
pub(crate) fn receipt_path(
    directory: &str,
    input_directory: &str,
    canonical: &str,
    file: &W,
) -> Result<W, W> {
    let W::String(name) = file else {
        return Err(change_error("unsupported_path", 409.0));
    };
    if name.is_empty() || name.units().contains(&0) {
        return Err(change_error("unsupported_path", 409.0));
    }
    let file = name.to_string_lossy();
    let absolute = if file.starts_with('/') && file.starts_with(&format!("{input_directory}/")) {
        odb::resolve(canonical, &crate::ledger::relative(input_directory, &file))
    } else {
        odb::resolve(canonical, &file)
    };
    let relative = text(&crate::ledger::relative(directory, &absolute));
    if !safe_change_path(&relative) {
        return Err(change_error("unsupported_path", 409.0));
    }
    Ok(relative)
}

/// `buffer.toString().trim()` of a Git command's output.
fn output_text(output: &W) -> W {
    match output {
        W::Bytes(bytes) => W::String(trim(&git::utf8_text(bytes))),
        _ => W::String(JsStr::new()),
    }
}

/// `changeTreeEntries(repo, tree)`: an async generator of `[file, { mode,
/// oid }]`, one per blob of `ls-tree -r -z`; anything else is refused.
pub(crate) fn change_tree_entries(ctx: &Ctx, repo: &Repo, tree: W) -> agen::AsyncGen<W, W> {
    let (ctx, repo) = (ctx.clone(), repo.clone());
    agen::async_gen(move |co: Co<W, W>| async move {
        let rows = agen::for_await(git::git_tokens(
            &ctx,
            &repo.storage,
            &[
                String::from("--git-dir"),
                repo.git_dir.clone(),
                String::from("ls-tree"),
                String::from("-r"),
                String::from("-z"),
                to_js_string(&tree).to_string_lossy(),
            ],
            &GitOptions::default(),
        ));
        while let Some(row) = rows.next().await? {
            let step: Result<(), Abrupt<W, W>> = async {
                let row = to_js_string(&row);
                let units = row.units();
                // `row.indexOf('\t')`, then `row.slice(0, tab)` and `row.slice(tab + 1)`.
                let tab = units.iter().position(|unit| *unit == u16::from(b'\t'));
                let (head, name) = match tab {
                    Some(at) => (&units[..at], &units[at + 1..]),
                    None => (&units[..units.len().saturating_sub(1)], units),
                };
                let fields: Vec<W> = head
                    .split(|unit| *unit == u16::from(b' '))
                    .map(|part| W::String(JsStr::from_units(part.to_vec())))
                    .collect();
                let field = |at: usize| fields.get(at).cloned().unwrap_or(W::Undefined);
                if !seq_str(&field(1), "blob") {
                    return Err(Abrupt::Throw(change_error("unsupported_file_type", 409.0)));
                }
                co.yield_(Resolution::Value(W::Array(vec![
                    W::String(JsStr::from_units(name.to_vec())),
                    W::object(vec![("mode", field(0)), ("oid", field(2))]),
                ])))
                .await?;
                Ok(())
            }
            .await;
            if let Err(abrupt) = step {
                return Err(rows.exit(abrupt).await);
            }
        }
        Ok(())
    })
}

/// A `Map` keyed by strings, in insertion order.
#[derive(Clone, Default)]
struct Files {
    entries: Vec<(W, W)>,
    index: HashMap<Vec<u16>, usize>,
}

impl Files {
    fn key(file: &W) -> Vec<u16> {
        to_js_string(file).units().to_vec()
    }

    fn set(&mut self, file: &W, entry: W) {
        match self.index.get(&Self::key(file)) {
            Some(at) => self.entries[*at].1 = entry,
            None => {
                self.index.insert(Self::key(file), self.entries.len());
                self.entries.push((file.clone(), entry));
            }
        }
    }

    fn get(&self, file: &W) -> W {
        self.index
            .get(&Self::key(file))
            .map_or(W::Undefined, |at| self.entries[*at].1.clone())
    }

    fn rows(&self) -> Vec<W> {
        self.entries
            .iter()
            .map(|(file, entry)| W::Array(vec![file.clone(), entry.clone()]))
            .collect()
    }
}

/// `makeChangeTree(repo, map)` of `[file, entry]` rows.
fn tree_of(ctx: &Ctx, repo: &Repo, rows: Vec<W>) -> WPromise {
    let iterator = agen::from_sync(agen::array(
        rows.into_iter().map(Resolution::Value).collect(),
    ));
    make_change_tree(ctx, repo, iterator, None)
}

/// `for await (const file of input.files)`: the iterator of what the batch
/// check let through (an array, a string's code points, a `Buffer`'s bytes,
/// an input stream).
fn files_iterator(files: &W) -> Result<Rc<dyn agen::AsyncIterator<W, W>>, W> {
    let items: Vec<W> = match files {
        W::Stream(stream) => return Ok(crate::value::stream_iterator(stream.clone())),
        W::Array(items) => items.clone(),
        W::String(text) => text
            .to_string_lossy()
            .chars()
            .map(|character| W::string(&character.to_string()))
            .collect(),
        W::Bytes(bytes) => bytes
            .iter()
            .map(|byte| W::Number(f64::from(*byte)))
            .collect(),
        other => {
            return Err(type_error(&format!(
                "{} is not async iterable",
                to_js_string(other).to_string_lossy()
            )));
        }
    };
    Ok(agen::from_sync(agen::array(
        items.into_iter().map(Resolution::Value).collect(),
    )))
}

/// `repo.run(['hash-object', '-w', '--stdin', '--no-filters'], { input })`, trimmed.
// port: inline await (one JavaScript `await repo.run(…)`, not a JavaScript function)
async fn hash_object(ctx: &Ctx, repo: &Repo, input: Input) -> Result<W, W> {
    let output = change_snapshot::run(
        ctx,
        repo,
        ["hash-object", "-w", "--stdin", "--no-filters"]
            .iter()
            .map(|arg| (*arg).to_owned())
            .collect(),
        &GitOptions {
            input,
            ..GitOptions::default()
        },
    )
    .await?;
    Ok(output_text(&output))
}

/// `content(value)`: an async arrow of `storeSessionChangeReceipt`, the
/// entry of one side of a file (or `null`). A text clears `explicitModes`
/// (`explicit`), as the JavaScript's closure does.
fn content(ctx: &Ctx, repo: &Repo, input: &W, value: W, explicit: Rc<Cell<bool>>) -> WPromise {
    let (ctx, repo, input) = (ctx.clone(), repo.clone(), input.clone());
    async_fn(async move {
        if matches!(value, W::Null) {
            return Ok(Resolution::Value(W::Null));
        }
        let confined = seq_str(&input.get("source"), "confined-execution");
        if confined
            && let Some(stream) = byte_stream(&value)
            && lower_hex(
                &W::String(to_js_string(&nullish_or(value.get("sha256"), || text("")))),
                64,
            )
            && known_mode(&value.get("mode"))
        {
            let oid = hash_object(&ctx, &repo, Input::Stream(stream)).await?;
            return Ok(Resolution::Value(W::object(vec![
                ("oid", oid),
                ("mode", value.get("mode")),
            ])));
        }
        if let Some(bytes) = buffer(&value)
            && known_mode(&value.get("mode"))
            && confined
        {
            let oid = hash_object(&ctx, &repo, Input::Bytes(bytes)).await?;
            return Ok(Resolution::Value(W::object(vec![
                ("oid", oid),
                ("mode", value.get("mode")),
            ])));
        }
        if let W::String(data) = &value {
            explicit.set(false);
            let oid = hash_object(&ctx, &repo, Input::Text(data.clone())).await?;
            return Ok(Resolution::Value(W::object(vec![
                ("oid", oid),
                ("mode", text("100644")),
            ])));
        }
        if !is_object_entry(&value) {
            return Err(change_error("invalid_change_receipt", 400.0));
        }
        let oid = value.get("oid");
        let kind = change_snapshot::run(
            &ctx,
            &repo,
            vec![
                String::from("cat-file"),
                String::from("-t"),
                to_js_string(&oid).to_string_lossy(),
            ],
            &GitOptions::default(),
        )
        .await?;
        if !seq_str(&output_text(&kind), "blob") {
            return Err(change_error("invalid_change_receipt", 400.0));
        }
        Ok(Resolution::Value(W::object(vec![
            ("oid", oid),
            ("mode", value.get("mode")),
        ])))
    })
}

/// `JSON.stringify(value)` for a comparison.
fn json(value: &W) -> Result<Option<JsStr>, W> {
    stringify(value)
}

/// `changeKey(JSON.stringify({ before, after, patches }))`.
fn receipt_fingerprint(before: &W, after: &W, patches: &[W]) -> Result<W, W> {
    let value = W::object(vec![
        ("before", before.clone()),
        ("after", after.clone()),
        ("patches", W::Array(patches.to_vec())),
    ]);
    Ok(text(&change_key(&json(&value)?.unwrap_or_default())))
}

/// `before !== after || patches.some((entry) => entry.additions || entry.deletions || entry.status === 'renamed')`.
fn has_changes(before: &W, after: &W, patches: &[W]) -> bool {
    !seq(before, after)
        || patches.iter().any(|entry| {
            truthy(&entry.get("additions"))
                || truthy(&entry.get("deletions"))
                || seq_str(&entry.get("status"), "renamed")
        })
}

/// `(left, right) => left.file < right.file ? -1 : left.file > right.file ? 1 : 0` (UTF-16 code units).
fn by_file(left: &W, right: &W) -> std::cmp::Ordering {
    let (left, right) = (left.get("file"), right.get("file"));
    match (&left, &right) {
        (W::String(a), W::String(b)) => a.units().cmp(b.units()),
        _ => {
            let (a, b) = (to_js_string(&left), to_js_string(&right));
            a.units().cmp(b.units())
        }
    }
}

/// `sameBlobs(tree, files)`: every blob of the tree is the file's, and no
/// file is left over.
fn same_blobs(ctx: &Ctx, repo: &Repo, tree: W, files: Rc<Files>) -> WPromise {
    let (ctx, repo) = (ctx.clone(), repo.clone());
    async_fn(async move {
        let mut count = 0;
        let entries = agen::for_await(change_tree_entries(&ctx, &repo, tree));
        while let Some(row) = entries.next().await? {
            let (file, entry) = (member(&row, "0"), member(&row, "1"));
            if !seq(&files.get(&file).get("oid"), &entry.get("oid")) {
                entries.close().await?;
                return Ok(Resolution::Value(W::Bool(false)));
            }
            count += 1;
        }
        Ok(Resolution::Value(W::Bool(count == files.entries.len())))
    })
}

/// `storeSessionChangeReceipt(repo, input, existing, canonicalInputDirectory)`:
/// an async function; the operation to put, or `null` when a stored exact
/// receipt is unchanged.
pub(crate) fn store_session_change_receipt(
    ctx: &Ctx,
    repo: &Repo,
    input: W,
    existing: W,
    canonical: String,
) -> WPromise {
    let (ctx, repo) = (ctx.clone(), repo.clone());
    async_fn(async move {
        let (mut before_files, mut after_files) = (Files::default(), Files::default());
        let mut seen: Vec<Vec<u16>> = Vec::new();
        let mut patches: Vec<W> = Vec::new();
        let mut observations = [Files::default(), Files::default()];
        let observed = seq_str(&existing.get("state"), "complete")
            && !seq_str(&existing.get("evidence"), "exact")
            && !truthy(&existing.get("historical"));
        if observed {
            for (side, name) in ["before", "after"].iter().enumerate() {
                let tree = existing.get(name);
                if truthy(&tree) {
                    let entries = agen::for_await(change_tree_entries(&ctx, &repo, tree));
                    while let Some(row) = entries.next().await? {
                        observations[side].set(&member(&row, "0"), member(&row, "1"));
                    }
                }
            }
        }
        let explicit_modes = Rc::new(Cell::new(true));
        let (mut matches_observation, mut count) = (observed, 0usize);
        let directory = repo.directory.clone();
        let requested = to_js_string(&input.get("directory")).to_string_lossy();
        let resolve = |file: &W| receipt_path(&directory, &requested, &canonical, file);
        let files = agen::for_await(files_iterator(&prop(&input, "files")?)?);
        while let Some(file) = files.next().await? {
            let step: Result<(), W> = async {
                count += 1;
                let relative = resolve(&prop(&file, "path")?)?;
                let old_path = if truthy(&prop(&file, "oldPath")?) {
                    resolve(&file.get("oldPath"))?
                } else {
                    relative.clone()
                };
                let key = |value: &W| to_js_string(value).units().to_vec();
                if seen.contains(&key(&relative))
                    || (!seq(&old_path, &relative) && seen.contains(&key(&old_path)))
                {
                    return Err(change_error("invalid_change_receipt", 400.0));
                }
                seen.push(key(&relative));
                seen.push(key(&old_path));
                let patch = file.get("patch");
                if let W::String(patch_text) = &patch {
                    let parsed = session_change_patch_files(&patch, &file.get("path"));
                    let first = parsed.first().cloned().unwrap_or(W::Undefined);
                    let refused =
                        parsed.len() != 1 || !seq(&resolve(&first.get("path"))?, &relative) || {
                            let parsed_old = first.get("oldPath");
                            truthy(&parsed_old) && !seq(&resolve(&parsed_old)?, &old_path)
                        };
                    if refused {
                        return Err(change_error("invalid_change_receipt", 400.0));
                    }
                    let patch_oid =
                        hash_object(&ctx, &repo, Input::Text(patch_text.clone())).await?;
                    let parsed_old = first.get("oldPath");
                    let parsed_old_path = if truthy(&parsed_old) {
                        resolve(&parsed_old)?
                    } else {
                        W::Null
                    };
                    patches.push(W::object(vec![
                        ("file", relative),
                        ("oldPath", parsed_old_path),
                        ("patchOID", patch_oid),
                        ("additions", first.get("additions")),
                        ("deletions", first.get("deletions")),
                        ("status", first.get("status")),
                    ]));
                    explicit_modes.set(false);
                    matches_observation = false;
                    return Ok(());
                }
                let before = content(
                    &ctx,
                    &repo,
                    &input,
                    file.get("before"),
                    explicit_modes.clone(),
                )
                .await?;
                let after = content(
                    &ctx,
                    &repo,
                    &input,
                    file.get("after"),
                    explicit_modes.clone(),
                )
                .await?;
                if !equal_entry(&observations[0].get(&old_path), &before)
                    || !equal_entry(&observations[1].get(&relative), &after)
                {
                    matches_observation = false;
                }
                if truthy(&before) {
                    before_files.set(&old_path, before);
                }
                if truthy(&after) {
                    after_files.set(&relative, after);
                }
                Ok(())
            }
            .await;
            if let Err(error) = step {
                return Err(files.close_throw(error).await);
            }
        }
        if count == 0 && !seq_str(&input.get("source"), "confined-execution") {
            return Err(change_error("invalid_change_receipt", 400.0));
        }
        let mut before = tree_of(&ctx, &repo, before_files.rows()).await?;
        let mut after = tree_of(&ctx, &repo, after_files.rows()).await?;
        let patch_tree = if patches.is_empty() {
            W::Null
        } else {
            let rows = patches
                .iter()
                .map(|entry| {
                    Ok(W::Array(vec![
                        text(&format!(
                            "{}.patch",
                            crate::change_runtime::hash(&entry.get("file"))?
                        )),
                        W::object(vec![
                            ("oid", entry.get("patchOID")),
                            ("mode", text("100644")),
                        ]),
                    ]))
                })
                .collect::<Result<Vec<W>, W>>()?;
            tree_of(&ctx, &repo, rows).await?
        };
        // UTF-16 code units, the same on every machine (decision D25; never the
        // locale's order, under which distinct names can compare equal).
        patches.sort_by(by_file);
        let complete = !matches!(input.get("complete"), W::Bool(false));
        let publication_sequence = if seq_str(&input.get("source"), "confined-execution") {
            nullish_or(input.get("publicationSequence"), || {
                existing.get("publicationSequence")
            })
        } else {
            existing.get("publicationSequence")
        };
        if !matches!(publication_sequence, W::Undefined)
            && (!crate::value::is_safe_integer(&publication_sequence)
                || matches!(publication_sequence, W::Number(value) if value < 1.0))
        {
            return Err(change_error("invalid_change_receipt", 400.0));
        }
        let existing_sequence = existing.get("publicationSequence");
        if !matches!(existing_sequence, W::Undefined)
            && !seq(&publication_sequence, &existing_sequence)
        {
            return Err(change_error("receipt_conflict", 409.0));
        }
        if seq_str(&existing.get("evidence"), "exact") {
            let mut stored_patches = Vec::new();
            let entries = agen::for_await(
                repo.db
                    .entries(&ctx, &receipt_patches_key(&existing.get("id"))),
            );
            while let Some(entry) = entries.next().await? {
                stored_patches.push(entry.get("value"));
            }
            stored_patches.sort_by(by_file);
            // Compare content, including records written before completion was removed
            // from the fingerprint. A stale delivery must never downgrade evidence.
            let old_modes_known = matches!(existing.get("restoreEvidence"), W::Bool(true))
                || matches!(existing.get("restoreVerified"), W::Bool(true));
            let new_modes_known = explicit_modes.get() || matches_observation;
            let conflict = json(&W::Array(stored_patches))? != json(&W::Array(patches.clone()))?
                || ((!seq(&existing.get("before"), &before)
                    || !seq(&existing.get("after"), &after))
                    && ((old_modes_known && new_modes_known)
                        || !truthy(
                            &same_blobs(
                                &ctx,
                                &repo,
                                existing.get("before"),
                                Rc::new(before_files.clone()),
                            )
                            .await?,
                        )
                        || !truthy(
                            &same_blobs(
                                &ctx,
                                &repo,
                                existing.get("after"),
                                Rc::new(after_files.clone()),
                            )
                            .await?,
                        )));
            if conflict {
                return Err(change_error("receipt_conflict", 409.0));
            }
            // Text receipts do not attest modes. A later trusted mode attestation may
            // strengthen the same bytes; subsequent textual replay preserves it.
            if old_modes_known || !new_modes_known {
                before = existing.get("before");
                after = existing.get("after");
            }
            let receipt_complete =
                !matches!(existing.get("receiptComplete"), W::Bool(false)) || complete;
            let restore_evidence = old_modes_known || new_modes_known;
            let restore_verified = receipt_complete && patches.is_empty() && restore_evidence;
            if seq(&existing.get("receiptComplete"), &W::Bool(receipt_complete))
                && seq(&existing.get("restoreVerified"), &W::Bool(restore_verified))
                && old_modes_known == restore_evidence
                && seq(&existing.get("before"), &before)
                && seq(&existing.get("after"), &after)
                && seq(&existing.get("publicationSequence"), &publication_sequence)
            {
                return Ok(Resolution::Value(W::Null));
            }
            let mut op = spread(&existing);
            op.put("before", before.clone());
            op.put("after", after.clone());
            op.put("publicationSequence", publication_sequence);
            op.put(
                "hasChanges",
                W::Bool(has_changes(&before, &after, &patches)),
            );
            op.put(
                "receiptFingerprint",
                receipt_fingerprint(&before, &after, &patches)?,
            );
            op.put("receiptComplete", W::Bool(receipt_complete));
            op.put("restoreEvidence", W::Bool(restore_evidence));
            op.put("restoreVerified", W::Bool(restore_verified));
            op.put(
                "receiptInputFingerprint",
                nullish_or(input.get("receiptInputFingerprint"), || W::Null),
            );
            return Ok(Resolution::Value(W::Object(op)));
        }
        let id = text(&crate::change_runtime::pair_hash(
            &input.get("sessionID"),
            &input.get("callID"),
        ));
        let stale = agen::for_await(repo.db.entries(&ctx, &receipt_patches_key(&id)));
        while let Some(entry) = stale.next().await? {
            if let Err(error) = repo.db.remove(&entry.get("key")) {
                return Err(stale.close_throw(error).await);
            }
        }
        for entry in &patches {
            let key = text(&format!(
                "{}/{}.json",
                to_js_string(&receipt_patches_key(&id)),
                crate::change_runtime::hash(&entry.get("file"))?
            ));
            repo.db.set(&key, entry)?;
        }
        let modes = explicit_modes.get() || matches_observation;
        let mut op = spread(&existing);
        let created = nullish_or(existing.get("createdAt"), || {
            nullish_or(input.get("createdAt"), || W::Number(host::now()))
        });
        for (name, value) in [
            ("id", id),
            ("sessionID", input.get("sessionID")),
            ("messageID", input.get("messageID")),
            ("callID", input.get("callID")),
            ("createdAt", created),
            ("state", text("complete")),
            ("before", before.clone()),
            ("after", after.clone()),
            ("patchTree", patch_tree),
            (
                "hasChanges",
                W::Bool(has_changes(&before, &after, &patches)),
            ),
            ("evidence", text("exact")),
            ("publicationSequence", publication_sequence),
            (
                "source",
                nullish_or(input.get("source"), || text("native-tool")),
            ),
            ("tool", nullish_or(input.get("tool"), || W::Null)),
            ("receiptComplete", W::Bool(complete)),
            (
                "receiptFingerprint",
                receipt_fingerprint(&before, &after, &patches)?,
            ),
            (
                "receiptInputFingerprint",
                nullish_or(input.get("receiptInputFingerprint"), || W::Null),
            ),
            ("restoreEvidence", W::Bool(patches.is_empty() && modes)),
            (
                "restoreVerified",
                W::Bool(complete && patches.is_empty() && modes),
            ),
            (
                "historical",
                W::Bool(matches!(input.get("historical"), W::Bool(true))),
            ),
            ("paths", W::Null),
            ("errorCode", W::Null),
        ] {
            op.put(name, value);
        }
        Ok(Resolution::Value(W::Object(op)))
    })
}

// --- the summary's fold (plan package X2d-3d) ---------------------------------

/// `a < b` as JavaScript compares two values (`None`: undefined, a NaN).
pub(crate) fn js_less(a: &W, b: &W) -> Option<bool> {
    if let (W::String(a), W::String(b)) = (a, b) {
        return Some(a.units() < b.units());
    }
    let (a, b) = (crate::value::to_number(a), crate::value::to_number(b));
    (!a.is_nan() && !b.is_nan()).then_some(a < b)
}

/// `a >= b`.
pub(crate) fn js_ge(a: &W, b: &W) -> bool {
    js_less(a, b).is_some_and(|less| !less)
}

/// `a <= b`.
pub(crate) fn js_le(a: &W, b: &W) -> bool {
    js_less(b, a).is_some_and(|less| !less)
}

/// One chain of `foldSessionChange`: `{ before, after, firstSequence, lastSequence }`.
#[derive(Clone)]
struct Chain {
    before: W,
    after: W,
    first: W,
    last: W,
}

/// A file's entry of `foldSessionChange`: `{ chains, hasPatch,
/// segmentCount, sessions (a Set), ambiguous?, reviewMode, before, after }`.
#[derive(Clone)]
pub(crate) struct Fold {
    chains: Vec<Chain>,
    pub(crate) has_patch: bool,
    segment_count: f64,
    /// `sessions`: a `Set`, in insertion order (SameValueZero).
    pub(crate) sessions: Vec<W>,
    ambiguous: bool,
    /// `'net'` or `'segments'`.
    pub(crate) segments: bool,
    pub(crate) before: W,
    pub(crate) after: W,
}

fn defined(value: &W) -> bool {
    !matches!(value, W::Undefined)
}

/// `a ?? b` of a chain's sequence that may be absent.
fn sequence_or(value: Option<&W>, other: impl FnOnce() -> W) -> W {
    match value {
        Some(value) if !matches!(value, W::Undefined | W::Null) => value.clone(),
        _ => other(),
    }
}

/// `foldSessionChange(previous, change, sessionID, publicationSequence)`:
/// historical delivery can precede an earlier publication, so only unique
/// byte-and-mode boundaries join; disconnected or branching histories stay
/// segments.
pub(crate) fn fold_session_change(
    previous: Option<Fold>,
    change: &W,
    session: &W,
    sequence: &W,
) -> Fold {
    let had_previous = previous.is_some();
    let mut entry = previous.unwrap_or(Fold {
        chains: Vec::new(),
        has_patch: false,
        segment_count: 0.0,
        sessions: Vec::new(),
        ambiguous: false,
        segments: false,
        before: W::Undefined,
        after: W::Undefined,
    });
    if !entry
        .sessions
        .iter()
        .any(|seen| crate::change_runtime::same_value_zero(seen, session))
    {
        entry.sessions.push(session.clone());
    }
    entry.segment_count += 1.0;
    let patch = truthy(&change.get("patchOID"));
    entry.has_patch = entry.has_patch || patch;
    let (change_before, change_after) = (change.get("before"), change.get("after"));
    if !patch {
        let left: Vec<usize> = (0..entry.chains.len())
            .filter(|at| {
                let chain = &entry.chains[*at];
                equal_entry(&chain.after, &change_before)
                    && !(defined(sequence) && defined(&chain.last) && js_ge(&chain.last, sequence))
            })
            .collect();
        let right: Vec<usize> = (0..entry.chains.len())
            .filter(|at| {
                let chain = &entry.chains[*at];
                equal_entry(&chain.before, &change_after)
                    && !(defined(sequence)
                        && defined(&chain.first)
                        && js_le(&chain.first, sequence))
            })
            .collect();
        let (l0, r0) = (left.first().copied(), right.first().copied());
        let joins_backwards = match (l0, r0) {
            (Some(l), Some(r)) if l != r => {
                let (left, right) = (&entry.chains[l], &entry.chains[r]);
                defined(&left.last) && defined(&right.first) && js_ge(&left.last, &right.first)
            }
            _ => false,
        };
        if left.len() > 1 || right.len() > 1 || joins_backwards {
            entry.ambiguous = true;
        }
        if left.len() <= 1 && right.len() <= 1 && !joins_backwards {
            let left_chain = l0.map(|at| entry.chains[at].clone());
            let right_chain = r0.map(|at| entry.chains[at].clone());
            let before = left_chain
                .as_ref()
                .map_or_else(|| change_before.clone(), |chain| chain.before.clone());
            let after = match (&right_chain, r0 != l0) {
                (Some(chain), true) => chain.after.clone(),
                _ => change_after.clone(),
            };
            let first = sequence_or(left_chain.as_ref().map(|chain| &chain.first), || {
                sequence_or(Some(sequence), || {
                    right_chain
                        .as_ref()
                        .map_or(W::Undefined, |chain| chain.first.clone())
                })
            });
            let last = sequence_or(right_chain.as_ref().map(|chain| &chain.last), || {
                sequence_or(Some(sequence), || {
                    left_chain
                        .as_ref()
                        .map_or(W::Undefined, |chain| chain.last.clone())
                })
            });
            let mut at = 0;
            entry.chains.retain(|_| {
                let keep = Some(at) != l0 && Some(at) != r0;
                at += 1;
                keep
            });
            entry.chains.push(Chain {
                before,
                after,
                first,
                last,
            });
        } else {
            entry.chains.push(Chain {
                before: change_before.clone(),
                after: change_after.clone(),
                first: sequence.clone(),
                last: sequence.clone(),
            });
        }
    }
    entry.segments = entry.has_patch || entry.ambiguous || entry.chains.len() != 1;
    entry.before = if !entry.segments {
        entry.chains[0].before.clone()
    } else if had_previous {
        entry.before.clone()
    } else {
        change_before
    };
    entry.after = if !entry.segments {
        entry.chains[0].after.clone()
    } else {
        change_after
    };
    entry
}

/// `exactSessionChanges(repo, op)`: an async generator. Historical v1/v2
/// native receipts were already file-scoped, even when their capture window
/// overlapped; snapshot-only records never acquire authority.
pub(crate) fn exact_session_changes(ctx: &Ctx, repo: &Repo, op: W) -> agen::AsyncGen<W, W> {
    let (ctx, repo) = (ctx.clone(), repo.clone());
    agen::async_gen(move |co: Co<W, W>| async move {
        if !seq_str(&op.get("evidence"), "exact") && !truthy(&op.get("historical")) {
            return Ok(());
        }
        let (before, after) = (op.get("before"), op.get("after"));
        let changes = agen::for_await(change_snapshot::changed_entries(
            &ctx,
            &repo,
            before.clone(),
            after.clone(),
            W::Null,
        ));
        while let Some(change) = changes.next().await? {
            let step: Result<(), Abrupt<W, W>> = async {
                let mut value = spread(&change);
                value.put("beforeTree", before.clone());
                value.put("afterTree", after.clone());
                co.yield_(Resolution::Value(W::Object(value))).await?;
                Ok(())
            }
            .await;
            if let Err(abrupt) = step {
                return Err(changes.exit(abrupt).await);
            }
        }
        let patches = agen::for_await(repo.db.entries(&ctx, &receipt_patches_key(&op.get("id"))));
        while let Some(entry) = patches.next().await? {
            let step: Result<(), Abrupt<W, W>> = async {
                let mut value = spread(&entry.get("value"));
                value.put("patchTree", op.get("patchTree"));
                co.yield_(Resolution::Value(W::Object(value))).await?;
                Ok(())
            }
            .await;
            if let Err(abrupt) = step {
                return Err(patches.exit(abrupt).await);
            }
        }
        Ok(())
    })
}
