#!/usr/bin/env node
// Differential run of the plans storage core: every case runs through the
// product's packages/web/server/lib/plans/revisions.js under Electron's Node
// (tests/plans-store-js-arm.mjs, as the native ledger's differentials run
// it) and through this crate's test-only probe, one arm after the other at
// the same data-root path, and compares:
//   - each answer: the result, or the error's message, code, statusCode,
//     version, errno, syscall, path and dest;
//   - each write's observe stages (names, and whether holdMs is present);
//   - every call on fsApi, in order, with its arguments and outcome (the
//     probe records its PlanFs the same way);
//   - every file left under the case's root: names, types, modes, bytes and
//     symlink targets. Random names (the temporary's UUID, a lock
//     temporary's pid) are paired, and lock files are compared by format,
//     with the owner token, the pid (the arm's own) and the time (inside
//     the case's window) paired as the ledger's lock differential pairs them.
// One more case runs both arms at once on one plan: JavaScript and Rust
// writers must serialise on the shared lock and lose no update.
//
//   node --import=./scripts/test-isolation-preload.mjs \
//     packages/native/crates/plans-store/tests/plans-store-differential.mjs \
//     [--seed S] [--resolve N] [--sequences N] [--only name,...] [--probe <binary>] [--quick] [--keep-artifacts]
//
// --quick leaves out the three cases that wait for the lock's 5 s timeout.
// It builds the probe with cargo on PATH (the pinned toolchain, as
// scripts/check-native.mjs sets it up) into packages/native/target unless
// --probe names one. Scratch lives under the OS temp dir and is removed on
// success, failure and interruption. Exit code 1 on any difference.
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import { chmodSync, existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, readlinkSync, rmSync, symlinkSync, utimesSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { inspect } from 'node:util';
import { createRunRoot, scratchParent } from '../../../../../scripts/qa/run-root.mjs';
import { electronNodeRuntime } from '../../../../../scripts/ledger-native/reference-runtime.mjs';
import { resolveSessionPlanRevision } from '../../../../web/server/lib/plans/revisions.js';

const TESTS_DIR = path.dirname(fileURLToPath(import.meta.url));
const NATIVE_DIR = path.resolve(TESTS_DIR, '..', '..', '..');
const JS_ARM = path.join(TESTS_DIR, 'plans-store-js-arm.mjs');
const MAX = 256 * 1024;
const SLOW = new Set(['lock-live-pid', 'lock-malformed-fresh', 'lock-live-pid-update']);

// ---------------------------------------------------------------- arms

/** One long-lived arm process; a crash resolves the pending call with `{ crashed }` and the next call restarts it. */
class Arm {
  constructor(name, command, args, env) {
    Object.assign(this, { name, command, args, env, child: null, pending: null, pids: new Set(), buffer: '' });
  }

  start() {
    const child = spawn(this.command, this.args, { env: { ...process.env, ...this.env }, stdio: ['pipe', 'pipe', 'inherit'] });
    this.child = child;
    this.pids.add(child.pid);
    this.buffer = '';
    child.stdin.on('error', () => {});
    child.stdout.setEncoding('utf8');
    child.stdout.on('data', (chunk) => {
      this.buffer += chunk;
      let at;
      while ((at = this.buffer.indexOf('\n')) >= 0) {
        const line = this.buffer.slice(0, at);
        this.buffer = this.buffer.slice(at + 1);
        const resolve = this.pending; this.pending = null;
        resolve?.(JSON.parse(line));
      }
    });
    child.on('exit', (code, signal) => {
      if (this.child === child) this.child = null;
      const resolve = this.pending; this.pending = null;
      resolve?.({ crashed: signal ?? `exit ${code}` });
    });
  }

  call(request) {
    if (!this.child) this.start();
    return new Promise((resolve) => {
      this.pending = resolve;
      // ASCII only: readline splits lines at U+2028 and U+2029 too.
      const line = JSON.stringify(request).replace(/[\u007f-\uffff]/g, (unit) => `\\u${unit.charCodeAt(0).toString(16).padStart(4, '0')}`);
      this.child.stdin.write(`${line}\n`);
    });
  }

  async stop() {
    const child = this.child;
    if (!child) return;
    this.child = null;
    await new Promise((resolve) => { child.once('exit', resolve); child.stdin.end(); });
  }
}

// ---------------------------------------------------------------- inputs

/** The probe's tagged input for a JavaScript value. */
const tag = (value) => {
  if (value === undefined) return undefined;
  if (value === null) return ['null'];
  if (typeof value === 'boolean') return ['b', value];
  if (typeof value === 'number') return ['n', Object.is(value, -0) ? '-0' : String(value)];
  return ['s', value];
};

const identity = (overrides = {}) => ({ directory: '/Users/dev/My Project', sessionCreated: 1731000000000, sessionSlug: 'brave-fox', sourceMessageID: 'msg_01', ...overrides });

/** The identities a case's setup resolved: each arm resolves them too, as the case's first steps. */
let resolvedInputs = [];
/** The revision the product resolves for a case's data root (both arms get the same one). */
const revisionOf = async (dataDirectory, overrides) => {
  const fields = { dataDirectory, ...identity(overrides) };
  resolvedInputs.push(fields);
  return resolveSessionPlanRevision(fields);
};

const sha = (text) => crypto.createHash('sha256').update(Buffer.from(text)).digest('hex');
const WRONG = sha('not the plan');

const write = (revision, { text, expectedVersion, create = false, hooks } = {}) => ({ op: 'write', revision, text: tag(text), expectedVersion: tag(expectedVersion), create, ...(hooks ? { hooks } : {}) });
const read = (revision) => ({ op: 'read', revision });
/** The version the arm's previous answer reported. */
const lastVersion = (ctx) => ctx.answers.at(-1)?.result?.version ?? ctx.answers.at(-1)?.error?.version;

// ---------------------------------------------------------------- cases

const mkdirp = (dir) => mkdirSync(dir, { recursive: true });
const plansDir = (revision) => revision.directory;

/**
 * Hand-written cases. `setup(ctx)` builds the fixture and returns the
 * revision; each step maps the context (with the arm's earlier answers) to
 * one request.
 */
const HAND_CASES = [
  ['create-new', async (c) => { mkdirp(c.data); return revisionOf(c.data); }, [(c) => write(c.rev, { text: '# Plan\n\n- step\n', create: true })]],
  ['create-existing', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: 'first\n', create: true }), (c) => write(c.rev, { text: 'second\n', create: true })]],
  ['create-ignores-version', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: 'x', create: true, expectedVersion: 'junk' }), (c) => read(c.rev)]],
  ['update-correct-version', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: 'v1\n', create: true }), (c) => read(c.rev), (c) => write(c.rev, { text: 'v2\n', expectedVersion: lastVersion(c) }), (c) => read(c.rev)]],
  ['update-stale-version', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: 'v1\n', create: true }), (c) => write(c.rev, { text: 'v2\n', expectedVersion: WRONG }), (c) => read(c.rev)]],
  ['update-missing-file', async (c) => { const rev = await revisionOf(c.data); mkdirp(plansDir(rev)); return rev; },
    [(c) => write(c.rev, { text: 'v2\n', expectedVersion: WRONG })]],
  ['update-missing-directory', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: 'v2\n', expectedVersion: WRONG })]],
  ['version-required', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [undefined, '', 5, null, true, 0].map((expectedVersion) => (c) => write(c.rev, { text: 't', expectedVersion }))],
  ['version-invalid', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [WRONG.toUpperCase(), WRONG.slice(1), `${WRONG}0`, `${WRONG.slice(1)}g`, `${WRONG}\n`, ` ${WRONG.slice(1)}`, 'x'].map((expectedVersion) => (c) => write(c.rev, { text: 't', expectedVersion }))],
  ['text-validation', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [undefined, null, 5, true, '', '   \n\t', '\ufeff\u3000\u2028\u00a0', 'a'.repeat(MAX + 1), '€'.repeat(87382), '\ud800'.repeat(87382)]
      .map((text) => (c) => write(c.rev, { text, create: true }))],
  ['text-max-exact', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: 'a'.repeat(MAX), create: true }), (c) => read(c.rev)]],
  ['text-max-multibyte', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: `€${'€'.repeat(87380)}a`, create: true }), (c) => read(c.rev)]],
  ['lone-surrogate-text', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: 'a\ud800b\udfffc\ud83d\ude00', create: true }), (c) => read(c.rev),
      (c) => write(c.rev, { text: '\udc00 again', expectedVersion: lastVersion(c) }), (c) => read(c.rev)]],
  ['read-missing-file', async (c) => { const rev = await revisionOf(c.data); mkdirp(plansDir(rev)); return rev; }, [(c) => read(c.rev)]],
  ['read-missing-data-root', async (c) => revisionOf(c.data), [(c) => read(c.rev)]],
  ['read-plan-symlink', async (c) => {
    const rev = await revisionOf(c.data); mkdirp(plansDir(rev)); writeFileSync(path.join(c.root, 'elsewhere.md'), 'x'); symlinkSync(path.join(c.root, 'elsewhere.md'), rev.path); return rev;
  }, [(c) => read(c.rev), (c) => write(c.rev, { text: 'y', expectedVersion: WRONG })]],
  ['read-plans-dir-symlink', async (c) => {
    const rev = await revisionOf(c.data); mkdirp(path.dirname(plansDir(rev))); mkdirp(path.join(c.root, 'outside')); writeFileSync(path.join(c.root, 'outside', path.basename(rev.path)), 'x');
    symlinkSync(path.join(c.root, 'outside'), plansDir(rev)); return rev;
  }, [(c) => read(c.rev), (c) => write(c.rev, { text: 'y', create: true })]],
  ['read-data-root-symlink', async (c) => {
    mkdirp(path.join(c.root, 'real')); symlinkSync(path.join(c.root, 'real'), c.data); return revisionOf(c.data);
  }, [(c) => write(c.rev, { text: 'through a link', create: true }), (c) => read(c.rev)]],
  ['read-plan-is-directory', async (c) => { const rev = await revisionOf(c.data); mkdirp(rev.path); return rev; },
    [(c) => read(c.rev), (c) => write(c.rev, { text: 'y', create: true })]],
  ['read-too-large', async (c) => { const rev = await revisionOf(c.data); mkdirp(plansDir(rev)); writeFileSync(rev.path, 'b'.repeat(MAX + 1)); return rev; },
    [(c) => read(c.rev), (c) => write(c.rev, { text: 'y', expectedVersion: WRONG }), (c) => write(c.rev, { text: 'y', create: true })]],
  ['read-exact-max', async (c) => { const rev = await revisionOf(c.data); mkdirp(plansDir(rev)); writeFileSync(rev.path, 'b'.repeat(MAX)); return rev; }, [(c) => read(c.rev)]],
  ['read-invalid-utf8', async (c) => { const rev = await revisionOf(c.data); mkdirp(plansDir(rev)); writeFileSync(rev.path, Buffer.from([0x61, 0xff, 0xe2, 0x82, 0x62, 0xed, 0xa0, 0x80, 0xef, 0xbb, 0xbf])); return rev; },
    [(c) => read(c.rev)]],
  ['read-unreadable-dir', async (c) => { const rev = await revisionOf(c.data); mkdirp(plansDir(rev)); writeFileSync(rev.path, 'x'); chmodSync(plansDir(rev), 0o000); return rev; },
    [(c) => read(c.rev), (c) => write(c.rev, { text: 'y', expectedVersion: WRONG })]],
  ['read-unreadable-file', async (c) => { const rev = await revisionOf(c.data); mkdirp(plansDir(rev)); writeFileSync(rev.path, 'x'); chmodSync(rev.path, 0o000); return rev; },
    [(c) => read(c.rev), (c) => write(c.rev, { text: 'y', expectedVersion: WRONG })]],
  ['create-data-root-missing', async (c) => revisionOf(c.data), [(c) => write(c.rev, { text: 'y', create: true })]],
  ['create-projects-is-file', async (c) => { mkdirp(c.data); writeFileSync(path.join(c.data, 'projects'), 'file'); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: 'y', create: true })]],
  ['create-project-symlink', async (c) => {
    const rev = await revisionOf(c.data); mkdirp(path.join(c.data, 'projects')); mkdirp(path.join(c.root, 'other')); symlinkSync(path.join(c.root, 'other'), path.dirname(plansDir(rev))); return rev;
  }, [(c) => write(c.rev, { text: 'y', create: true })]],
  ['create-readonly-projects', async (c) => { mkdirp(path.join(c.data, 'projects')); chmodSync(path.join(c.data, 'projects'), 0o500); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: 'y', create: true })]],
  ['authorize-fails-first', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: 'y', create: true, hooks: [[['fail', 'plan_identity_mismatch', 'Plan identity does not match its session', 409]]] }),
      (c) => write(c.rev, { text: 'y', create: true, hooks: [[['fail', 'custom', 'no status', null]]] })]],
  ['authorize-fails-precommit', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: 'y', create: true, hooks: [[], [['fail', 'plan_identity_mismatch', 'changed while writing', 409]]] }), (c) => read(c.rev)]],
  ['crash-before-rename', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: 'lost', create: true, hooks: [[], [['crash']]] }), (c) => read(c.rev), (c) => write(c.rev, { text: 'after the crash', create: true }), (c) => read(c.rev)]],
  ['crash-holding-lock', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: 'first', create: true }), (c) => read(c.rev),
      (c) => write(c.rev, { text: 'second', expectedVersion: lastVersion(c), hooks: [[['crash']]] }), (c) => read(c.rev),
      (c) => write(c.rev, { text: 'third', expectedVersion: c.answers.find((answer) => answer.result?.content === 'first')?.result.version })]],
  ['lock-dead-pid', async (c) => {
    const rev = await revisionOf(c.data); mkdirp(plansDir(rev));
    writeFileSync(`${rev.path}.lock`, `${JSON.stringify({ ownerToken: 'f'.repeat(32), pid: c.deadPid, createdAt: 1700000000000 })}\n`, { mode: 0o600 }); return rev;
  }, [(c) => write(c.rev, { text: 'stolen from the dead', create: true }), (c) => read(c.rev)]],
  ['lock-live-pid', async (c) => {
    const rev = await revisionOf(c.data); mkdirp(plansDir(rev));
    writeFileSync(`${rev.path}.lock`, `${JSON.stringify({ ownerToken: 'e'.repeat(32), pid: process.pid, createdAt: 1700000000000 })}\n`, { mode: 0o600 }); return rev;
  }, [(c) => write(c.rev, { text: 'must wait', create: true })]],
  ['lock-live-pid-update', async (c) => {
    const rev = await revisionOf(c.data); mkdirp(plansDir(rev));
    writeFileSync(`${rev.path}.lock`, `${JSON.stringify({ ownerToken: 'e'.repeat(32), pid: process.pid, createdAt: 1700000000000 })}\n`, { mode: 0o600 }); return rev;
  }, [(c) => read(c.rev), (c) => write(c.rev, { text: 'x', expectedVersion: WRONG })]],
  ['lock-malformed-fresh', async (c) => { const rev = await revisionOf(c.data); mkdirp(plansDir(rev)); writeFileSync(`${rev.path}.lock`, 'not json'); return rev; },
    [(c) => write(c.rev, { text: 'must wait', create: true })]],
  ['lock-malformed-stale', async (c) => {
    const rev = await revisionOf(c.data); mkdirp(plansDir(rev)); writeFileSync(`${rev.path}.lock`, '{"pid":"x"}');
    const old = (Date.now() - 120_000) / 1000; utimesSync(`${rev.path}.lock`, old, old); return rev;
  }, [(c) => write(c.rev, { text: 'stale lock removed', create: true })]],
  ['readonly-plans-dir-under-lock', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: 'v1', create: true }), (c) => read(c.rev),
      (c) => write(c.rev, { text: 'v2', expectedVersion: lastVersion(c), hooks: [[['chmod', plansDir(c.rev), 0o500]]] })]],
  ['symlink-swap-under-lock', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: 'v1', create: true }), (c) => read(c.rev),
      (c) => write(c.rev, { text: 'v2', expectedVersion: lastVersion(c), hooks: [[['rename', plansDir(c.rev), `${plansDir(c.rev)}-real`], ['symlink', `${plansDir(c.rev)}-real`, plansDir(c.rev)]]] })]],
  ['plan-replaced-before-rename', async (c) => { mkdirp(c.data); return revisionOf(c.data); },
    [(c) => write(c.rev, { text: 'v1', create: true }), (c) => read(c.rev),
      (c) => write(c.rev, { text: 'v2', expectedVersion: lastVersion(c), hooks: [[], [['write', c.rev.path, 'someone else']]] }), (c) => read(c.rev)]],
  ['shared-plans-folder', async (c) => { mkdirp(c.data); c.other = await revisionOf(c.data, { directory: '/p/>>>' }); return revisionOf(c.data, { directory: '/p/>>' }); },
    [(c) => write(c.rev, { text: 'from /p/>>', create: true }), (c) => read(c.other), (c) => write(c.other, { text: 'from /p/>>>', expectedVersion: lastVersion(c) }), (c) => read(c.rev)]],
  ['data-dir-lone-surrogate', async (c) => { mkdirp(path.join(c.root, 'd\ufffdx')); return revisionOf(path.join(c.root, 'd\ud800x')); },
    [(c) => write(c.rev, { text: 'odd root', create: true }), (c) => read(c.rev)]],
  ['data-dir-unnormalised', async (c) => { mkdirp(c.data); return revisionOf(`${c.data}/../data//`); },
    [(c) => write(c.rev, { text: 'dots', create: true }), (c) => read(c.rev)]],
  ['long-project-path', async (c) => { mkdirp(c.data); return revisionOf(c.data, { directory: `/${'deep/'.repeat(70)}project` }); },
    [(c) => write(c.rev, { text: 'hashed project', create: true }), (c) => read(c.rev)]],
  ['revision-dir-outside-root', async (c) => {
    mkdirp(c.data); mkdirp(path.join(c.root, 'sibling'));
    return { dataDirectory: c.data, directory: path.join(c.root, 'sibling'), path: path.join(c.root, 'sibling', 'x.md') };
  }, [(c) => read(c.rev), (c) => write(c.rev, { text: 'y', create: true })]],
  ['revision-dir-is-root', async (c) => { mkdirp(c.data); return { dataDirectory: c.data, directory: c.data, path: path.join(c.data, 'x.md') }; },
    [(c) => write(c.rev, { text: 'at the root', create: true }), (c) => read(c.rev)]],
  ['revision-dotdot-name', async (c) => {
    mkdirp(path.join(c.data, '..x'));
    return { dataDirectory: c.data, directory: path.join(c.data, '..x'), path: path.join(c.data, '..x', 'p.md') };
  }, [(c) => read(c.rev), (c) => write(c.rev, { text: 'dot dot name', create: true })]],
];

// ---------------------------------------------------------------- generators

/** mulberry32. */
const random = (seed) => {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
};

const CHARS = ['/', '\\', '.', '-', '_', '>', '?', '~', ' ', 'a', 'Z', '9', 'é', 'þ', 'ï', '¾', '\ud83d\ude00', '\ud800', '\udc00', '\u3000', '\ufeff', '+', '=', '\t', '\n', ':'];

function resolveCases(count, seed) {
  const next = random(seed);
  const pick = (list) => list[Math.floor(next() * list.length)];
  const text = (min, max, alphabet = CHARS) => Array.from({ length: min + Math.floor(next() * (max - min + 1)) }, () => pick(alphabet)).join('');
  const dataDirectories = ['/data', '/data/', '/data///', ' /data ', '\\data\\x', '/', '///', '', 'relative/dir', '/a/../b', '/d\ud800', '/sp ace/ü', undefined, null, 0, 1, true, '  ', '/data\\', '\t/x\n', '/a/./b/.', '/..'];
  const directories = () => pick([
    () => `/${text(0, 20)}`, () => text(0, 12), () => `/${text(150, 420, ['a', 'b', '/', '>', '?', 'é'])}`,
    () => pick(['/p/>>', '/p/>>>', '/Users/a/þï¾', '/', '//', '', 'C:\\x', '\\\\server\\share', ' / ', undefined, null, 7, false, true, '/x/', '/x\\', '/\ud800/'])]) ();
  const created = [1, 1731000000000, 0, -1, 1.5, NaN, Infinity, -Infinity, 1e21, 2 ** 53, 2 ** 53 + 2, 1e300, -0, 5e-324, 123456789012345680000,
    '1731000000000', ' 42 ', '0x1F', '0X1f', '0o17', '0b101', '-0x10', '1e3', '1E+3', '.5e1', '5.', '+7', '-7', 'Infinity', '-Infinity', '+Infinity', '1_000', '12px', '', '  ',
    '\u3000 9 \ufeff', `0x${'f'.repeat(20)}`, `0b${'1'.repeat(60)}`, `0x${'f'.repeat(13)}8`, `0x${'1'.padEnd(14, '0')}8`, `0x1${'0'.repeat(12)}18`, '00012', '1.0', '1e-7', '\u0661\u0662', '0x', '0b2',
    '1.e3', '.', 'e5', '1e', '9007199254740993', '1e400', `0x${'f'.repeat(300)}`, true, false, null, undefined, '\n12\r'];
  const slugs = () => pick([() => text(0, 10), () => pick(['brave-fox', '', '---', ' a ', '..', 'a.b', 'a--b', '-a-', 'Ünïcode', '\ud800', 5, true, null, 0, 'a\\b/c', 'x...y', undefined, 1e21])]) ();
  const ids = ['msg_1', '', ' msg_1 ', 'a'.repeat(200), 'a'.repeat(201), ` ${'b'.repeat(200)}\n`, 'msg.1', 'msg/1', 'ü', 'msg-1_', 123, true, null, '\tmsg\n', 'msg 1', undefined, 0, '\ufeffm\u3000'];
  const valid = identity();
  const cases = [];
  for (let index = 0; index < count; index += 1) {
    const field = (good, bad) => (next() < 0.55 ? good : bad());
    cases.push({
      dataDirectory: field('/data', () => pick(dataDirectories)),
      directory: field(valid.directory, directories),
      sessionCreated: field(valid.sessionCreated, () => pick(created)),
      sessionSlug: field(valid.sessionSlug, slugs),
      sourceMessageID: field(valid.sourceMessageID, () => pick(ids)),
    });
  }
  return cases;
}

const TEXTS = ['# Plan\n', 'one line', '\ud800 lone', 'ü € 😀', '   \n', '', 'a'.repeat(1000), '\r\n\r\nwindows', 'x'.repeat(MAX), 'x'.repeat(MAX + 1), '\u2028trim me\u2029'];

function sequenceCases(count, seed) {
  const next = random(seed ^ 0x5bd1e995);
  const pick = (list) => list[Math.floor(next() * list.length)];
  const cases = [];
  for (let index = 0; index < count; index += 1) {
    const steps = [];
    const length = 3 + Math.floor(next() * 5);
    for (let step = 0; step < length; step += 1) {
      const kind = pick(['create', 'update', 'update', 'stale', 'read', 'read', 'invalid', 'fail']);
      const text = pick(TEXTS);
      if (kind === 'create') steps.push((c) => write(c.rev, { text, create: true }));
      if (kind === 'update') steps.push((c) => write(c.rev, { text, expectedVersion: lastVersion(c) ?? WRONG }));
      if (kind === 'stale') steps.push((c) => write(c.rev, { text, expectedVersion: WRONG }));
      if (kind === 'read') steps.push((c) => read(c.rev));
      // Every draw happens here, never inside a step: both arms must get the same requests.
      const invalid = pick(['', 'zz', undefined, 1]);
      const create = next() < 0.5;
      const hooks = next() < 0.5 ? [[['fail', 'denied', 'no', 403]]] : [[], [['fail', 'denied', 'late', 403]]];
      if (kind === 'invalid') steps.push((c) => write(c.rev, { text, expectedVersion: invalid }));
      if (kind === 'fail') steps.push((c) => write(c.rev, { text, expectedVersion: lastVersion(c), create, hooks }));
    }
    const withDirectory = next() < 0.7;
    cases.push([`sequence-${index}`, async (c) => { mkdirp(c.data); const rev = await revisionOf(c.data); if (withDirectory) mkdirp(plansDir(rev)); return rev; }, steps]);
  }
  return cases;
}

// ---------------------------------------------------------------- comparison

const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}/g;
const LOCK = /^\{"ownerToken":"([0-9a-f]{32})","pid":(\d+),"createdAt":(\d+)\}\n$/;

/** Random parts of names and texts paired: UUIDs, and a lock temporary's pid when it is the arm's. */
const pairText = (text, ctx) => text.replace(UUID, '<UUID>').replace(/\.tmp-(\d+)-/g, (whole, pid) => (ctx.pids.has(Number(pid)) ? '.tmp-<PID>-' : whole));
const pair = (value, ctx) => {
  if (typeof value === 'string') return pairText(value, ctx);
  if (Array.isArray(value)) return value.map((item) => pair(item, ctx));
  if (value && typeof value === 'object') return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, pair(item, ctx)]));
  return value;
};

/**
 * A lock wait repeats one attempt (publish, read the holder, wait 25 ms) for
 * as long as the holder lives: how many times depends on the clock. Runs of
 * identical attempts fold into one, marked with how it repeated.
 */
function foldRetries(trace) {
  const attempts = [];
  for (const entry of trace) {
    if (entry[0] === 'open' && /\.lock\.tmp-/.test(entry[1]) || !attempts.length) attempts.push([]);
    attempts.at(-1).push(entry);
  }
  const folded = [];
  let previous = null;
  for (const attempt of attempts) {
    const key = JSON.stringify(attempt);
    if (key === previous) { if (folded.at(-1)?.[0] !== 'repeated') folded.push(['repeated']); continue; }
    previous = key;
    folded.push(...attempt);
  }
  return folded;
}

/** The lock's bytes by format: token, pid (the arm's own or a fixture's) and time (inside the case's window). */
function lockShape(bytes, ctx) {
  const text = bytes.toString('utf8');
  const match = LOCK.exec(text);
  if (!match) return { raw: text };
  const [, token, pid, createdAt] = match;
  const own = ctx.pids.has(Number(pid));
  const inWindow = Number(createdAt) >= ctx.startedAt && Number(createdAt) <= Date.now();
  return { lock: { token: own ? '<TOKEN>' : token, pid: own ? '<SELF>' : Number(pid), createdAt: own && inWindow ? '<TIME>' : Number(createdAt) } };
}

/** Every entry under the root (directories made searchable after their mode is read). */
function snapshot(root, ctx) {
  const entries = [];
  const walk = (dir) => {
    for (const name of readdirSync(dir).sort()) {
      const full = path.join(dir, name);
      const stat = lstatSync(full);
      const entry = { path: pairText(path.relative(root, full), ctx), mode: (stat.mode & 0o777).toString(8) };
      if (stat.isSymbolicLink()) entries.push({ ...entry, type: 'symlink', target: readlinkSync(full) });
      else if (stat.isDirectory()) {
        entries.push({ ...entry, type: 'dir' });
        chmodSync(full, 0o700);
        walk(full);
      } else {
        if (!(stat.mode & 0o400)) chmodSync(full, 0o600);
        const bytes = readFileSync(full);
        const content = name.endsWith('.lock') ? lockShape(bytes, ctx)
          : bytes.length > 4096 ? { size: bytes.length, sha256: crypto.createHash('sha256').update(bytes).digest('hex') } : { hex: bytes.toString('hex') };
        entries.push({ ...entry, type: 'file', ...content });
      }
    }
  };
  walk(root);
  return entries;
}

async function runCase(arm, [, setup, steps], run, deadPid) {
  const root = path.join(run.dir, 'case');
  mkdirSync(root, { mode: 0o700 });
  const ctx = { root, data: path.join(root, 'data'), answers: [], deadPid, pids: arm.pids, startedAt: Date.now() };
  try {
    resolvedInputs = [];
    ctx.rev = await setup(ctx);
    const resolves = resolvedInputs.map((fields) => () => ({ op: 'resolve', input: Object.fromEntries(Object.entries(fields).map(([key, value]) => [key, tag(value)])) }));
    for (const step of [...resolves, ...steps]) {
      const reply = await arm.call({ id: ctx.answers.length, ...step(ctx) });
      ctx.answers.push(reply);
    }
    const tree = snapshot(root, ctx);
    const answers = ctx.answers.map((answer) => pair({ ...answer, id: undefined }, ctx)).map((answer) => (answer.trace ? { ...answer, trace: foldRetries(answer.trace) } : answer));
    return { answers, tree };
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

/** The JavaScript arm's strings carry lone surrogates where the file system received U+FFFD; the probe's trace records what it passed. */
const wellFormed = (value) => {
  if (typeof value === 'string') return value.toWellFormed();
  if (Array.isArray(value)) return value.map(wellFormed);
  return value;
};

function compare(name, javascript, rust) {
  const js = structuredClone(javascript);
  for (const answer of js.answers) if (answer.trace) answer.trace = answer.trace.map(wellFormed);
  try {
    assert.deepStrictEqual(rust, js);
    return null;
  } catch {
    for (let index = 0; index < Math.max(js.answers.length, rust.answers.length); index += 1) {
      for (const key of ['result', 'error', 'crashed', 'stages', 'trace']) {
        try { assert.deepStrictEqual(rust.answers[index]?.[key], js.answers[index]?.[key]); } catch {
          return `${name}: step ${index} ${key} differs\n  javascript: ${inspect(js.answers[index]?.[key], { depth: 6, breakLength: 160 })}\n  rust:       ${inspect(rust.answers[index]?.[key], { depth: 6, breakLength: 160 })}`;
        }
      }
    }
    return `${name}: files differ\n  javascript: ${inspect(js.tree, { depth: 4, breakLength: 160 })}\n  rust:       ${inspect(rust.tree, { depth: 4, breakLength: 160 })}`;
  }
}

/** Both arms on one plan at once: the lock must serialise them and no update may be lost. */
async function contendCase(arms, run, rounds) {
  const root = path.join(run.dir, 'case');
  mkdirSync(root, { mode: 0o700 });
  try {
    const data = path.join(root, 'data');
    mkdirp(data);
    const revision = await revisionOf(data);
    mkdirp(revision.directory);
    writeFileSync(revision.path, 'contended\n', { mode: 0o600 });
    const marker = path.join(root, 'inside-the-lock');
    const replies = await Promise.all(arms.map((arm) => arm.call({ id: 'contend', op: 'contend', revision, count: rounds, marker, label: arm.name })));
    const problems = [];
    for (const [index, reply] of replies.entries()) {
      const result = reply.result;
      if (!result || result.done !== rounds || result.failures.length) problems.push(`${arms[index].name}: ${inspect(reply, { depth: 5 })}`);
    }
    const lines = readFileSync(revision.path, 'utf8').split('\n').filter(Boolean);
    const expected = ['contended', ...arms.flatMap((arm) => Array.from({ length: rounds }, (_, at) => `${arm.name}-${at}`))].sort();
    if (JSON.stringify([...lines].sort()) !== JSON.stringify(expected)) problems.push(`lost or doubled updates: ${lines.length} lines, expected ${expected.length}`);
    if (existsSync(`${revision.path}.lock`)) problems.push('the lock was left behind');
    const conflicts = replies.map((reply) => reply.result?.conflicts ?? 0);
    return { problems, conflicts };
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

// ---------------------------------------------------------------- main

async function main() {
  const argv = process.argv.slice(2);
  const option = (name, fallback) => { const at = argv.indexOf(name); return at < 0 ? fallback : argv[at + 1]; };
  const seed = Number(option('--seed', String(Date.now() % 1000000007)));
  const resolveCount = Number(option('--resolve', '3000'));
  const sequenceCount = Number(option('--sequences', '60'));
  const only = option('--only', null)?.split(',');
  const quick = argv.includes('--quick');
  let probe = option('--probe', null);
  if (!probe) {
    const build = spawnSync('cargo', ['build', '--quiet', '--locked', '--offline', '-p', 'devryan-plans-store', '--bin', 'plans-store-probe'], { cwd: NATIVE_DIR, stdio: 'inherit' });
    if (build.status !== 0) throw new Error('cargo build of the probe failed');
    probe = path.join(NATIVE_DIR, 'target', 'debug', 'plans-store-probe');
  }
  const reference = electronNodeRuntime();
  console.log(`JavaScript: ${reference.description}\nRust: ${probe}\nseed ${seed}`);

  // A pid that has exited (taken before the arms start, so no pid of theirs).
  const deadPid = spawnSync('/usr/bin/true').pid;
  const run = createRunRoot({ parent: scratchParent('qa'), prefix: 'plans-store-', owner: 'plans-store-differential' });
  const arms = { javascript: new Arm('javascript', reference.command, [JS_ARM], reference.env), rust: new Arm('rust', probe, [], {}) };
  let status = 'failed';
  const differences = [];
  let compared = 0;
  try {
    const wanted = (name) => !only || only.some((prefix) => name === prefix || name.startsWith(`${prefix}-`) || (prefix === 'resolve' && name.startsWith('resolve')));
    // Resolve: no file system, one batch per arm.
    const resolves = wanted('resolve') ? resolveCases(resolveCount, seed) : [];
    const answers = {};
    for (const [label, arm] of Object.entries(arms)) {
      answers[label] = [];
      for (const [index, fields] of resolves.entries()) {
        const input = Object.fromEntries(Object.entries(fields).map(([key, value]) => [key, tag(value)]));
        answers[label].push(await arm.call({ id: index, op: 'resolve', input }));
      }
    }
    for (const [index, fields] of resolves.entries()) {
      compared += 1;
      const js = { ...answers.javascript[index] }; const rust = { ...answers.rust[index] };
      delete js.id; delete rust.id;
      try { assert.deepStrictEqual(rust, js); } catch {
        differences.push(`resolve-${index} ${inspect(fields)}\n  javascript: ${inspect(js)}\n  rust:       ${inspect(rust)}`);
      }
    }
    // File-system cases, one arm after the other at the same root.
    const cases = [...HAND_CASES, ...sequenceCases(sequenceCount, seed)]
      .filter(([name]) => wanted(name) && !(quick && SLOW.has(name)));
    for (const kase of cases) {
      const results = {};
      for (const [label, arm] of Object.entries(arms)) results[label] = await runCase(arm, kase, run, deadPid);
      compared += 1;
      const difference = compare(kase[0], results.javascript, results.rust);
      if (difference) differences.push(difference);
    }
    if (!only || only.includes('contend')) {
      compared += 1;
      const { problems, conflicts } = await contendCase(Object.values(arms), run, 25);
      if (problems.length) differences.push(`contend: ${problems.join('\n  ')}`);
      else console.log(`contend: 25 + 25 writes serialised, version conflicts retried ${conflicts.join(' + ')} times`);
    }
    for (const difference of differences) console.log(`\nDIFFERENCE ${difference}`);
    console.log(`\n${compared} cases (${resolves.length} resolve, ${compared - resolves.length} file-system), ${differences.length} differ (seed ${seed}).`);
    if (!differences.length) status = 'passed';
  } finally {
    await Promise.all(Object.values(arms).map((arm) => arm.stop()));
    run.finish(status);
  }
  if (differences.length) process.exitCode = 1;
}

await main();
