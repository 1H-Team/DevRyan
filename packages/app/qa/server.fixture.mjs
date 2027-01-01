// The server the app's tests start behind the real edge:
//   node server.fixture.mjs <root> [ok | slow | busy | accounts-off | accounts-away | held | held-refused | fail <code> | silent | previous]
// <root> is also HOME. `ok` is the real entry and the real application on a
// synthetic runtime bundle (packages/web/server/lib/edge/app-shell-application.fixture.mjs).
// `slow` is `ok`, and takes twelve seconds to close, enough for a picture in each appearance. `busy` is `ok`, and says that a scheduled task runs.
// `accounts-off` is `ok` on a server whose owner has an account and has switched the accounts off;
// `accounts-away` has them on, and nothing answers.
// `held` is the real entry and the real recovery application on a bundle whose start is
// held; its resume is granted without a checkpoint and the next start is `ok`.
// `held-refused` refuses the resume. `fail` ends as a start that cannot go on; `silent`
// never becomes ready; `previous` waits for ever for the server before it.
import fs from 'node:fs';
import { registerHooks } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const [root, mode = 'ok', code] = process.argv.slice(2);
const server = new URL('../../web/server/', import.meta.url);
const file = (name) => new URL(name, server).href;
const host = 'lib/opencode/runtime-host/';
const resumed = path.join(root, 'resumed');

if (process.env.HOME !== root) throw new Error('HOME is not the test root');

if (mode === 'silent' || mode === 'previous') {
  if (mode === 'previous') {
    const { openStartReport, reportStartPhase } = await import(file('lib/edge/start-report.js'));
    openStartReport();
    reportStartPhase('previous_server');
  }
  setInterval(() => {}, 60_000);
} else if (mode === 'fail') {
  const { openStartReport, reportStartFailure, reportStartPhase } = await import(file('lib/edge/start-report.js'));
  openStartReport();
  reportStartPhase('bundle_artifact_verification');
  reportStartFailure(Object.assign(new Error('The runtime bundle does not verify'), { code }));
  process.exit(1);
} else if (['ok', 'slow', 'busy', 'accounts-off', 'accounts-away'].includes(mode) || fs.existsSync(resumed)) {
  process.argv = [process.argv[0], '', root, ...(mode === 'slow' ? ['--slow-close=12000'] : [])];
  if (mode.startsWith('accounts')) {
    const data = path.join(root, 'control', 'bundles', 'selected', 'web-data');
    for (const name of ['URL', 'PUBLISHABLE_KEY', 'SECRET_KEY']) process.env[`DEVRYAN_SUPABASE_${name}`] = name === 'URL' ? 'https://accounts.invalid' : 'made-up';
    const { writeSupabaseConnectionPreference } = await import(file('lib/multi-user/connection-preference.js'));
    await writeSupabaseConnectionPreference(data, mode === 'accounts-away');
    const vault = await (await import(file('lib/multi-user/vault.js'))).createSessionVault({ dataDirectory: data });
    await vault.set('supabase-local-owner', { principal: { id: '2b0c8f4e-5d1a-4c3b-9e7f-1a2b3c4d5e6f', role: 'admin', scope: 'managed', assignments: [], policy: {} }, sessions: [] });
  }
  if (mode === 'busy') {
    const asked = '(await started).getQuitRiskStatus()';
    const says = JSON.stringify({ tunnel: { active: false }, scheduledTasks: { verified: true, runningScheduledTasksCount: 1 }, scheduledTasksVerified: true });
    registerHooks({ load: (url, context, next) => {
      const loaded = next(url, context);
      if (url !== file('lib/edge/shell-server.js')) return loaded;
      const source = String(loaded.source);
      if (!source.includes(asked)) throw new Error('shell-server.js asks for the quit risk in another way');
      return { ...loaded, source: source.replace(asked, `(${says})`) };
    } });
  }
  await import(file('lib/edge/app-shell-application.fixture.mjs'));
} else {
  globalThis.__held = {
    admission: 'held',
    controlRoot: path.join(root, 'control'),
    descriptor: { bundleID: 'candidate' },
    selection: { previousBundleID: 'retained', revision: 7, reconciliationRequired: true },
    rollbackRecovery: { candidateBundleID: 'candidate' },
  };
  globalThis.__resume = ({ input }) => {
    if (mode === 'held-refused' || input.expectedRevision !== 7) {
      throw Object.assign(new Error('The original checkpoint does not verify'), { code: 'bundle_recovery_proof_required' });
    }
    fs.writeFileSync(resumed, '');
    return { state: 'restart_required' };
  };
  const stands = new Map([
    [file(`${host}runtime-entry-bootstrap.js`), 'export const prepareNativeRuntimeEntry = () => globalThis.__held;'],
    [file(`${host}runtime-bundle-binding.js`), 'export const selectedRuntimeBundle = globalThis.__held;'],
    [file(`${host}runtime-bundle-resume.js`), 'export const resumeRuntimeBundle = (request) => globalThis.__resume(request);'],
  ]);
  registerHooks({ load: (url, context, next) => (stands.has(url) ? { format: 'module', shortCircuit: true, source: stands.get(url) } : next(url, context)) });
  const entry = file('index.js');
  process.argv = [process.argv[0], fileURLToPath(entry)];
  await import(entry);
}
