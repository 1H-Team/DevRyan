// The server's side of being started behind the Rust edge
// (packages/native/crates/edge; ./DOCUMENTATION.md). The edge owns the public
// socket; the server listens on `<dir>/c.sock` with createEdgeServer and treats
// the edge's public address as its own.
//
// Under `devryan-edge serve --spawn` the server is the edge's child: the edge
// sets DEVRYAN_EDGE_DIR, DEVRYAN_EDGE_PUBLIC_HOST, DEVRYAN_EDGE_PUBLIC_PORT and
// DEVRYAN_EDGE_LISTEN_HOST, writes one JSON line with the MAC key and the UI
// password on descriptor 3, and waits for one ready line on descriptor 4. With
// `--shell` (an app owns the edge) it also sets DEVRYAN_EDGE_SHELL=1 and adds
// the app's browser CDP discovery token to the line on descriptor 3. Under
// Electron the main process holds the key itself and passes `edge` directly.
import fs from 'node:fs';
import path from 'node:path';
import { createEdgeAdmission } from './admission.js';
import { edgeEligibility, locateEdgeBinary, tuneEdgeUpstream } from './native-edge.js';

export const EDGE_SECRETS_FD = 3;
export const EDGE_READY_FD = 4;
/** What the edge sets for its child; readEdgeChild removes them from the environment it read. */
export const EDGE_CHILD_VARIABLES = Object.freeze(['DEVRYAN_EDGE_DIR', 'DEVRYAN_EDGE_PUBLIC_HOST', 'DEVRYAN_EDGE_PUBLIC_PORT', 'DEVRYAN_EDGE_LISTEN_HOST', 'DEVRYAN_EDGE_SHELL']);
const SECRETS_LIMIT = 64 * 1024;

/** tuneEdgeUpstream with this checkout's or app's devryan-edge, checked as a start checks it. */
const tuneWithThisBuild = (server) => {
  const checked = edgeEligibility(locateEdgeBinary());
  if (!checked.ok) { console.warn(`[edge] the private socket keeps its default buffers (${checked.code})`); return; }
  tuneEdgeUpstream(server, { binary: checked.binary });
};

/** Resolves once the edge forwards connections; rejects as the held start does (held.js). */
const awaitEdgeOpen = async (edge) => {
  const admission = createEdgeAdmission(edge);
  try { await admission.awaitOpen(); } catch (error) {
    throw error?.code === 'edge_gate_unavailable' ? fail('edge_exited') : error;
  } finally { await admission.dispose(); }
};

const fail = (code) => Object.assign(new Error(code), { code });
const isPort = (value) => Number.isInteger(value) && value > 0 && value <= 65535;

/**
 * Checks an `edge` start option: the private directory (an existing directory,
 * no symbolic link, owned by this user, no group or other permission bits), the 32-byte key, the
 * public host and port the edge listens on, and the host it was asked to
 * listen on (`127.0.0.1`, `0.0.0.0`, …), which the exposure policy reads.
 */
export function validateEdgeOptions(edge) {
  if (edge === undefined || edge === null) return null;
  if (typeof edge !== 'object') throw fail('edge_options_invalid');
  const { dir, key, publicHost, publicPort, listenHost, ready, assertOpen } = edge;
  if (typeof dir !== 'string' || !path.isAbsolute(dir)) throw fail('edge_dir_invalid');
  // The socket's own mode follows the umask: only its directory keeps other users out.
  let stat;
  try { stat = fs.lstatSync(dir); } catch { throw fail('edge_dir_invalid'); }
  const uid = typeof process.getuid === 'function' ? process.getuid() : null;
  if (!stat.isDirectory() || (stat.mode & 0o077) !== 0 || (uid !== null && stat.uid !== uid)) throw fail('edge_dir_insecure');
  if (!Buffer.isBuffer(key) || key.length !== 32) throw fail('edge_key_invalid');
  if (typeof publicHost !== 'string' || !publicHost || typeof listenHost !== 'string' || !listenHost) throw fail('edge_host_invalid');
  if (!isPort(publicPort)) throw fail('edge_port_invalid');
  if ([ready, assertOpen].some((call) => call !== undefined && typeof call !== 'function')) throw fail('edge_options_invalid');
  return Object.freeze({ dir, key, publicHost, publicPort, listenHost, ready, assertOpen });
}

/** The private socket the server listens on behind the edge. */
export const edgeRequestSocket = (edge) => path.join(edge.dir, 'c.sock');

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

/**
 * For a server process the edge started: the `edge` start option, the UI
 * password and, when an app owns the edge, `shell` with its discovery token
 * (null otherwise), read once from descriptor 3; null when no edge started it. The
 * `DEVRYAN_EDGE_*` variables are removed from `env` once read, so no process
 * this one starts inherits them. The secrets are never echoed: a malformed
 * line fails with a code only.
 */
export function readEdgeChild({ env = process.env, read = readDescriptor, writeReady = null, tuneListener = tuneWithThisBuild, awaitOpen = awaitEdgeOpen } = {}) {
  const dir = env.DEVRYAN_EDGE_DIR;
  if (typeof dir !== 'string' || dir === '') return null;
  const { DEVRYAN_EDGE_PUBLIC_HOST: publicHost, DEVRYAN_EDGE_PUBLIC_PORT: publicPort, DEVRYAN_EDGE_LISTEN_HOST: listenHost } = env;
  const hasShell = env.DEVRYAN_EDGE_SHELL === '1';
  // Read once, then gone: a terminal, OpenCode or a tool this server starts must not
  // take the edge-child path with this process's descriptors, nor learn the private socket.
  for (const name of EDGE_CHILD_VARIABLES) delete env[name];
  let secrets;
  try { secrets = JSON.parse(read(EDGE_SECRETS_FD)); } catch (error) {
    throw error?.code?.startsWith?.('edge_') ? error : fail('edge_secrets_malformed');
  }
  if (!secrets || typeof secrets !== 'object' || typeof secrets.key !== 'string') throw fail('edge_secrets_malformed');
  if (secrets.uiPassword !== undefined && secrets.uiPassword !== null && typeof secrets.uiPassword !== 'string') throw fail('edge_secrets_malformed');
  const token = secrets.browserCdpDiscoveryToken ?? null;
  if (token !== null && (typeof token !== 'string' || !hasShell)) throw fail('edge_secrets_malformed');
  let report = writeReady;
  const edge = validateEdgeOptions({
    dir,
    key: Buffer.from(secrets.key, 'base64'),
    publicHost,
    publicPort: Number(publicPort),
    listenHost,
    // The listening server gets the edge's socket buffers (native-edge.js), then the edge hears ready
    // and which entry's front layers to run (`profile`: 'recovery', or none for the main entry).
    // It opens a moment later: only then may anyone be told the server is ready.
    ready: (server, profile) => {
      if (server) tuneListener(server);
      report(profile);
      const opening = awaitOpen(edge);
      // The recovery entry does not wait for it.
      opening.catch(() => {});
      return opening;
    },
  });
  if (!report) {
    // Descriptor 4 came through exec, so it is not close-on-exec: moved to one that is before
    // anything is started, or a process the server starts before it reports ready would hold
    // the ready pipe open (libuv on Linux closes only close-on-exec descriptors).
    const fd = reopenCloseOnExec(EDGE_READY_FD);
    report = (profile) => reportEdgeReady({ fd, profile });
  }
  return { edge, uiPassword: typeof secrets.uiPassword === 'string' ? secrets.uiPassword : null,
    shell: hasShell ? { browserCdpDiscoveryToken: token ?? '' } : null };
}

/**
 * Reopens descriptor `fd` through `/proc/self/fd` or `/dev/fd` (Node opens
 * every file close-on-exec) and closes `fd`: the same file or pipe end, which
 * no process this one starts inherits. Returns the new descriptor, or `fd`
 * itself where neither path reopens it.
 */
export function reopenCloseOnExec(fd, { open = fs.openSync, close = fs.closeSync } = {}) {
  for (const at of [`/proc/self/fd/${fd}`, `/dev/fd/${fd}`]) {
    let moved;
    try { moved = open(at, fs.constants.O_WRONLY); } catch { continue; }
    try { close(fd); } catch { /* already closed */ }
    return moved;
  }
  return fd;
}

/**
 * Tells the edge the server listens: one line on descriptor 4, then closes it.
 * `profile` names the entry whose front layers the edge runs (`'recovery'`);
 * with none the edge runs the main entry's.
 */
export function reportEdgeReady({ fd = EDGE_READY_FD, profile } = {}) {
  if (profile !== undefined && profile !== 'recovery') throw fail('edge_profile_invalid');
  fs.writeSync(fd, profile ? `{"event":"ready","profile":"${profile}"}\n` : '{"event":"ready"}\n');
  fs.closeSync(fd);
}
