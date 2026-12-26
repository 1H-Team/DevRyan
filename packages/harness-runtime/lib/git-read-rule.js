// The one rule for a Git command that only reads: Git starts no program that
// the repository names, except its clean filters. Git LFS needs those, and
// without them every file it keeps would read as changed.
const READ_SETTINGS = [
  ['core.fsmonitor', 'false'],
  ['core.hooksPath', '/dev/null'],
  // The only hook a read can fire: `diff` updates the index. gitReadEnv also
  // switches off each configured hook by name. This one is for a hook that was
  // configured since they were listed; Git 2.54 does not know it.
  ['hook.post-index-change.enabled', 'false'],
  // `diff` runs a full Git inside each submodule, under the submodule's
  // configuration; `short` compares its commits only.
  ['diff.submodule', 'short'],
  ['log.showSignature', 'false'],
];

/** For every diff, log or show: there is no setting that says the same. */
export const GIT_READ_DIFF_FLAGS = Object.freeze(['--no-ext-diff', '--no-textconv']);

/** Lists the hooks defined in configuration, which Git 2.54 and later run
 * whatever core.hooksPath is. Exits with 1 when there are none. */
export const GIT_CONFIGURED_HOOKS_ARGS = Object.freeze(
  ['config', '--null', '--name-only', '--get-regexp', '^hook\\..*\\.command$'],
);

const quote = (value) => `'${value.replaceAll("'", "'\\''")}'`;
const settings = (entries) => entries.map(([key, value]) => `${quote(key)}=${quote(value)}`);

/** The settings that switch off each hook GIT_CONFIGURED_HOOKS_ARGS listed, as
 * GIT_CONFIG_PARAMETERS entries. */
export const disabledConfiguredHooks = (listed) => {
  const names = new Set(String(listed || '').split('\0').filter(Boolean)
    .map((key) => key.slice('hook.'.length, -'.command'.length)));
  return settings([...names].map((name) => [`hook.${name}.enabled`, 'false']));
};

/** `env` for a Git command that only reads. */
export const gitReadEnv = (env, listedHooks = '') => ({
  ...env,
  GIT_OPTIONAL_LOCKS: '0',
  // In a partial clone Git would load a missing object from the remote, through
  // whatever the repository's configuration names for that. Git 2.45 and later.
  GIT_NO_LAZY_FETCH: '1',
  GIT_CONFIG_PARAMETERS: [env.GIT_CONFIG_PARAMETERS, ...settings(READ_SETTINGS), ...disabledConfiguredHooks(listedHooks)]
    .filter(Boolean).join(' '),
});
