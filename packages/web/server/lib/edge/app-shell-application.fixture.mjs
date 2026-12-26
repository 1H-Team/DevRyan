// Run by crates/edge/tests/app_shell.rs as the server an app's edge starts
// (`devryan-edge serve --spawn --shell ... -- node <this> <root>`): the real
// entry, server/index.js, and the real application.js, on a synthetic runtime
// bundle under <root>, which is also HOME. OpenCode's start is deferred until
// the app asks for it, which the test does not: there is no native controller.
// A second start on the same root finds the first one's bundle and data.
//   --hold-start  OpenCode's start, which only an app defers, waits for ever (`--spawn` without an app)
//   --slow-close[=ms]  the native owner takes four seconds (or `ms`) to close, as a busy host does
import fs from 'node:fs';
import { registerHooks } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { server, watchApplication, writeBundle } from './synthetic-application.fixture.mjs';

const root = process.argv[2];
const state = { scheduled: 0, closes: 0, holdNativeStart: process.argv.includes('--hold-start') };
const slow = process.argv.find((argument) => /^--slow-close(?:=\d+)?$/.test(argument));
if (slow) state.onClose = () => new Promise((resolve) => { setTimeout(resolve, Number(slow.split('=')[1] ?? 4_000)); });
watchApplication(state);
globalThis.fetch = async () => { throw new Error('offline'); };

// The app's launch secret is there before the bundle is bound; its name only is written down,
// and whether it is the login shell's instead of the app's.
// The bundle is written and bound here instead of being provisioned from a native build.
globalThis.__bindBundle = async () => {
  fs.writeFileSync(path.join(root, 'received'), Object.keys(process.env).filter((name) => /ACME_TOKEN|LAUNCH_SECRETS/.test(name) && process.env[name])
    .map((name) => (process.env[name] === 'from-the-shell' ? `${name} from the shell` : name)).join());
  const known = path.join(root, 'bundle.json');
  const written = writeBundle(root, state, { existing: fs.existsSync(known) });
  fs.writeFileSync(known, '{}');
  process.env.DEVRYAN_RUNTIME_BUNDLE_ROOT = written.controlRoot;
  const { initializeRuntimeBundleBinding } = await import(new URL('lib/opencode/runtime-host/runtime-bundle-binding.js', server));
  return initializeRuntimeBundleBinding();
};
const entry = new URL('index.js', server).href;
const bootstrap = new URL('lib/opencode/runtime-host/runtime-entry-bootstrap.js', server).href;
registerHooks({ load: (url, context, next) => (url === bootstrap
  ? { format: 'module', shortCircuit: true, source: 'export const prepareNativeRuntimeEntry = () => globalThis.__bindBundle();' }
  : next(url, context)) });
process.argv = [process.argv[0], fileURLToPath(entry)];
await import(entry);
