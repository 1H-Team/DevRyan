// Which of the server's variables are its launch secrets: `devryan serve`
// sends them to its background server over IPC, and the programs the server
// starts for itself start without them. An environment given to a process at
// its start stays readable to the system user's other processes (`ps`) for
// that process's whole life.
export const LAUNCH_SECRETS_VARIABLE = 'DEVRYAN_LAUNCH_SECRETS';

const SECRET_NAME = /TOKEN|SECRET|PASSWORD|PASSWD|PASSPHRASE|CREDENTIAL|AUTHORIZATION|AUTH_CONTENT|CRED_CONTENTS|API_?KEY|_KEY$/i;
// Such as a database's connection string.
const URL_WITH_PASSWORD = /:\/\/[^/@\s]*:[^/@\s]+@/;
// Such as Git's http.extraHeader in GIT_CONFIG_VALUE_<n> or GIT_CONFIG_PARAMETERS.
const AUTHORIZATION_HEADER = /\bauthorization\s*:/i;
// A runtime can read its proxy before the first message arrives.
const PROXY_NAME = /_PROXY$/i;

export const isLaunchSecret = (name, value) => SECRET_NAME.test(name) || AUTHORIZATION_HEADER.test(value)
  || (URL_WITH_PASSWORD.test(value) && !PROXY_NAME.test(name));

const GIT_CONFIG_PAIR = /^GIT_CONFIG_(?:COUNT|KEY_\d+|VALUE_\d+)$/;

// Git refuses to run when one of the pairs GIT_CONFIG_COUNT announces is
// missing, so the pairs without a secret are numbered again.
const gitConfigPairs = (env) => {
  const pairs = [];
  for (let index = 0; index < Number(env.GIT_CONFIG_COUNT); index += 1) {
    const key = env[`GIT_CONFIG_KEY_${index}`];
    const value = env[`GIT_CONFIG_VALUE_${index}`];
    if (key === undefined || value === undefined) break;
    if (!isLaunchSecret('', key) && !isLaunchSecret('', value)) pairs.push([key, value]);
  }
  return Object.assign({}, pairs.length > 0 ? { GIT_CONFIG_COUNT: String(pairs.length) } : {},
    ...pairs.map(([key, value], index) => ({ [`GIT_CONFIG_KEY_${index}`]: key, [`GIT_CONFIG_VALUE_${index}`]: value })));
};

/**
 * The environment of a program the server starts for itself: `env` without
 * the launch secrets, except the names in `keep` that the program reads.
 */
export const withoutLaunchSecrets = (env, keep = []) => ({
  ...Object.fromEntries(Object.entries(env).filter(([name, value]) => value !== undefined && name !== LAUNCH_SECRETS_VARIABLE
    && !GIT_CONFIG_PAIR.test(name) && (keep.includes(name) || !isLaunchSecret(name, value)))),
  ...gitConfigPairs(env),
});
