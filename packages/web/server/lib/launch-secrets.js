// `devryan serve` starts the server in the background. An environment given to
// a process at its start stays readable to the system user's other processes
// (`ps`) for that process's whole life, so the secrets in it travel over the
// launch's IPC channel instead. The server asks for them before it reads any
// setting and puts them back into its own `process.env`, where every reader
// finds them. A server started any other way keeps the environment it was given.
export const LAUNCH_SECRETS_VARIABLE = 'DEVRYAN_LAUNCH_SECRETS';
const MESSAGE = 'devryan:launch-secrets';
const TIMEOUT_MS = 15_000;

const SECRET_NAME = /TOKEN|SECRET|PASSWORD|PASSWD|PASSPHRASE|CREDENTIAL|AUTHORIZATION|AUTH_CONTENT|API_?KEY|_KEY$/i;
// Such as a database's connection string.
const URL_WITH_PASSWORD = /:\/\/[^/@\s]*:[^/@\s]+@/;
// A runtime can read its proxy before the first message arrives.
const PROXY_NAME = /_PROXY$/i;

const isSecret = (name, value) => SECRET_NAME.test(name) || (URL_WITH_PASSWORD.test(value) && !PROXY_NAME.test(name));

/** Splits the environment of a background server into what it starts with and what it is sent. */
export const splitLaunchSecrets = (env) => {
  const secrets = {};
  const rest = {};
  for (const [name, value] of Object.entries(env)) {
    if (value === undefined || name === LAUNCH_SECRETS_VARIABLE) continue;
    if (isSecret(name, value)) secrets[name] = value;
    else rest[name] = value;
  }
  if (Object.keys(secrets).length > 0) rest[LAUNCH_SECRETS_VARIABLE] = 'ipc';
  return { env: rest, secrets };
};

/** Answers the started server's request. Its exit or a lost channel is the launch's to report. */
export const answerLaunchSecrets = (child, secrets) => {
  child.on('message', (message) => {
    if (message?.type === MESSAGE && child.connected) child.send({ type: MESSAGE, secrets }, () => {});
  });
};

/** In the server: waits for the secrets, if its launcher holds some. */
export const receiveLaunchSecrets = async (target = process, { timeoutMs = TIMEOUT_MS } = {}) => {
  const announced = target.env[LAUNCH_SECRETS_VARIABLE];
  delete target.env[LAUNCH_SECRETS_VARIABLE];
  if (announced !== 'ipc') return;
  const secrets = await new Promise((resolve, reject) => {
    const settle = (action, value) => {
      clearTimeout(timer);
      target.off('message', onMessage);
      target.off('disconnect', onLost);
      action(value);
    };
    const onLost = () => settle(reject, new Error('The server\'s launcher ended before it sent the server its secrets.'));
    const onMessage = (message) => { if (message?.type === MESSAGE) settle(resolve, message.secrets); };
    const timer = setTimeout(onLost, timeoutMs);
    target.on('message', onMessage);
    target.on('disconnect', onLost);
    if (!target.send || !target.connected) onLost();
    else target.send({ type: MESSAGE }, (error) => { if (error) onLost(); });
  });
  for (const [name, value] of Object.entries(secrets ?? {})) if (typeof value === 'string') target.env[name] = value;
};
