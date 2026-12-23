import { NATIVE_LEDGER_SETTINGS, gitReadEnv } from '@devryan/harness-runtime';
import { managedGitProcessEnv } from '../managed-process-env.js';
import { resolveMultiUserConfig } from '../multi-user/config.js';
import { withoutLaunchSecrets } from '@devryan/shared-runtime/lib/launch-secret-names.js';

const SETTINGS = new Set(NATIVE_LEDGER_SETTINGS);

// The environment of devryan-ledger, and so of the Git it starts in checkouts,
// where it only reads (`gitReadEnv`): `ls-files` and `check-ignore` would start
// the repository's core.fsmonitor. One process serves every session, so the host's mode
// decides: while the multi-user runtime is enabled, managed Git's list and the
// ledger's own settings; otherwise the server's environment without its launch
// secrets.
export const ledgerProcessEnv = (managed, env = process.env) => gitReadEnv(managed === false ? withoutLaunchSecrets(env) : {
  ...managedGitProcessEnv(env),
  ...Object.fromEntries(Object.entries(env).filter(([name]) => SETTINGS.has(name))),
});

// Whether this host starts in multi-user mode, before the multi-user runtime
// says so. A configuration that cannot be read counts as managed; the
// multi-user runtime reports it.
export const configuredAsManaged = (dataDirectory) => {
  try { return resolveMultiUserConfig({ dataDirectory }).enabled === true; } catch { return true; }
};
