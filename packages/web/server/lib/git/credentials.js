import fs from 'fs';
import path from 'path';
import os from 'os';

import { scrubGitOutput } from './push-result.js';

// An entry for a token alone has it in the user name's place, without a password
// or with a fixed word there. Such an entry names nobody.
const namesUser = ({ username, password }) => Boolean(username) && Boolean(password)
  && password.toLowerCase() !== 'x-oauth-basic' && scrubGitOutput(username) === username;

export function discoverGitCredentials() {
  const credentials = [];
  const credentialsPath = path.join(os.homedir(), '.git-credentials');

  if (!fs.existsSync(credentialsPath)) {
    return credentials;
  }

  try {
    const content = fs.readFileSync(credentialsPath, 'utf8');
    const lines = content.split('\n').filter(line => line.trim());

    for (const line of lines) {
      try {
        const url = new URL(line.trim());
        const hostname = url.hostname;
        const pathname = url.pathname && url.pathname !== '/' ? url.pathname : '';
        const host = hostname + pathname;
        const username = url.username || '';

        if (host && namesUser(url)) {
          const exists = credentials.some(c => c.host === host && c.username === username);
          if (!exists) {
            credentials.push({ host, username });
          }
        }
      } catch {
        continue;
      }
    }
  } catch (error) {
    console.error('Failed to read .git-credentials:', error);
  }

  return credentials;
}
