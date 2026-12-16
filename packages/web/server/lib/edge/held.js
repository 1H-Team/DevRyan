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
//      on the pipe at descriptor 3 and closes it;
//   4. reads the edge's ready line for the bound port (port 0 works);
//   5. starts the entry with `edge: { dir, key, publicHost, publicPort,
//      listenHost, ready }`; `ready(server)`, called once the server listens,
//      gives its listener the edge's socket buffers (tuneEdgeUpstream) and
//      writes `go`, which opens the edge;
//   6. on stop (the handle's `stop`), stops the server first, then writes
//      `stop`, waits for the edge to exit and removes `c.sock` and the
//      directory by exact names.
// If the edge exits on its own, the server records `edge_exited` (the
// handle's `recordEdgeExited`, the diagnostic journal) and stops. If the
// server's process dies, the edge's control pipe reaches its end and the edge
// exits. The key is never in an environment, a file, a log or argv.
import { spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { lookup } from 'node:dns/promises';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { edgeEligibility, locateEdgeBinary, tuneEdgeUpstream } from './native-edge.js';

const DEFAULT_PORT = 3000;
// macOS refuses Unix socket paths of 104 bytes or more.
const MAX_SOCKET_PATH = 103;
const READY_TIMEOUT_MS = 10_000;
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

/** A 0700 private directory short enough for its sockets: under the OS temp dir, else /tmp. */
export function createEdgeDirectory({ tmpdir = os.tmpdir() } = {}) {
  const name = `dre-${randomBytes(4).toString('hex')}`;
  const parent = path.join(tmpdir, name, 'c.sock').length <= MAX_SOCKET_PATH ? tmpdir : '/tmp';
  const dir = path.join(parent, name);
  fs.mkdirSync(dir, { mode: 0o700 });
  return dir;
}

/** Removes the private directory by exact names. */
export function removeEdgeDirectory(dir) {
  for (const name of ['c.sock', 'k.sock']) { try { fs.unlinkSync(path.join(dir, name)); } catch { /* not there */ } }
  try { fs.rmdirSync(dir); } catch { /* not there */ }
}

const exitOf = (child) => new Promise((resolve) => {
  if (child.exitCode !== null || child.signalCode !== null) resolve({ code: child.exitCode, signal: child.signalCode });
  else child.once('exit', (code, signal) => resolve({ code, signal }));
});

/**
 * Spawns the edge held on `listen` and resolves once it is bound:
 * `{ child, port, listen, exited, go(), stop() }`. Rejects with the edge's
 * refusal (`EADDRINUSE` when the port is taken).
 */
export async function spawnHeldEdge({ binary, listen, dir, key, env = process.env, spawnProcess = spawn }) {
  const child = spawnProcess(binary, ['serve', '--listen', listen, '--hold', '--upstream-dir', dir, '--secrets-fd', '3'], {
    stdio: ['pipe', 'pipe', 'pipe', 'pipe'], env, detached: true,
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
  child.stdio[3].end(`${JSON.stringify({ key: key.toString('base64') })}\n`);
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
  // Later lines (`stopped`, `connections-still-open`) are not needed here.
  child.stdout.resume();
  for (const stream of [child.stdout, child.stderr, child.stdin]) stream.unref?.();
  child.unref();
  let stopping = null;
  return {
    child, port, listen: event.listen, exited,
    go: () => { child.stdin.write('go\n'); },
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
  spawnEdge = spawnHeldEdge, tune = tuneEdgeUpstream, log = console } = {}) {
  if (options.edge) throw fail('edge_already_given', 'the server starts its own edge; options.edge is set by it');
  const checked = eligibility(locate());
  if (!checked.ok) throw fail(checked.code, `${checked.code}: devryan-edge is missing or not this build's (run node scripts/ensure-edge-native.mjs)`);
  const { host, port } = resolveEdgeListen(options, env);
  const address = await listenAddress(host);
  const dir = createEdgeDirectory();
  const key = randomBytes(32);
  let edge;
  try {
    edge = await spawnEdge({ binary: checked.binary, listen: formatListen(address, port), dir, key, env });
  } catch (error) {
    removeEdgeDirectory(dir);
    throw error;
  }
  const publicHost = address === '0.0.0.0' || address === '::' ? '127.0.0.1' : address;
  let handle = null;
  let stopping = false;
  let gone = null;
  // The server's own stop, kept before the handle's `stop` is wrapped.
  const server = { stop: null };
  const stopEdge = async () => {
    stopping = true;
    try { await edge.stop(); } finally { removeEdgeDirectory(dir); }
  };
  void edge.exited.then(async ({ code, signal }) => {
    if (stopping) return;
    stopping = true;
    removeEdgeDirectory(dir);
    const detail = { code, signal };
    gone = detail;
    log.error?.(`[edge] devryan-edge exited (${signal ?? `exit ${code}`}); stopping the server`);
    if (!handle) return;
    try { handle.recordEdgeExited?.(detail); } catch { /* the journal is best effort here */ }
    try { await server.stop({ exitProcess: options.exitOnShutdown === true }); } catch (error) { log.warn?.('[edge] server stop after the edge exited failed:', error); }
  });
  try {
    handle = await start({ ...options, edge: { dir, key, publicHost, publicPort: edge.port, listenHost: host, ready: (listening) => { if (listening) tune(listening, { binary: checked.binary, log }); edge.go(); } } });
  } catch (error) {
    await stopEdge();
    throw error;
  }
  const serverStop = handle.stop;
  server.stop = serverStop;
  if (gone) {
    // The edge died while the server was starting: nothing can reach this server.
    try { handle.recordEdgeExited?.(gone); } catch { /* best effort */ }
    await serverStop({ exitProcess: false }).catch(() => {});
    throw fail('edge_exited', `devryan-edge exited while the server started (${gone.signal ?? `exit ${gone.code}`})`);
  }
  handle.stop = async (...args) => {
    try { return await serverStop(...args); } finally { await stopEdge(); }
  };
  handle.edgePid = edge.child.pid;
  return handle;
}
