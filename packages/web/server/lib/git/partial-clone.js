// A partial clone has only some of its objects, and Git loads others when a
// command needs them. A command that only reads does not (`gitReadEnv`), so its
// failure is explained here, in place of Git's own words.
const MISSING_OBJECT = /lazy fetching disabled|missing object|unable to (?:read|parse)|bad object|could not read [0-9a-f]{40}/i;
const PARTIAL_CLONE_ARGS = ['config', '--get-regexp', '^(remote\\..*\\.(promisor|partialclonefilter)|extensions\\.partialclone)$'];

export const createPartialCloneError = () => Object.assign(new Error(
  'This is a partial clone, and part of what this view needs is not on this computer. DevRyan does not load it by itself. '
  + 'Open the same commit or file in a terminal, for example with `git show` or `git diff`, and Git loads what is missing.',
), { code: 'GIT_PARTIAL_CLONE', statusCode: 409 });

export const isPartialCloneError = (value) => value?.code === 'GIT_PARTIAL_CLONE';

/** The error to show for a read that failed with `message`, or null when a
 * missing part is not the reason. `git` runs a command in the repository. */
export const explainMissingObject = async (message, git) => (
  MISSING_OBJECT.test(message ?? '') && await git(PARTIAL_CLONE_ARGS) ? createPartialCloneError() : null
);
