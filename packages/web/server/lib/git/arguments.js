// The rule for values that reach a Git command line from outside the server: a
// request, a repository's configuration, a stored record or a remote. Git reads
// an argument that starts with "-" as an option, so such a value is refused
// before Git starts. Paths have their own rule in `project-path.js`.

export const invalidArgument = (message) => Object.assign(new Error(message), {
  code: 'GIT_INVALID_ARGUMENT',
  statusCode: 400,
});

/** Returns `value` unchanged, or throws. `label` names it in the message. */
export function assertGitValue(value, label) {
  if (typeof value !== 'string') throw invalidArgument(`${label} must be text`);
  // eslint-disable-next-line no-control-regex
  if (/[\0-\x1f\x7f]/.test(value)) throw invalidArgument(`${label} may not contain control characters`);
  // Callers may strip a ref prefix, so the name behind one counts too.
  if (/^\s*(?:refs\/)?(?:(?:heads|remotes|tags)\/)?-/.test(value)) throw invalidArgument(`${label} may not start with "-"`);
  return value;
}

/** `assertGitValue` for a value that may be left out. */
export const assertOptionalGitValue = (value, label) => (value ? assertGitValue(value, label) : value);

/** `assertGitValue` for the name of a commit. `name:path` would be a file in it. */
export const assertCommitName = (value, label) => {
  if (assertGitValue(value, label).includes(':')) throw invalidArgument(`${label} must be a commit`);
  return value;
};

export const assertOptionalCommitName = (value, label) => (value ? assertCommitName(value, label) : value);

// The flags a caller may add. None takes a value.
const FLAGS = {
  pull: new Set(['--rebase', '--no-rebase', '--ff', '--no-ff', '--ff-only', '--autostash', '--no-autostash', '--tags', '--no-tags', '--prune']),
  fetch: new Set(['--all', '--tags', '--no-tags', '--prune']),
  push: new Set(['--set-upstream', '-u', '--force-with-lease', '--force', '-f', '--tags', '--follow-tags', '--atomic', '--dry-run', '-n']),
};

/** The flags in `options` (a list, or an object with null values) as a list. */
export function gitFlags(command, options) {
  const flags = Array.isArray(options)
    ? options
    : Object.entries(options && typeof options === 'object' ? options : {})
      .map(([flag, value]) => (value == null ? flag : `${flag}=${value}`));
  for (const flag of flags) {
    if (!FLAGS[command].has(flag)) throw invalidArgument(`This option is not supported for git ${command}`);
  }
  return [...flags];
}

/** Checks a stored `git worktree add` command before it runs again. */
export function assertWorktreeAddArgs(args) {
  const [command, action, noCheckout, ...rest] = args;
  if (command !== 'worktree' || action !== 'add' || noCheckout !== '--no-checkout') {
    throw invalidArgument('The stored worktree command is not supported');
  }
  for (const value of rest[0] === '-b' ? rest.slice(1) : rest) assertGitValue(value, 'Worktree value');
  return args;
}
