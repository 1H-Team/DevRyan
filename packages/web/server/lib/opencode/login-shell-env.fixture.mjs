// Run by login-shell-env.test.js on Bun and on Node, with a secret on
// descriptor 3: asks the login shell as the entry does, then prints what is left.
import fs from 'node:fs';
import { settleLoginShellEnv, startupLoginShellEnv } from './login-shell-env.js';

const snapshot = await settleLoginShellEnv();
console.log(JSON.stringify({ found: process.env.FOUND ?? null, secret: fs.readFileSync(3, 'utf8'),
  kept: snapshot !== null && startupLoginShellEnv() === snapshot, edge: process.env.DEVRYAN_EDGE_SHELL ?? null }));
process.exit(0);
