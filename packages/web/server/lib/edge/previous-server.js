// An app that owns its backend through the edge (`--spawn --shell`) starts it
// again as soon as it hears that it ended. The old server may still be
// shutting down then (its edge died and the watchdog ended it, or the app
// died and was opened again), and it holds the data root's owner lock and the
// native host until its process has exited. So such a server leaves its pid
// in the data root, and the next one waits for that process first.
//
// The entry (server/index.js) calls both before any store owner is imported.
// The wait is bounded: after it the checks every start makes decide, as they
// do for any other owner of the data root.
import fs from 'node:fs';
import path from 'node:path';
import { resolveDevRyanDataRoot } from '@devryan/shared-runtime/node/data-root.js';
import { isProcessRunning, readProcessStartTime as readStartTime } from '../opencode/managed-process-registry.js';

export const PREVIOUS_SERVER_FILE = 'edge-server.v1.json';
/**
 * The edge's longest stop (main.rs), and a margin: 10 s for its connections, then three times the
 * 20 s grace, for a server that granted a stop and does not exit, for its SIGTERM and for its group.
 */
const LIMIT_MS = 75_000;
const POLL_MS = 50;

// `ps` prints local time: read in one zone, so a server started in another finds the same time.
const readProcessStartTime = (pid) => readStartTime(pid, { timeZone: 'UTC' });

const readRecord = (dataRoot) => {
  try {
    const record = JSON.parse(fs.readFileSync(path.join(dataRoot, PREVIOUS_SERVER_FILE), 'utf8'));
    return Number.isSafeInteger(record?.pid) && record.pid > 1 && record.pid !== process.pid ? record : null;
  } catch { return null; }
};

/**
 * Whether this process was started for an app by its edge (child.js reads and removes both variables).
 * The edge always sets the directory too; one name alone may come from a login shell. Electron hosts
 * the server in its own process, which no edge starts.
 */
export const hasShell = (env = process.env, versions = process.versions) => env.DEVRYAN_EDGE_SHELL === '1'
  && Boolean(env.DEVRYAN_EDGE_DIR) && !versions.electron;

/** Whether the recorded server still runs. Its pid may be another process's by now; a start time that cannot be read is no proof of that. */
const stillRuns = (record) => {
  if (!isProcessRunning(record.pid)) return false;
  const startTime = readProcessStartTime(record.pid);
  return startTime === null || !record.startTime || startTime === record.startTime;
};

/** Waits for the recorded server's process to exit: `none`, `settled`, or `still_running` after `limitMs`. */
export async function waitForPreviousServer({ dataRoot = resolveDevRyanDataRoot(), limitMs = LIMIT_MS, log = console, onWait = () => {} } = {}) {
  const record = readRecord(dataRoot);
  if (!record || !stillRuns(record)) return 'none';
  log.info?.('[edge] waiting for the previous server to finish closing');
  onWait();
  const deadline = Date.now() + limitMs;
  while (isProcessRunning(record.pid)) {
    if (Date.now() >= deadline) {
      log.warn?.('[edge] the previous server is still running');
      return 'still_running';
    }
    await new Promise((resolve) => { setTimeout(resolve, POLL_MS); });
  }
  return 'settled';
}

let atStart = null;
/** The user's data root as the entry found it; the selected runtime bundle takes its name (DEVRYAN_DATA_DIR) later. */
export const hostDataRoot = () => atStart ?? resolveDevRyanDataRoot();

/** Leaves this server's pid and start time for the next one; the record of one that still runs stays: it owns the data root. */
export function recordServer({ dataRoot = resolveDevRyanDataRoot(), pid = process.pid, log = console } = {}) {
  atStart = dataRoot;
  const file = path.join(dataRoot, PREVIOUS_SERVER_FILE);
  const next = `${file}.${process.pid}`;
  const record = readRecord(dataRoot);
  if (record && record.pid !== pid && stillRuns(record)) return;
  try {
    fs.mkdirSync(dataRoot, { recursive: true, mode: 0o700 });
    fs.writeFileSync(next, `${JSON.stringify({ pid, startTime: readProcessStartTime(pid) })}\n`, { mode: 0o600 });
    fs.renameSync(next, file);
  } catch (error) {
    log.warn?.(`[edge] this server's record was not written (${error?.code ?? 'failed'})`);
  }
}
