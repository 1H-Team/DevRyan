#!/usr/bin/env node
// Planted bugs: each entry changes one thing in the crate's Rust, and the
// differential (tests/plans-store-differential.mjs) must report a difference
// in the case it names. The run copies what the probe compiles (this
// workspace's js-layer and plans-store crates, and the ledger files they
// include by path) into a private scratch folder under the OS temp dir
// (removed on success, failure and interruption; --keep-artifacts keeps it),
// checks the unplanted copy passes every named case, then plants one bug at
// a time, rebuilds the probe there and runs the named case against it.
//
//   node --import=./scripts/test-isolation-preload.mjs \
//     packages/native/crates/plans-store/tests/plans-store-planted-bugs.mjs [--only <id>,...] [--keep-artifacts]
//
// cargo must be the pinned toolchain's (on PATH, as scripts/check-native.mjs
// sets it up), with CARGO_HOME pointing at a registry cache that holds the
// workspace's crates (the isolation guard moves HOME). Builds use two jobs.
// Exit code 1 when a planted bug survives or a planting site no longer exists.
import { spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createRunRoot, scratchParent } from '../../../../../scripts/qa/run-root.mjs';

const TESTS_DIR = path.dirname(fileURLToPath(import.meta.url));
const CRATE = path.resolve(TESTS_DIR, '..');
const REPOSITORY_ROOT = path.resolve(CRATE, '..', '..', '..', '..');
const DIFFERENTIAL = path.join(TESTS_DIR, 'plans-store-differential.mjs');

const LOCKED_CALL = `    let locked = atomic::with_cross_process_file_lock(&lock_path, &LockOptions::default(), fs, env, |env| {
        Ok(locked_write(revision, create, expected, &bytes, fs, env, &mut marker))
    });`;

/** One bug each: [id, file under src, exact text, replacement, the differential case that must catch it, what it breaks]. */
export const PLANTED_BUGS = Object.freeze([
  ['sanitize-no-collapse', 'text.rs', "} else if !out.ends_with('-') {", '} else {', 'resolve', 'runs of `-` kept (`a..b` and `a--b` slugs)'],
  ['sanitize-keeps-dot', 'text.rs', 'let keep = matches!(*unit, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x5f);', 'let keep = matches!(*unit, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x5f | 0x2e);', 'resolve', 'a `.` kept in a segment'],
  ['sanitize-trims-start-only', 'text.rs', "out.trim_matches('-').to_owned()", "out.trim_start_matches('-').to_owned()", 'resolve', 'a trailing `-` kept'],
  ['trim-keeps-bom', 'text.rs', '            | 0x3000\n            | 0xfeff', '            | 0x3000', 'text-validation', 'a byte-order mark is not blank'],
  ['hex-truncates', 'text.rs', 'if half && (sticky || mantissa & 1 == 1) {', 'if half && sticky {', 'resolve', 'a long `0x` creation time rounded down on a tie'],
  ['created-off-by-one', 'store.rs', 'ledger_core::js::number_to_string(created.trunc())', 'ledger_core::js::number_to_string(created.trunc() + 1.0)', 'create-new', 'the file name one millisecond late'],
  ['text-limit-off-by-one', 'store.rs', '    let bytes = text.to_utf8();\n    if bytes.len() > MAX_PLAN_BYTES {', '    let bytes = text.to_utf8();\n    if bytes.len() >= MAX_PLAN_BYTES {', 'text-max-exact', 'a plan of exactly 256 KiB refused'],
  ['read-limit-off-by-one', 'store.rs', 'opened.size as usize > MAX_PLAN_BYTES', 'opened.size as usize >= MAX_PLAN_BYTES', 'read-exact-max', 'a saved plan of exactly 256 KiB refused'],
  ['version-drops-lone-surrogates', 'store.rs', '    let bytes = text.to_utf8();\n    if bytes.len()', '    let bytes = text.to_string_lossy().replace(\'\\u{fffd}\', "").into_bytes();\n    if bytes.len()', 'lone-surrogate-text', 'a lone surrogate dropped instead of written as U+FFFD'],
  ['write-without-lock', 'store.rs', LOCKED_CALL, '    let _ = (&lock_path, LockOptions::default());\n    let locked: Result<Result<WriteOutcome, Error>, crate::fs::Error> =\n        Ok(locked_write(revision, create, expected, &bytes, fs, env, &mut marker));', 'create-new', 'the write takes no lock'],
  ['lock-file-renamed', 'store.rs', 'format!("{}.lock", os(&revision.path))', 'format!("{}.lck", os(&revision.path))', 'lock-dead-pid', 'the lock is another file'],
  ['temporary-left', 'store.rs', '    let _ = fs.unlink(&temporary);\n', '', 'authorize-fails-precommit', 'a failed write leaves its temporary'],
  ['temporary-renamed', 'store.rs', 'format!("{}.{}.tmp", os(&revision.path), env.random_uuid()?)', 'format!("{}.tmp.{}", os(&revision.path), env.random_uuid()?)', 'create-new', 'the temporary named `<file>.md.tmp.<UUID>`'],
  ['temporary-mode', 'store.rs', 'OpenFlags::WriteExclusive, 0o600)?);', 'OpenFlags::WriteExclusive, 0o644)?);', 'create-new', 'the plan file world-readable'],
  ['missing-fsync', 'store.rs', '        open.write_file(bytes)?;\n        open.sync()?;\n', '        open.write_file(bytes)?;\n', 'create-new', 'the temporary is not synced before the rename'],
  ['precommit-authorize-skipped', 'store.rs', '        marker.mark("precommit_authorizing");\n        marker.hooks.authorize()?;\n', '        marker.mark("precommit_authorizing");\n', 'authorize-fails-precommit', 'no authorization before the rename'],
  ['mkdir-mode', 'store.rs', 'nodefs::mkdir(path, 0o777)', 'nodefs::mkdir(path, 0o700)', 'create-new', 'created directories private'],
  ['existing-reported-created', 'store.rs', '            kind: WriteKind::Existing,', '            kind: WriteKind::Created,', 'create-existing', 'an existing plan reported as created'],
  ['conflict-message', 'store.rs', '"The saved plan changed; reload before saving"', '"The saved plan changed, reload before saving"', 'update-stale-version', "the conflict's message changed"],
  ['version-invalid-code', 'store.rs', 'Error::plan(400, "plan_version_invalid", "plan_version_invalid")', 'Error::plan(400, "plan_version_malformed", "plan_version_invalid")', 'version-invalid', "the malformed version's code changed"],
  ['version-required-status', 'store.rs', 'Error::plan(428, "plan_version_required"', 'Error::plan(400, "plan_version_required"', 'version-required', 'a missing version answered 400'],
  ['write-missing-not-mapped', 'store.rs', '        Err(error) if error.code == "ENOENT" => return Err(missing()),\n', '', 'update-missing-directory', "a missing plans folder answered as the file system's ENOENT"],
  ['symlink-check-dropped', 'store.rs', '|| is_absolute(&relative) || expected != *real.as_str()', '|| is_absolute(&relative)', 'read-plans-dir-symlink', 'a symlinked plans folder accepted'],
  ['dotdot-check-dropped', 'store.rs', 'if relative.starts_with("..") || is_absolute', 'if relative.starts_with("../") || is_absolute', 'revision-dotdot-name', 'a folder named `..x` accepted (the JavaScript refuses it)'],
]);

/** Each planting site must exist exactly once (a Rust-free check the contract runs too). */
export function plantingProblems(read = (file) => readFileSync(path.join(CRATE, 'src', file), 'utf8')) {
  const problems = [];
  for (const [id, file, find] of PLANTED_BUGS) {
    const count = read(file).split(find).length - 1;
    if (count !== 1) problems.push(`${id}: ${file} holds the planting site ${count} times`);
  }
  return problems;
}

/** The repository files the probe compiles, at their repository paths. */
const SOURCES = [
  'packages/native/Cargo.lock', 'packages/native/rust-toolchain.toml', 'packages/native/crates/js-layer', 'packages/native/crates/plans-store',
  'packages/harness-runtime/native/ledger/ledger-io/src/fs.rs', 'packages/harness-runtime/native/ledger/ledger-io/src/path.rs',
  'packages/harness-runtime/native/ledger/ledger-io/src/atomic.rs', 'packages/harness-runtime/native/ledger/ledger-native/src/js.rs',
  'packages/harness-runtime/native/ledger-core/src/js',
];

function main() {
  const argv = process.argv.slice(2);
  const onlyAt = argv.indexOf('--only');
  const only = onlyAt >= 0 ? new Set(argv[onlyAt + 1].split(',')) : null;
  const problems = plantingProblems();
  if (problems.length) throw new Error(problems.join('\n'));
  const run = createRunRoot({ parent: scratchParent('qa'), prefix: 'plans-store-planted-', owner: 'plans-store-planted-bugs' });
  let status = 'failed';
  try {
    for (const source of SOURCES) {
      const target = path.join(run.dir, source);
      mkdirSync(path.dirname(target), { recursive: true });
      cpSync(path.join(REPOSITORY_ROOT, source), target, { recursive: true });
    }
    const workspace = path.join(run.dir, 'packages', 'native');
    const manifest = readFileSync(path.join(REPOSITORY_ROOT, 'packages', 'native', 'Cargo.toml'), 'utf8')
      .replace(/^members = \[[^\]]*\]/m, 'members = ["crates/js-layer", "crates/plans-store"]');
    writeFileSync(path.join(workspace, 'Cargo.toml'), manifest);
    const copy = path.join(workspace, 'crates', 'plans-store');
    const env = { ...process.env, CARGO_TARGET_DIR: path.join(run.dir, 'target'), CARGO_BUILD_JOBS: '2' };
    const probe = path.join(run.dir, 'target', 'debug', 'plans-store-probe');
    const build = () => spawnSync('cargo', ['build', '--offline', '--quiet', '-p', 'devryan-plans-store', '--bin', 'plans-store-probe'], { cwd: workspace, encoding: 'utf8', env });
    const differential = (cases) => {
      const resolve = cases.includes('resolve');
      const args = ['--import=./scripts/test-isolation-preload.mjs', DIFFERENTIAL, '--probe', probe, '--seed', '1', '--resolve', resolve ? '3000' : '0', '--sequences', '0',
        '--only', cases.join(',')];
      return spawnSync(process.execPath, args, { cwd: REPOSITORY_ROOT, encoding: 'utf8', env: process.env });
    };
    const selected = PLANTED_BUGS.filter(([id]) => !only || only.has(id));
    const baselineBuild = build();
    if (baselineBuild.status !== 0) throw new Error(`the unmodified copy does not build:\n${baselineBuild.stderr}`);
    const named = [...new Set(selected.map(([, , , , kase]) => kase))];
    const baseline = differential(named);
    if (baseline.status !== 0) throw new Error(`the unmodified copy differs in its named cases:\n${baseline.stdout.slice(-4000)}\n${baseline.stderr.slice(-2000)}`);
    const survivors = [];
    for (const [id, file, find, replacement, kase, effect] of selected) {
      const target = path.join(copy, 'src', file);
      const original = readFileSync(target, 'utf8');
      writeFileSync(target, original.replace(find, replacement));
      const built = build();
      writeFileSync(target, original);
      if (built.status !== 0) throw new Error(`${id}: the planted copy does not build:\n${built.stderr.slice(0, 3000)}`);
      const result = differential([kase]);
      const reported = new RegExp(`^DIFFERENCE ${kase === 'resolve' ? 'resolve-' : `${kase}:`}`, 'm').test(result.stdout);
      const caught = result.status === 1 && reported;
      console.log(`${caught ? 'caught  ' : 'SURVIVED'} ${id} by ${kase} (${effect})`);
      if (!caught) survivors.push(id);
    }
    if (survivors.length) throw new Error(`planted bugs the differential misses: ${survivors.join(', ')}`);
    console.log(`Every planted bug is caught (${selected.length}).`);
    status = 'passed';
  } finally {
    run.finish(status);
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try { main(); } catch (error) { console.error(error instanceof Error ? error.message : String(error)); process.exitCode = 1; }
}
