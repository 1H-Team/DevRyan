#!/usr/bin/env node
// The rehearsal's installer process: the shipped `runDesktopUpdateInstall` as its own process, started with the shipped
// arguments. Replaced: the two native renames, the wait for the old app (the rehearsal plays it), the 120 s, and
// `open`: the new version is started outside its bundle, and of the old one only the wish to start it is written down.
import fs from 'node:fs/promises';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { processStart, readUpdateIntent, runDesktopUpdateInstall } from '../../packages/electron/desktop-update-install.mjs';

const intentPath = process.argv[3], home = path.dirname(path.dirname(path.dirname(intentPath)));
const { roots, startupTimeoutMs, program, newVersion } = JSON.parse(await fs.readFile(path.join(home, 'stand-in.json'), 'utf8'));
const { ownerPID } = await readUpdateIntent(intentPath, roots);
const note = row => fs.appendFile(path.join(home, 'installer.jsonl'), `${JSON.stringify({ at: Date.now(), pid: process.pid, ...row })}\n`);
await note({ event: 'started' });
try {
  const outcome = await runDesktopUpdateInstall(intentPath, { roots, startupTimeoutMs,
    renameExclusive: async (from, to) => { if (await fs.lstat(to).catch(() => null)) throw new Error('exists'); await fs.rename(from, to); },
    swapApplications: async (left, right) => { const aside = `${left}.aside`; await fs.rename(left, aside); await fs.rename(right, left); await fs.rename(aside, right); },
    ownerExited: async (pid, start, timeout) => {
      if (pid === ownerPID) return true;
      const end = Date.now() + timeout;
      do { if (await processStart(pid) !== start) return true; await new Promise(resolve => setTimeout(resolve, 100)); } while (Date.now() < end);
      return false;
    },
    launch: async (bundle, nonce) => {
      const { version } = JSON.parse(await fs.readFile(path.join(bundle, 'Contents/Resources/e3x.json'), 'utf8'));
      await note({ event: 'launch', version });
      if (version === newVersion) spawn(program, ['--target', bundle, `--devryan-update-attempt=${nonce}`], { detached: true, stdio: 'ignore' }).unref();
    } });
  await note({ event: 'ended', outcome });
} catch (error) { await note({ event: 'ended', outcome: `error ${error.code ?? error.message}` }); process.exitCode = 2; }
