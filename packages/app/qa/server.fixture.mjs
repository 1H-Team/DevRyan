// The server the app's tests start behind the real edge:
//   node server.fixture.mjs <root> [ok | slow | held | held-refused | fail <code> | silent]
// <root> is also HOME. `ok` is the real entry and the real application on a
// synthetic runtime bundle (packages/web/server/lib/edge/app-shell-application.fixture.mjs).
// `slow` is `ok`, and takes four seconds to close.
// `held` is the real entry and the real recovery application on a bundle whose start is
// held; its resume is granted without a checkpoint and the next start is `ok`.
// `held-refused` refuses the resume. `fail` ends as a start that cannot go on; `silent`
// never becomes ready.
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

if (mode === 'silent') {
  setInterval(() => {}, 60_000);
} else if (mode === 'fail') {
  const { openStartReport, reportStartFailure, reportStartPhase } = await import(file('lib/edge/start-report.js'));
  openStartReport();
  reportStartPhase('bundle_artifact_verification');
  reportStartFailure(Object.assign(new Error('The runtime bundle does not verify'), { code }));
  process.exit(1);
} else if (mode === 'ok' || mode === 'slow' || fs.existsSync(resumed)) {
  process.argv = [process.argv[0], '', root, ...(mode === 'slow' ? ['--slow-close'] : [])];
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
