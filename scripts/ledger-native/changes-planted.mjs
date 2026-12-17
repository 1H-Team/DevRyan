#!/usr/bin/env node
// Planted bugs in the native change service's read path (plan package
// X2d-3a, ledger-native/src/change_runtime.rs), its session change
// capture (X2d-3b, ledger-native/src/change_snapshot.rs), its receipts
// and executions (X2d-3c, change_receipts.rs, change_tools.rs and
// change_runtime.rs) and its summaries, restore and deletion (X2d-3d,
// change_runtime.rs): each is one small change to
// the Rust in a copy of the workspace, built as the test-hooks build
// (devryan-ledger), then run against the change mode's segment replay
// (dual-run-harness.mjs --service=changes --suite=segments) at the scenario,
// cut and crash point named for it. The row of that name must fail with the
// check named for the bug among its differences. The unchanged copy must
// pass every case first. One build or one run at a time.
//
//   node scripts/ledger-native/changes-planted.mjs [--only='<name>;<name>'] [--dry]
//
// Exit status 0 when every bug was caught by its named check, 1 otherwise; a
// JSON summary is the last line. `--dry` only checks that every plant's text
// occurs once in the worktree.
import { spawnSync } from 'node:child_process';
import { copyFileSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

import { workspaceCopy } from '../build-ledger-native.mjs';
import { LEDGER_HOOKS_BUILD_ARGS } from './workspace.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const C = 'ledger-native/src/change_runtime.rs';
const S = 'ledger-native/src/change_snapshot.rs';
const R = 'ledger-native/src/change_receipts.rs';
const T = 'ledger-native/src/change_tools.rs';
const HARNESS = 'scripts/ledger-dual-run/dual-run-harness.mjs';

/** A segment case: the scenario, its cut, the crash point if any, and the row that must fail. */
const segment = (scenario, cut, crash) => ({ args: [`--scenario=${scenario}`, `--cuts=${cut}`, `--crash=${crash ?? 'none'}`], row: `${crash ?? scenario}@${cut}` });

export const BUGS = Object.freeze([
  { name: 'P1 a diff page cut one byte short', check: 'call-result', case: segment('S6', 4),
    edits: [{ file: C, find: 'let mut length = DIFF_BYTES.min(bytes_read);', replace: 'let mut length = DIFF_BYTES.min(bytes_read).saturating_sub(1);' }] },
  { name: 'P2 the next diff cursor off by one', check: 'call-result', case: segment('S6', 4),
    edits: [{ file: C, find: 'number_to_string(offset + page_bytes)', replace: 'number_to_string(offset + page_bytes + 1.0)' }] },
  { name: 'P3 a V1 session field dropped in migration', check: 'store-records', case: segment('S11', 0),
    edits: [{ file: C, find: 'let value = put(&entry, "issues", W::Array(Vec::new()));',
      replace: 'let value = put(&W::Object(without(&spread(&entry), "firstUserMessageID")), "issues", W::Array(Vec::new()));' }] },
  { name: 'P4 a summary page\'s files in another order', check: 'call-result', case: segment('S15', 0),
    edits: [{ file: C, find: '.collect::<Result<Vec<W>, W>>()?,', replace: '.rev()\n                        .collect::<Result<Vec<W>, W>>()?,' }] },
  { name: 'P5 the diff cache written in place, not through a temporary', check: 'call-result', case: segment('S6', 4, 'C11'),
    edits: [{ file: C, find: '                                    &temporary,\n                                    &GitOptions::default(),\n                                )\n                                .await?;\n                                nfs::rename(&temporary, &patch_path).await?;',
      replace: '                                    &patch_path,\n                                    &GitOptions::default(),\n                                )\n                                .await?;' }] },
  // Capture (X2d-3b). The stat cache's 256-page eviction is unreachable (one page per first byte of a SHA-256): the
  // eviction a capture reaches is a page emptied when an entry would take it past 64 KiB (S1's crowded page).
  { name: 'P6 the stat-cache pages flushed out of order', check: 'storage-files', case: segment('S1', 0),
    edits: [{ file: S, find: 'let pages: Vec<(String, PageRef)> = cache.0.pages.borrow().clone();',
      replace: 'let pages: Vec<(String, PageRef)> = cache.0.pages.borrow().iter().rev().cloned().collect();' }] },
  { name: 'P7 an emptied page\'s evicted entries kept', check: 'storage-files', case: segment('S1', 0),
    edits: [{ file: S, find: '                page.files = Obj::new();\n', replace: '' }] },
  { name: 'P8 an ls-files name decoded as Latin-1', check: 'store-records', case: segment('S1', 0),
    edits: [{ file: S, find: '                while let Some(file) = source.next().await? {\n',
      replace: '                while let Some(file) = source.next().await? {\n                    let file = W::String(JsStr::from_units(to_js_string(&file).to_string_lossy().bytes().map(u16::from).collect()));\n' }] },
  { name: 'P9 a changed entry missed', check: 'store-records', case: segment('S1', 0),
    edits: [{ file: S, find: '                if let Some(allowed) = &allowed\n',
      replace: '                if to_js_string(&name.value).units().first() == Some(&u16::from(b\'a\')) {\n                    continue;\n                }\n                if let Some(allowed) = &allowed\n' }] },
  { name: 'P10 an extra hash-object per file', check: 'git-census', case: segment('S1', 0),
    edits: [{ file: S, find: '            let current = nfs::lstat(&target, true).await?;\n',
      replace: '            run(&ctx, &repo, vec![String::from("hash-object"), String::from("-w"), String::from("--no-filters"), String::from("--stdin")],\n                &GitOptions { input: Input::Text(JsStr::new()), ..GitOptions::default() }).await?;\n            let current = nfs::lstat(&target, true).await?;\n' }] },
  // Receipts and executions (X2d-3c).
  { name: 'P11 a receipt fingerprint over patches in the locale\'s order', check: 'store-records', case: segment('S2', 0),
    edits: [{ file: R, find: '        // locale\'s order, under which distinct names can compare equal).\n        patches.sort_by(by_file);',
      replace: '        // locale\'s order, under which distinct names can compare equal).\n        patches.sort_by(|a, b| to_js_string(&a.get("file")).to_string_lossy().to_lowercase().cmp(&to_js_string(&b.get("file")).to_string_lossy().to_lowercase()));' }] },
  { name: 'P12 an execution record missing one field', check: 'store-records', case: segment('S4', 0),
    edits: [{ file: C, find: '                                ("captureGap", or(existing.get("captureGap"), W::Bool(gap))),\n', replace: '' }] },
  { name: 'P13 a patch classifier that calls a rename an add', check: 'store-records', case: segment('S2', 0),
    edits: [{ file: T, find: '        } else if self.moved() {\n            "renamed"', replace: '        } else if self.moved() {\n            "added"' }] },
  { name: 'P14 a byte stream hashed after one chunk too many', check: 'git-objects', case: segment('S2', 0),
    edits: [{ file: R, find: '            let oid = hash_object(&ctx, &repo, Input::Stream(stream)).await?;',
      replace: '            let doubled = agen::async_gen(move |co: Co<W, W>| async move {\n                let chunks = agen::for_await(crate::value::stream_iterator(stream));\n                let mut last = W::Undefined;\n                while let Some(chunk) = chunks.next().await? {\n                    last = chunk.clone();\n                    co.yield_(Resolution::Value(chunk)).await?;\n                }\n                co.yield_(Resolution::Value(last)).await?;\n                Ok(())\n            });\n            let oid = hash_object(&ctx, &repo, Input::Rows(doubled)).await?;' }] },
  { name: 'P15 an import that skips a historical call already present', check: 'store-records', case: segment('S3', 0),
    edits: [{ file: C, find: '                            let input_fingerprint =\n',
      replace: '                            if historical && truthy(&existing) {\n                                continue;\n                            }\n                            let input_fingerprint =\n' }] },
  // Summaries, restore and deletion (X2d-3d).
  { name: 'P16 a summary\'s rows out of order', check: 'call-result', case: segment('S5', 0),
    edits: [{ file: C, find: '                to_js_string(&a.path)\n                    .units()\n                    .cmp(to_js_string(&b.path).units())',
      replace: '                to_js_string(&b.path)\n                    .units()\n                    .cmp(to_js_string(&a.path).units())' }] },
  { name: 'P17 a segment boundary off by one', check: 'store-records', case: segment('S5', 0),
    edits: [{ file: C, find: '                                &file,\n                                row.segment_count,\n                            )?;',
      replace: '                                &file,\n                                row.segment_count + 1.0,\n                            )?;' }] },
  { name: 'P18 a fingerprint over a field the JavaScript leaves out', check: 'store-records', case: segment('S5', 0),
    edits: [{ file: C, find: '                                "publicationSequence",\n                                "source",\n                                "tool",', replace: '                                "publicationSequence",\n                                "source",\n                                "messageID",\n                                "tool",' }] },
  { name: 'P19 restore writing before it verifies', check: 'callbacks', case: segment('S7', 0),
    edits: [{ file: C, find: '            let body = {\n                let (runtime, ctx, directory, root, revision, redo, restore_proof) = (',
      replace: '            runtime.call_host("restoreOwned", W::object(vec![("directory", requested.clone()), ("sessionID", root.clone()), ("revision", revision.clone()), ("redo", redo.clone()), ("calls", W::Array(Vec::new())), ("proof", restore_proof.clone())])).await?;\n            let body = {\n                let (runtime, ctx, directory, root, revision, redo, restore_proof) = (' }] },
  { name: 'P20 a deletion that leaves the session\'s tree refs', check: 'git-refs', case: segment('S10', 0),
    edits: [{ file: C, find: '            if remaining {\n                runtime.collect(&ctx, &repo).await?;', replace: '            if remaining {' }] },
]);

function run(command, args, options) {
  const result = spawnSync(command, args, { encoding: 'utf8', maxBuffer: 1 << 28, ...options });
  return { ok: result.status === 0 && !result.error, status: result.status, output: `${result.stdout ?? ''}${result.stderr ?? ''}${result.error ? String(result.error) : ''}` };
}

function withBug(copy, bug, action) {
  const originals = new Map();
  try {
    for (const edit of bug.edits) {
      const file = path.join(copy.workspace, edit.file);
      if (!originals.has(file)) originals.set(file, readFileSync(file, 'utf8'));
      const text = readFileSync(file, 'utf8');
      const count = text.split(edit.find).length - 1;
      if (count !== 1) throw new Error(`planted bug "${bug.name}": its text occurs ${count} times in ${edit.file}`);
      writeFileSync(file, text.replace(edit.find, edit.replace));
    }
    return action();
  } finally {
    for (const [file, original] of originals) writeFileSync(file, original);
  }
}

export function main(argv = process.argv.slice(2)) {
  const only = argv.find((arg) => arg.startsWith('--only='))?.slice('--only='.length).split(';');
  const bugs = only ? BUGS.filter((bug) => only.some((name) => bug.name.includes(name))) : BUGS;
  if (argv.includes('--dry')) {
    const native = path.join(root, 'packages/harness-runtime/native/ledger');
    const wrong = [];
    for (const bug of bugs) for (const edit of bug.edits) {
      const count = readFileSync(path.join(native, edit.file), 'utf8').split(edit.find).length - 1;
      if (count !== 1) wrong.push(`${bug.name}: ${count} in ${edit.file}`);
    }
    console.log(wrong.length ? wrong.join('\n') : `every one of ${bugs.length} plants applies once`);
    return wrong.length ? 1 : 0;
  }
  const copy = workspaceCopy();
  const bin = path.join(copy.scratch, 'plant-bin'), hooks = path.join(bin, 'devryan-ledger');
  mkdirSync(bin, { recursive: true });
  let failed = true;
  const rows = [];
  try {
    const build = () => {
      const built = run(copy.cargo, LEDGER_HOOKS_BUILD_ARGS, { cwd: copy.workspace, env: copy.env });
      if (built.ok) copyFileSync(path.join(copy.scratch, 'target', 'debug', 'devryan-ledger'), hooks);
      return built;
    };
    // The case's row from the run's JSON report (undefined when the run did not get that far).
    const check = (testCase, label) => {
      const json = path.join(copy.scratch, `${label}.json`);
      rmSync(json, { force: true });
      const result = run(process.execPath, [HARNESS, '--service=changes', '--suite=segments', ...testCase.args, `--implementation=${hooks}`, `--json=${json}`],
        { cwd: root, env: process.env, timeout: 900_000, killSignal: 'SIGKILL' });
      let report = null;
      try { report = JSON.parse(readFileSync(json, 'utf8')); } catch { /* No report: the row is missing. */ }
      return { ...result, row: report?.rows.find((entry) => entry.name === testCase.row) };
    };
    if (!build().ok) throw new Error('the unchanged devryan-ledger (test-hooks) does not build');
    for (const key of new Set(bugs.map((bug) => JSON.stringify(bug.case)))) {
      const testCase = JSON.parse(key), baseline = check(testCase, 'baseline');
      if (!baseline.ok || baseline.row?.outcome !== 'passed') throw new Error(`the unchanged build fails ${testCase.row}:\n${baseline.output.slice(-2000)}`);
    }
    bugs.forEach((bug, index) => {
      const row = withBug(copy, bug, () => {
        const built = build();
        if (!built.ok) return { name: bug.name, caught: false, byNamed: false, seconds: 0, by: `DOES NOT BUILD: ${built.output.slice(-600)}` };
        const started = Date.now(), result = check(bug.case, `plant-${index}`);
        const checks = [...new Set((result.row?.differences ?? []).map((difference) => difference.check))];
        const caught = !result.ok && result.row?.outcome === 'failed';
        return { name: bug.name, caught, byNamed: caught && checks.includes(bug.check), seconds: Math.round((Date.now() - started) / 1000),
          by: `${bug.case.row}: ${checks.join(', ') || (result.row ? 'no differences' : 'no row')}` };
      });
      rows.push(row);
      console.log(`${row.byNamed ? 'caught  ' : row.caught ? 'OTHER   ' : 'SURVIVED'} ${row.name} (named ${bug.check}; ${row.seconds} s): ${row.by}`);
    });
    failed = false;
    console.log(JSON.stringify({ platform: `${process.platform} ${process.arch}`, planted: rows.length, caughtByNamed: rows.filter((row) => row.byNamed).length,
      caught: rows.filter((row) => row.caught).length, survived: rows.filter((row) => !row.caught).map((row) => row.name) }));
    return rows.every((row) => row.byNamed) ? 0 : 1;
  } finally {
    copy.dispose(failed);
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try { process.exitCode = main(); } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  }
}
