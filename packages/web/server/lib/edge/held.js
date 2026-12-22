// The server's own edge (./DOCUMENTATION.md, design X4a §1.4, decision "X4b
// step 4"): every start of the web server, Electron's and `devryan serve`'s
// included, runs devryan-edge as a held child of the server's process and
// listens only behind it. There is no direct listen and no fallback: a
// missing or altered edge binary, or an edge that cannot bind, refuses the
// start.
//
// One start:
//   1. checks the binary (native-edge.js) and resolves the public host and port
//      the way the entries do (`host`, else DEVRYAN_HOST, else 127.0.0.1;
//      `port`, else 3000);
//   2. makes a 0700 private directory `<tmp>/dre-<8 hex>` and a 32-byte key;
//   3. spawns `devryan-edge serve --listen <ip>:<port> --hold --upstream-dir
//      <dir> --secrets-fd 3` in its own process group (terminal signals reach
//      the server, which stops the edge itself), writes `{"key":"<base64>"}`
//      on the pipe at descriptor 3 and closes it. Its environment is the
//      server's without the launch secrets (it reads none of them);
//   4. reads the edge's ready line for the bound port (port 0 works);
//   5. starts the entry with `edge: { dir, key, publicHost, publicPort,
//      listenHost, ready, assertOpen }`; `ready(server)`, called once the server listens,
//      gives its listener the edge's socket buffers (tuneEdgeUpstream) and
//      writes `go`, which opens the edge. Until the edge answers `open` it
//      resets every connection, so `ready` returns a promise that resolves
//      once it is open and rejects with why it is not, for an entry that
//      announces itself, and the start waits for it. `assertOpen()`
//      rejects once the edge has exited: an entry asks it last, before it
//      says ready, and when another step of its start failed;
//   6. on stop (the handle's `stop`), stops the server first, then writes
//      `stop`, waits for the edge to exit and removes `c.sock` and the
//      directory by exact names.
// If the edge exits on its own, the server records `edge_exited` (the
// handle's `recordEdgeExited`, the diagnostic journal) and stops. If the
// server's process dies, the edge's control pipe reaches its end and the edge
// exits. The key is never in an environment, a file, a log or argv.
// With `shell` (Electron), the shell channel (./shell-channel.js, design 35
// §1.5) listens on `<dir>/s.sock` before the edge starts; the edge gets
// `--shell`, connects and proves the key before it reports ready, and the
// browser CDP discovery token rides on the key pipe. The handle carries the
// channel as `shell`.
import { execFileSync, spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { lookup } from 'node:dns/promises';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { edgeEligibility, locateEdgeBinary, tuneEdgeUpstream } from './native-edge.js';
import { SHELL_SOCKET, listenShellChannel } from './shell-channel.js';
import { isPackagedDesktopEnv } from '../opencode/login-shell-env-filter.js';
import { withoutLaunchSecrets } from '@devryan/shared-runtime/lib/launch-secret-names.js';

const DEFAULT_PORT = 3000;
// macOS refuses Unix socket paths of 104 bytes or more.
const MAX_SOCKET_PATH = 103;
const READY_TIMEOUT_MS = 10_000;
const OPEN_TIMEOUT_MS = 10_000;
const STOP_TIMEOUT_MS = 15_000;
const STDERR_KEPT = 4096;

const fail = (code, message = code, extra = {}) => Object.assign(new Error(message), { code, ...extra });

/** The public host and port the edge listens on, resolved as the server entries resolve them. */
export function resolveEdgeListen(options = {}, env = process.env) {
  const host = typeof options.host === 'string' && options.host.length > 0 ? options.host
    : typeof env.DEVRYAN_HOST === 'string' && env.DEVRYAN_HOST.trim().length > 0 ? env.DEVRYAN_HOST.trim() : '127.0.0.1';
  const port = Number.isFinite(options.port) && options.port >= 0 ? Math.trunc(options.port) : DEFAULT_PORT;
  if (port > 65535) throw new TypeError('Invalid port');
  return { host, port };
}

/** The IP address `host` names (the edge binds addresses, not names). */
async function listenAddress(host) {
  if (net.isIP(host)) return host;
  if (host === 'localhost') return '127.0.0.1';
  return (await lookup(host)).address;
}

const formatListen = (address, port) => (net.isIPv6(address) ? `[${address}]:${port}` : `${address}:${port}`);

// Who created a private directory: `{"pid":N,"startMs":N}`, the creating
// process and the time it started (milliseconds since the epoch). The edge
// writes the same file when it creates one (serve --spawn).
export const EDGE_OWNER_FILE = 'owner';
const EDGE_DIRECTORY_NAME = /^dre-[0-9a-f]{8}$/;
// c.sock: the server's request socket; e.sock: the edge's admission gate (admission.js); s.sock: the shell channel; k.sock: the relay between the app and a server it does not host (shell-link.js).
const EDGE_DIRECTORY_FILES = ['c.sock', 'e.sock', 'k.sock', SHELL_SOCKET, EDGE_OWNER_FILE];
// A process started within this much of the recorded time is the recorded one (ps reports whole seconds).
const START_TOLERANCE_MS = 2000;

/** A 0700 private directory short enough for its sockets: under the OS temp dir, else /tmp. */
export function createEdgeDirectory({ tmpdir = os.tmpdir(), pid = process.pid, startMs = Math.round(Date.now() - process.uptime() * 1000) } = {}) {
  const name = `dre-${randomBytes(4).toString('hex')}`;
  const parent = path.join(tmpdir, name, 'c.sock').length <= MAX_SOCKET_PATH ? tmpdir : '/tmp';
  const dir = path.join(parent, name);
  fs.mkdirSync(dir, { mode: 0o700 });
  fs.writeFileSync(path.join(dir, EDGE_OWNER_FILE), `${JSON.stringify({ pid, startMs })}\n`, { mode: 0o600, flag: 'wx' });
  return dir;
}

/** Removes the private directory by exact names. */
export function removeEdgeDirectory(dir) {
  for (const name of EDGE_DIRECTORY_FILES) { try { fs.unlinkSync(path.join(dir, name)); } catch { /* not there */ } }
  try { fs.rmdirSync(dir); } catch { /* not there, or holds something else */ }
}

const processAlive = (pid) => { try { process.kill(pid, 0); return true; } catch (error) { return error.code === 'EPERM'; } };
/** When `pid` started (milliseconds since the epoch), from ps; null when ps cannot say. */
function processStartMs(pid) {
  try {
    const started = Date.parse(execFileSync('/bin/ps', ['-o', 'lstart=', '-p', String(pid)], { encoding: 'utf8', timeout: 5000, env: withoutLaunchSecrets(process.env) }).trim());
    return Number.isFinite(started) ? started : null;
  } catch { return null; }
}

/**
 * Removes the private directories a killed server or edge left: a `dre-`
 * directory of this user, no symbolic link, under `parents`, whose owner file
 * names a process that is gone or a pid now held by a process that started
 * at another time. Only the directory's own files are removed, by exact
 * names; a directory holding anything else, or without an owner file, is
 * left. Returns the directories removed.
 */
export function sweepStaleEdgeDirectories({ parents = [os.tmpdir(), '/tmp'], alive = processAlive, startOf = processStartMs } = {}) {
  const removed = [];
  const uid = typeof process.getuid === 'function' ? process.getuid() : null;
  const seen = new Set();
  for (const parent of parents) {
    let real;
    try { real = fs.realpathSync(parent); } catch { continue; }
    if (seen.has(real)) continue;
    seen.add(real);
    let names;
    try { names = fs.readdirSync(real); } catch { continue; }
    for (const name of names) {
      if (!EDGE_DIRECTORY_NAME.test(name)) continue;
      const dir = path.join(real, name);
      let owner;
      try {
        const stat = fs.lstatSync(dir);
        if (!stat.isDirectory() || (uid !== null && stat.uid !== uid)) continue;
        const file = path.join(dir, EDGE_OWNER_FILE);
        if (!fs.lstatSync(file).isFile()) continue;
        owner = JSON.parse(fs.readFileSync(file, 'utf8'));
      } catch { continue; }
      if (!Number.isSafeInteger(owner?.pid) || owner.pid <= 1 || !Number.isFinite(owner.startMs)) continue;
      if (alive(owner.pid)) {
        const started = startOf(owner.pid);
        if (started === null || Math.abs(started - owner.startMs) <= START_TOLERANCE_MS) continue;
      }
      removeEdgeDirectory(dir);
      if (!fs.existsSync(dir)) removed.push(dir);
    }
  }
  return removed;
}

const exitOf = (child) => new Promise((resolve) => {
  if (child.exitCode !== null || child.signalCode !== null) resolve({ code: child.exitCode, signal: child.signalCode });
  else child.once('exit', (code, signal) => resolve({ code, signal }));
});

/**
 * Spawns the edge held on `listen` and resolves once it is bound:
 * `{ child, port, listen, exited, go(), stop() }`. Rejects with the edge's
 * refusal (`EADDRINUSE` when the port is taken). `go(profile)` resolves once
 * the edge forwards connections; it rejects with `edge_open_refused`,
 * `edge_exited` or `edge_open_timeout`.
 */
export async function spawnHeldEdge({ binary, listen, dir, key, shell = false, secrets = {}, env = process.env, spawnProcess = spawn, openTimeoutMs = OPEN_TIMEOUT_MS }) {
  const child = spawnProcess(binary, ['serve', '--listen', listen, '--hold', '--upstream-dir', dir, '--secrets-fd', '3', ...(shell ? ['--shell'] : [])], {
    stdio: ['pipe', 'pipe', 'pipe', 'pipe'], env: withoutLaunchSecrets(env), detached: true,
  });
  let stderr = '';
  let ready = false;
  child.stderr.setEncoding('utf8');
  child.stderr.on('data', (chunk) => {
    if (ready) process.stderr.write(chunk);
    else if (stderr.length < STDERR_KEPT) stderr += chunk.slice(0, STDERR_KEPT - stderr.length);
  });
  // A write after the edge has gone must not take the server down.
  child.stdin.on('error', () => {});
  child.stdio[3].on('error', () => {});
  child.stdio[3].end(`${JSON.stringify({ ...secrets, key: key.toString('base64') })}\n`);
  const exited = exitOf(child);
  const line = await new Promise((resolve, reject) => {
    let buffered = '';
    const timer = setTimeout(() => finish(fail('edge_ready_timeout', 'devryan-edge did not report ready')), READY_TIMEOUT_MS);
    const onData = (chunk) => {
      buffered += chunk;
      const end = buffered.indexOf('\n');
      if (end >= 0) finish(null, buffered.slice(0, end));
    };
    const onExit = ({ code, signal }) => {
      const detail = stderr.trim().replace(/^devryan-edge: /, '');
      finish(fail(/Address already in use|EADDRINUSE|os error 48|os error 98/.test(detail) ? 'EADDRINUSE' : 'edge_start_refused',
        `devryan-edge could not start (${signal ?? `exit ${code}`})${detail ? `: ${detail}` : ''}`));
    };
    function finish(error, value) {
      clearTimeout(timer);
      child.stdout.off('data', onData);
      if (error) { try { child.kill('SIGKILL'); } catch { /* gone */ } reject(error); } else resolve(value);
    }
    child.stdout.setEncoding('utf8');
    child.stdout.on('data', onData);
    void exited.then(onExit);
  });
  let event;
  try { event = JSON.parse(line); } catch { event = null; }
  const port = Number(/:(\d+)$/.exec(event?.listen ?? '')?.[1]);
  if (event?.event !== 'ready' || !Number.isInteger(port) || port <= 0) {
    try { child.kill('SIGKILL'); } catch { /* gone */ }
    throw fail('edge_ready_invalid', 'devryan-edge reported an unreadable ready line');
  }
  ready = true;
  // The edge's answer to `go`. Other lines (`stopped`, `connections-still-open`) are not needed here.
  let answer;
  const answered = new Promise((resolve) => { answer = resolve; });
  let pending = '';
  child.stdout.on('data', (chunk) => {
    const lines = (pending + chunk).split('\n');
    pending = lines.pop();
    for (const text of lines) {
      let report;
      try { report = JSON.parse(text); } catch { continue; }
      if (report?.event === 'open' || report?.event === 'open-refused') answer(report);
    }
  });
  for (const stream of [child.stdout, child.stderr, child.stdin]) stream.unref?.();
  child.unref();
  let stopping = null;
  return {
    child, port, listen: event.listen, exited,
    // `go recovery` opens the edge with the recovery entry's front layers; `go` with the main entry's.
    go: async (profile) => {
      child.stdin.write(profile === 'recovery' ? 'go recovery\n' : 'go\n');
      let timer;
      const silent = new Promise((_, reject) => { timer = setTimeout(() => reject(fail('edge_open_timeout', 'devryan-edge did not report that it is open')), openTimeoutMs); });
      const gone = exited.then(({ code, signal }) => { throw fail('edge_exited', `devryan-edge exited before it opened (${signal ?? `exit ${code}`})`, { exit: { code, signal } }); });
      try {
        const report = await Promise.race([answered, gone, silent]);
        if (report.event !== 'open') throw fail('edge_open_refused', `devryan-edge refused to open: ${report.reason}`);
      } finally { clearTimeout(timer); }
    },
    stop: () => {
      stopping ??= (async () => {
        try { child.stdin.end('stop\n'); } catch { /* gone */ }
        const timer = setTimeout(() => { try { child.kill('SIGKILL'); } catch { /* gone */ } }, STOP_TIMEOUT_MS);
        try { return await exited; } finally { clearTimeout(timer); }
      })();
      return stopping;
    },
  };
}

/**
 * Starts the server with `start(options)` (an entry's `startWebUiServer`)
 * behind its own held edge and returns the server's handle, whose `stop`
 * also stops the edge.
 */
export async function startBehindEdge(start, options = {}, { env = process.env, locate = locateEdgeBinary, eligibility = edgeEligibility,
  spawnEdge = spawnHeldEdge, tune = tuneEdgeUpstream, log = console, shell = null } = {}) {
  if (options.edge) throw fail('edge_already_given', 'the server starts its own edge; options.edge is set by it');
  const checked = eligibility(locate());
  // The installed app cannot build the edge; only a source checkout can. The app shows the code beside the message.
  if (!checked.ok) throw fail(checked.code, isPackagedDesktopEnv(env)
    ? 'The DevRyan app is damaged: a required part is missing or was changed. Reinstall DevRyan from the latest DMG. Your existing data has not been reset.'
    : `${checked.code}: devryan-edge is missing or not this build's (run node scripts/ensure-edge-native.mjs)`);
  const { host, port } = resolveEdgeListen(options, env);
  const address = await listenAddress(host);
  const swept = sweepStaleEdgeDirectories();
  if (swept.length) log.warn?.(`[edge] removed ${swept.length} private director${swept.length === 1 ? 'y' : 'ies'} a killed server or edge left`);
  const dir = createEdgeDirectory();
  const key = randomBytes(32);
  let edge;
  let channel = null;
  try {
    if (shell) {
      if (typeof shell.browserCdpDiscoveryToken !== 'string' && shell.browserCdpDiscoveryToken != null) throw fail('shell_token_invalid', 'the browser CDP discovery token must be a string');
      channel = await listenShellChannel({ dir, key, handlers: shell.handlers, notifications: shell.notifications, log });
    }
    edge = await spawnEdge({ binary: checked.binary, listen: formatListen(address, port), dir, key, env, shell: Boolean(channel),
      secrets: channel && shell.browserCdpDiscoveryToken ? { browserCdpDiscoveryToken: shell.browserCdpDiscoveryToken } : {} });
    // The edge proved the key before its ready line; this end may read that a moment later.
    if (channel) await channel.waitForPeer();
  } catch (error) {
    if (edge) await edge.stop();
    await channel?.close();
    removeEdgeDirectory(dir);
    throw error;
  }
  const publicHost = address === '0.0.0.0' || address === '::' ? '127.0.0.1' : address;
  let handle = null;
  let started = false;
  let stopping = false;
  let gone = null;
  // The entry's `ready` call: settles with whether the edge opened.
  let opening = null;
  // The server's own stop, kept before the handle's `stop` is wrapped.
  const server = { stop: null };
  const stopEdge = async () => {
    stopping = true;
    try { await edge.stop(); } finally { await channel?.close(); removeEdgeDirectory(dir); }
  };
  void edge.exited.then(async ({ code, signal }) => {
    if (stopping) return;
    stopping = true;
    const detail = { code, signal };
    gone = detail;
    await channel?.close();
    removeEdgeDirectory(dir);
    log.error?.(`[edge] devryan-edge exited (${signal ?? `exit ${code}`}); stopping the server`);
    // During the start, the start itself stops the server (below).
    if (!started) return;
    try { handle.recordEdgeExited?.(detail); } catch { /* the journal is best effort here */ }
    try { await server.stop({ exitProcess: options.exitOnShutdown === true }); } catch (error) { log.warn?.('[edge] server stop after the edge exited failed:', error); }
  });
  const assertNotGone = () => {
    if (gone) throw fail('edge_exited', `devryan-edge exited while the server started (${gone.signal ?? `exit ${gone.code}`})`, { exit: gone });
  };
  const assertOpen = async () => {
    // An edge that has died is known only once the event loop has read its exit. Whichever phase
    // this is called in, the second of two immediates comes after one whole poll phase.
    for (let turn = 0; turn < 2; turn += 1) await new Promise((resolve) => { setImmediate(resolve); });
    assertNotGone();
  };
  const ready = (listening, profile) => {
    if (listening) tune(listening, { binary: checked.binary, log });
    opening = edge.go(profile);
    // The recovery entry does not wait for it; the start does, below.
    opening.catch(() => {});
    return opening;
  };
  try {
    handle = await start({ ...options, edge: { dir, key, publicHost, publicPort: edge.port, listenHost: host, ready, assertOpen } });
  } catch (error) {
    // The entry released its own half-started server (the main one: web-host-lifecycle.js).
    await stopEdge();
    throw error;
  }
  const serverStop = handle.stop;
  server.stop = serverStop;
  try {
    // Until the edge says it is open, a client told "ready" would be reset.
    await opening;
    // No event runs between the main entry's own last `assertOpen` and here, where a refused stop could no longer be retried.
    assertNotGone();
  } catch (error) {
    // Only an entry that did not wait for `ready` gets here (the recovery one): nothing can reach its server.
    if (gone) { try { handle.recordEdgeExited?.(gone); } catch { /* best effort */ } }
    try { await serverStop({ exitProcess: false }); } catch (stopError) { log.warn?.('[edge] server stop after the edge did not open failed:', stopError); }
    await stopEdge();
    throw error;
  }
  started = true;
  handle.stop = async (...args) => {
    try { return await serverStop(...args); } finally { await stopEdge(); }
  };
  handle.edgePid = edge.child.pid;
  if (channel) handle.shell = channel;
  return handle;
}
