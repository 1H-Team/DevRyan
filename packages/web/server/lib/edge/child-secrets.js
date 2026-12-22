// What the edge hands the server it starts on descriptor 3: one JSON line with
// the MAC key, the UI password, an app's discovery token (child.js), and the
// app's own launch secrets, `environment`. An environment given to a process at
// its start stays readable to the system user's other processes (`ps`), so an
// app starts the edge without them (`withoutLaunchSecrets`) and sends them
// here. The entry puts them into its own `process.env` before anything reads a
// setting; the rest of the line waits for child.js.
import fs from 'node:fs';
import { adoptLegacyEnvironment } from '@devryan/shared-runtime/lib/legacy-environment.js';

export const EDGE_SECRETS_FD = 3;
const SECRETS_LIMIT = 64 * 1024;
const fail = (code) => Object.assign(new Error(code), { code });

const readDescriptor = (fd) => {
  const chunks = [];
  let total = 0;
  const buffer = Buffer.alloc(8192);
  for (;;) {
    let count;
    try { count = fs.readSync(fd, buffer, 0, buffer.length, null); } catch (error) {
      if (error?.code === 'EAGAIN') continue;
      throw fail('edge_secrets_unreadable');
    }
    if (count === 0) break;
    total += count;
    if (total > SECRETS_LIMIT) throw fail('edge_secrets_too_large');
    chunks.push(Buffer.from(buffer.subarray(0, count)));
  }
  try { fs.closeSync(fd); } catch { /* already closed */ }
  return Buffer.concat(chunks).toString('utf8');
};

let received = null;

/** The line, once: what the entry read, or descriptor 3 where no entry did. */
export const takeEdgeSecretsLine = (fd) => {
  const line = received ?? readDescriptor(fd);
  received = null;
  return line;
};

/** In a server the edge started: takes the app's launch secrets into `env`. A malformed line fails with a code only. */
export function receiveEdgeEnvironment({ env = process.env, read = readDescriptor } = {}) {
  if (!env.DEVRYAN_EDGE_DIR) return;
  const line = read(EDGE_SECRETS_FD);
  let environment;
  try { environment = JSON.parse(line).environment ?? {}; } catch { throw fail('edge_secrets_malformed'); }
  if (typeof environment !== 'object' || Array.isArray(environment) || !Object.values(environment).every((value) => typeof value === 'string')) throw fail('edge_secrets_malformed');
  Object.assign(env, environment);
  adoptLegacyEnvironment(env);
  received = line;
}
