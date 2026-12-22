#!/usr/bin/env node
// One live session on an isolated host (X5-0): the server's own composition
// (startServer, the same entry Electron and `devryan serve` use) on a private
// QA profile prepared by native-backend-ui-diagnostic.mjs, with the
// deterministic loopback model (devryan-smoke/smoke-write). It sends the
// synthetic tool prompt (a read and a confined write: the writer channel), then
// a plain reply prompt, waits for both to settle, and stops the server. The
// recorder runs it with the tap preloaded; the server runs in a forked child
// (live-server.mjs), which inherits the tap through `--import`.
//
//   node scripts/test-isolation-guard.mjs node scripts/host-channels/live-session.mjs --artifact-root <repository-owned artifact dir>
//
// Nothing touches the owner's app, profile, data, logs or keychain: the profile
// is created under this run's scratch (the OS temp dir's devryan-qa family),
// HOME and every data root point inside it, no credential is copied or asked
// for, and the local owner session the server issues to its own loopback
// caller (no password) authorises the requests. It is removed on every outcome
// unless --keep-artifacts. Exit 0 when both prompts settled without an error.
import { execFileSync, fork } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { prepareRuntimeUiProfile } from '../qa/native-backend-ui-diagnostic.mjs';
import { createQaHostLaunchEnvironment } from '../qa/launch-environment.mjs';
import { createRunRoot, scratchParent } from '../qa/run-root.mjs';
import { isolationProblems } from '../test-isolation-check.mjs';

const repository = fs.realpathSync(path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..'));
const log = (line) => process.stderr.write(`[live-session] ${line}\n`);
const { values } = parseArgs({ options: { 'artifact-root': { type: 'string' }, 'keep-artifacts': { type: 'boolean', default: false } } });
const problems = isolationProblems();
if (problems.length) { log(`refusing to run outside the test isolation guard:\n  - ${problems.join('\n  - ')}`); process.exit(64); }
if (!values['artifact-root']) { log('--artifact-root is required'); process.exit(64); }
const artifactRoot = fs.realpathSync(path.resolve(values['artifact-root']));

const run = createRunRoot({ parent: scratchParent('qa'), prefix: 'host-channels-live-', owner: 'host-channels-live', keepArtifacts: values['keep-artifacts'] });
let profile = null;
let child = null;
let status = 'failed';
const result = {};
try {
  const runtimeRoot = path.join(run.dir, 'runtime'), workspace = path.join(run.dir, 'workspace');
  fs.mkdirSync(path.join(workspace, 'src'), { recursive: true, mode: 0o700 });
  fs.writeFileSync(path.join(workspace, 'src/tasks.mjs'), 'export const tasks = ["host channel recording"];\n', { mode: 0o600 });
  execFileSync('git', ['init', '--quiet', workspace]);
  profile = await prepareRuntimeUiProfile({ cell: { transport: 'runtime-fixture' }, runtimeRoot, workspace, targetGeneration: 2, artifactRoot, runScope: run.scope });
  await profile.verifyInputs();
  const env = { ...process.env, ...createQaHostLaunchEnvironment(profile.env, { DEVRYAN_DIST_DIR: path.join(repository, 'packages/web/dist') }) };
  log('profile ready; starting the server');
  child = fork(path.join(repository, 'scripts/host-channels/live-server.mjs'), [], { cwd: repository, env, stdio: ['ignore', 'inherit', 'inherit', 'ipc'] });
  const answer = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('the live session did not finish within 300 s')), 300_000);
    // Only the tagged answer: the server also reports its own startup (`devryan:ready`) to a parent over IPC.
    child.on('message', (message) => { if (message?.type === 'live-session-answer') { clearTimeout(timer); resolve(message.answer); } });
    child.once('exit', (code, signal) => { clearTimeout(timer); reject(new Error(`the live server exited (${code ?? signal}) before answering`)); });
    child.send({ type: 'live-session', workspace, toolPrompt: profile.toolPrompt });
  });
  Object.assign(result, answer);
  const exit = await new Promise((resolve) => (child.exitCode !== null || child.signalCode !== null ? resolve({ code: child.exitCode, signal: child.signalCode })
    : child.once('exit', (code, signal) => resolve({ code, signal }))));
  result.serverExit = exit;
  status = answer?.status === 'passed' && exit.code === 0 ? 'passed' : 'failed';
} catch (error) {
  result.error = String(error?.stack ?? error).slice(0, 4000);
} finally {
  if (child && child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
  try { await profile?.close(); } catch (error) { result.closeError = String(error?.message ?? error); status = 'failed'; }
  result.status = status;
  process.stdout.write(`${JSON.stringify(result)}\n`);
  run.finish(status);
}
process.exitCode = status === 'passed' ? 0 : 1;
