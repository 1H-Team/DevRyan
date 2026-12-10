// The read-only methods' job order (plan package L3e), where no I/O
// intervenes: each method's prologue as `snapshotOrLocked` and `locked`
// run it (the admission checks, `await assertCurrent?.()`, the repository
// resolution's refusal of an input with no directory, the snapshot's
// fallback to the lock), `drain` with nothing in flight, and the
// synchronous refusal of a `null` input, started beside chains of 0 to 30
// jobs: the order they settle in counts their jobs, and must be the
// JavaScript's. Arms: the product's own runtime on Electron's Node
// (ledger-js-arm.mjs) and `ledger-native-probe ledger`
// (ledger-native/src/ledger_program.rs). Each answer is compared too
// (values and errors field by field, each arm's directory as `<root>`).
//
// Every wait has a deadline and names what it waited for; the scratch is
// removed on success and failure (kept with --keep-artifacts). A failing
// comparison prints the platform and both arms' raw values.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { after, before, describe, test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { LEDGER_PROBE_VARIABLE, buildLedgerBinaries } from '../build-ledger-native.mjs';
import { PORTED_METHODS } from '../ledger-dual-run/dual-run-segments.mjs';
import { keepArtifactsRequested, scratchParent } from '../qa/run-root.mjs';
import { LEDGER_REFERENCE_VARIABLE, ledgerReference } from './ledger-reference.mjs';
import { referenceRuntime } from './reference-runtime.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const reference = referenceRuntime();
const STEP_MS = 60_000;
let probe = process.env[LEDGER_PROBE_VARIABLE];
let dispose = () => {};
let scratch;
const arms = [];
const where = () => `[${process.platform} ${process.arch}, ${reference.electron ? `Electron ${reference.versions.electron}` : 'system Node'}]`;
const raw = (value) => { const text = JSON.stringify(value); return text.length > 6000 ? `${text.slice(0, 6000)}…` : text; };

/** One arm's server: one JSON line per request, one per answer, each within its deadline. */
function server(name, command, args, env) {
  const child = spawn(command, args, { env, stdio: ['pipe', 'pipe', 'pipe'] });
  let buffered = '', stderr = '';
  const waiting = [];
  child.stdout.setEncoding('utf8');
  child.stdout.on('data', (chunk) => {
    buffered += chunk;
    let at;
    while ((at = buffered.indexOf('\n')) !== -1) {
      const line = buffered.slice(0, at);
      buffered = buffered.slice(at + 1);
      waiting.shift()?.resolve(line);
    }
  });
  child.stderr.on('data', (chunk) => { stderr = (stderr + chunk).slice(-8000); });
  child.once('close', (code, signal) => {
    for (const entry of waiting.splice(0)) entry.reject(new Error(`${name} exited (${code ?? signal}) while answering: ${stderr}`));
  });
  return {
    request(request) {
      return new Promise((resolve, reject) => {
        if (child.exitCode !== null || child.signalCode !== null) { reject(new Error(`${name} exited (${child.exitCode ?? child.signalCode}): ${stderr}`)); return; }
        const timer = setTimeout(() => reject(new Error(`${name} did not answer ${JSON.stringify(request).slice(0, 300)} within ${STEP_MS / 1000} s`)), STEP_MS);
        waiting.push({ resolve: (line) => { clearTimeout(timer); resolve(JSON.parse(line)); }, reject: (error) => { clearTimeout(timer); reject(error); } });
        child.stdin.write(`${JSON.stringify(request)}\n`);
      });
    },
    close: () => new Promise((resolve) => {
      if (child.exitCode !== null || child.signalCode !== null) { resolve(); return; }
      const timer = setTimeout(() => child.kill('SIGKILL'), 10_000);
      child.once('close', () => { clearTimeout(timer); resolve(); });
      child.stdin.end();
    }),
  };
}

before(() => {
  if (!probe) { const built = buildLedgerBinaries(); probe = built.binaries.probe; dispose = built.dispose; }
  assert.ok(fs.existsSync(probe), `${probe} does not exist`);
  const parent = scratchParent('ledger-native');
  fs.mkdirSync(parent, { recursive: true, mode: 0o700 });
  scratch = fs.realpathSync(fs.mkdtempSync(path.join(parent, 'ledger-jobs-')));
  const env = {};
  for (const [key, value] of Object.entries(process.env)) if (!/^(DEVRYAN_|LEDGER_|GIT_)/.test(key)) env[key] = value;
  for (const name of ['js', 'rust']) {
    const root = path.join(scratch, name);
    fs.mkdirSync(path.join(root, 'project'), { recursive: true });
    const [command, args] = name === 'js' ? [reference.command, ['--no-warnings', path.join(here, 'ledger-js-arm.mjs')]] : [probe, ['ledger']];
    arms.push({ name, root, server: server(`${name === 'js' ? 'Electron\'s Node' : 'the Rust'}`, command, args, { ...env, ...(name === 'js' ? { ...reference.env, [LEDGER_REFERENCE_VARIABLE]: ledgerReference().root } : {}), TMPDIR: root }) });
  }
  process.stdout.write(`# read-only job order on ${where()}\n`);
});

after(async () => {
  for (const arm of arms) await arm.server.close();
  if (scratch) {
    const failed = process.exitCode !== undefined && process.exitCode !== 0;
    if (!(failed && keepArtifactsRequested())) fs.rmSync(scratch, { recursive: true, force: true });
  }
  dispose();
});

/** `value` with `<root>` put in for the arm's root. */
const placed = (value, root) => JSON.parse(JSON.stringify(value).split(root).join('<root>'));

/** The same request on both arms (`build(root)` makes it in an arm's terms); answers compared. */
async function both(label, build) {
  const answers = [];
  for (const arm of arms) answers.push(placed(await arm.server.request(build(arm.root)), arm.root));
  assert.deepEqual(answers[1], answers[0], `${where()} ${label}\n  JavaScript: ${raw(answers[0])}\n  Rust:       ${raw(answers[1])}`);
  return answers[0];
}

const CHAINS = Array.from({ length: 31 }, (_, n) => ({ s: 'ticks', n }));
const input = (root, extra = {}) => ({ directory: path.join(root, 'project'), sessionID: 's1', userMessageID: 'u1', callID: 'c1', token: 't1', jobID: 'j1', ownerID: 'o1', intentID: 'i1', calls: [{ messageID: 'm1', callID: 'c1' }], ...extra });
const request = (root, call, abort) => ({ directory: path.join(root, 'storage'), ...(abort ? { abort: 'before' } : {}), steps: [{ s: 'settleOrder', steps: [call, ...CHAINS] }, call] });

describe('ported methods: job order where no I/O intervenes', () => {
  for (const method of PORTED_METHODS.filter((name) => name !== 'projectDirectories')) {
    test(`${method}: aborted before the call`, async () => {
      await both(`${method} aborted`, (root) => request(root, { s: 'call', method, input: input(root) }, true));
    });
    test(`${method}: an input with no directory`, async () => {
      await both(`${method} without a directory`, (root) => request(root, { s: 'call', method, input: { sessionID: 's1' } }, false));
    });
    test(`${method}: a null input`, async () => {
      await both(`${method} null`, (root) => request(root, { s: 'call', method, input: null }, false));
    });
  }
  test('projectDirectories over a storage that does not exist', async () => {
    await both('projectDirectories', (root) => ({ directory: path.join(root, 'storage'), steps: [{ s: 'call', method: 'projectDirectories' }] }));
  });
});
