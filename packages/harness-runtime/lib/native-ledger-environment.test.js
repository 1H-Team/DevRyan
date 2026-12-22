import { afterEach, beforeEach, describe, expect, test as bunTest } from 'bun:test';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { finishFixtureMutation } from '../test/session-change-fixture.js';
import { changeRuntimes } from '../test/change-runtimes.js';
import { createNativeLedgerOwnerFor, createSessionMutationHost } from './session-mutation-host.js';
import { NATIVE_LEDGER_SETTINGS } from './native-ledger-owner.js';

const test = (name, run) => bunTest(name, run, 60_000);
const runtimes = changeRuntimes();
let base, directory, log, owner, runtime, mutations;

beforeEach(async () => {
  base = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-ledger-environment-')));
  directory = path.join(base, 'repo'); log = path.join(base, 'programs.log');
  await fs.mkdir(directory);
  const git = (...args) => execFileSync('git', args, { cwd: directory });
  git('init', '-q'); git('config', 'user.name', 'Test'); git('config', 'user.email', 'test@example.invalid');
  await fs.writeFile(path.join(directory, '.gitattributes'), '*.txt filter=recorded diff=recorded\n');
  await fs.writeFile(path.join(directory, 'a.txt'), 'base\n');
  git('add', '.'); git('commit', '-qm', 'base');
  // Every program records its label and whether it saw the made-up server setting.
  const program = async (label, body = 'exit 0') => {
    const file = path.join(base, label);
    await fs.writeFile(file, `#!/bin/sh\necho "${label} \${ACME_INTERNAL_SETTING+visible}" >> '${log}'\n${body}\n`, { mode: 0o755 });
    return file;
  };
  git('config', 'filter.recorded.clean', await program('clean', 'cat'));
  git('config', 'filter.recorded.smudge', await program('smudge', 'cat'));
  git('config', 'diff.recorded.textconv', await program('textconv', 'cat "$1"'));
  git('config', 'diff.external', await program('external-diff'));
  git('config', 'core.sshCommand', await program('ssh', 'exit 1'));
  git('config', 'hook.recorded.command', await program('hook'));
  for (const event of ['post-index-change', 'reference-transaction']) git('config', '--add', 'hook.recorded.event', event);
  // Last: Git starts it for the commands above too.
  git('config', 'core.fsmonitor', await program('fsmonitor', 'exit 1'));
  await fs.rm(log, { force: true });
  process.env.ACME_INTERNAL_SETTING = 'made-up';
});
afterEach(async () => {
  delete process.env.ACME_INTERNAL_SETTING;
  await runtimes.settle(runtime, async () => {
    await mutations?.close(); await owner?.close();
    await fs.rm(base, { recursive: true, force: true });
    runtime = undefined; mutations = undefined; owner = undefined;
  });
});

const record = async (options) => {
  const storage = path.join(base, 'storage');
  owner = createNativeLedgerOwnerFor(path.join(base, 'ledger'), undefined, options);
  mutations = createSessionMutationHost({ directory: path.join(base, 'ledger'), ledgerOwner: owner });
  runtime = runtimes.create({ directory: storage }, { owner });
  const call = { directory, sessionID: 'ses_1', messageID: 'msg_1', userMessageID: 'user_1', callID: 'call_1' };
  await mutations.warm({ directory });
  await runtime.begin(call);
  await fs.writeFile(path.join(directory, 'a.txt'), 'changed\n');
  await fs.writeFile(path.join(directory, 'b.txt'), 'new\n');
  await finishFixtureMutation(runtime, call, storage);
  const { files } = await runtime.summarize({ directory, rootSessionID: 'ses_1', sessions: [] });
  return { programs: [...new Set((await fs.readFile(log, 'utf8')).split('\n').filter(Boolean))],
    files: files.map((file) => [file.path, file.status, file.additions, file.deletions]) };
};

describe('the environment of the ledger process', () => {
  test("is the host's own by default: the one program a checkout can start there sees it", async () => {
    const recorded = await record();
    expect(recorded.programs).toEqual(['fsmonitor visible']);
    expect(recorded.files.map(([file]) => file).sort()).toEqual(['a.txt', 'b.txt']);
  });

  test('is what getEnv gives, for the ledger and so for the Git it starts, with the same record', async () => {
    const { ACME_INTERNAL_SETTING: _hidden, ...given } = process.env;
    const recorded = await record({ getEnv: () => given });
    expect(recorded.programs).toEqual(['fsmonitor ']);
    expect(recorded.files.map(([file]) => file).sort()).toEqual(['a.txt', 'b.txt']);
  });

  test('NATIVE_LEDGER_SETTINGS names every setting the ledger reads', async () => {
    // Every name in the sources, however it is read, except the ones that are no setting of a started ledger.
    const other = ['DEVRYAN_TASK', 'DEVRYAN_DOCUMENT', 'DEVRYAN_PLAN_READ', // tool names in test vectors
      'DEVRYAN_LEDGER_SOURCE_DIGEST', // read by the build
      'DEVRYAN_LEDGER_FS_FAULTS']; // a test's, which the owner passes itself
    const native = path.join(import.meta.dir, '..', 'native');
    const named = new Set();
    for (const crate of ['ledger/ledger-native', 'ledger/ledger-io', 'ledger-core']) {
      for (const file of await fs.readdir(path.join(native, crate, 'src'), { recursive: true })) {
        if (!file.endsWith('.rs')) continue;
        const text = await fs.readFile(path.join(native, crate, 'src', file), 'utf8');
        for (const [, name] of text.matchAll(/"(DEVRYAN_[A-Z0-9_]+)"/g)) named.add(name);
      }
    }
    expect([...NATIVE_LEDGER_SETTINGS, ...other].sort()).toEqual([...named].sort());
  });
});
