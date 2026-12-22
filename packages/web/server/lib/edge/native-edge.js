// Where the server finds devryan-edge (packages/native/crates/edge) and the
// checks before it starts it (./DOCUMENTATION.md). The binary and its
// provenance live beside this module, in ./native/: `node
// scripts/ensure-edge-native.mjs` writes both in a checkout, and the packaged
// app carries them under app.asar.unpacked, where the signing step rewrites
// the provenance's size and SHA-256 after signing. There is no other edge and
// no fallback: a missing or altered binary refuses the start.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { withoutLaunchSecrets } from '@devryan/shared-runtime/lib/launch-secret-names.js';

export const EDGE_BINARY_NAME = 'devryan-edge';
/** The build identity's prefix: `edge+<source digest>`. */
export const EDGE_BUILD_PREFIX = 'edge+';

// Packaged apps load this module from app.asar; the binary is one of the
// unpacked files beside it.
const besideModule = (relative) => {
  const file = fileURLToPath(new URL(relative, import.meta.url));
  const unpacked = file.replace(`${path.sep}app.asar${path.sep}`, `${path.sep}app.asar.unpacked${path.sep}`);
  return unpacked !== file && existsSync(unpacked) ? unpacked : file;
};

/** The binary the server starts: `lib/edge/native/devryan-edge` beside this module. */
export const locateEdgeBinary = () => besideModule(`./native/${EDGE_BINARY_NAME}`);

const refuse = (code) => ({ ok: false, code });

/**
 * The checks before each start: a supported platform, an executable file, a
 * schema-1 provenance with an `edge+` build, and the binary's size and
 * SHA-256 equal to it. `{ ok: true, binary, build }` or `{ ok: false, code }`.
 */
export function edgeEligibility(binary = locateEdgeBinary(), { platform = process.platform } = {}) {
  if (platform !== 'darwin' && platform !== 'linux') return refuse('edge_native_platform');
  let stat;
  try { stat = statSync(binary); } catch { return refuse('edge_native_missing'); }
  if (!stat.isFile() || (stat.mode & 0o111) === 0) return refuse('edge_native_missing');
  let provenance;
  try { provenance = JSON.parse(readFileSync(`${binary}.json`, 'utf8')); } catch { return refuse('edge_native_provenance'); }
  if (provenance?.schemaVersion !== 1 || provenance.binary !== EDGE_BINARY_NAME || typeof provenance.sha256 !== 'string'
    || !Number.isSafeInteger(provenance.bytes) || typeof provenance.build !== 'string' || !provenance.build.startsWith(EDGE_BUILD_PREFIX)) {
    return refuse('edge_native_provenance');
  }
  let bytes;
  try { bytes = readFileSync(binary); } catch { return refuse('edge_native_missing'); }
  if (bytes.length !== provenance.bytes || createHash('sha256').update(bytes).digest('hex') !== provenance.sha256) return refuse('edge_native_hash');
  return { ok: true, binary, build: provenance.build, target: provenance.target };
}

/**
 * Gives the server's listening private socket the kernel buffers the edge
 * asks for (`devryan-edge tune-upstream`, sys::UPSTREAM_SOCKET_BUFFER): every
 * connection it accepts takes them. Without it macOS gives each connection an
 * 8 KiB send buffer, and a large response leaves Node 8 KiB at a time. Node
 * has no call for a socket's buffers, so the edge binary sets them on the
 * listening descriptor, shared for that one call. Performance only: a refusal
 * is logged and the server keeps the default buffers. `{ ok, sndbuf, rcvbuf }`
 * or `{ ok: false, code }`.
 */
export function tuneEdgeUpstream(server, { binary, spawn = spawnSync, log = console } = {}) {
  // net.Server keeps its listening descriptor on its handle; Node has no public accessor.
  const fd = server?._handle?.fd;
  const refused = (code) => { log.warn?.(`[edge] the private socket keeps its default buffers (${code})`); return refuse(code); };
  if (!Number.isInteger(fd) || fd < 0) return refused('edge_upstream_fd_unknown');
  if (typeof binary !== 'string' || binary === '') return refused('edge_native_missing');
  const result = spawn(binary, ['tune-upstream', '--fd', '3'], { stdio: ['ignore', 'pipe', 'pipe', fd], encoding: 'utf8', timeout: 10_000, env: withoutLaunchSecrets(process.env) });
  if (result.error || result.status !== 0) return refused(result.error?.code ? `edge_upstream_tune_${result.error.code}` : 'edge_upstream_tune_refused');
  let tuned;
  try { tuned = JSON.parse(String(result.stdout).trim()); } catch { return refused('edge_upstream_tune_output'); }
  if (tuned?.event !== 'tuned' || !Number.isInteger(tuned.sndbuf) || !Number.isInteger(tuned.rcvbuf)) return refused('edge_upstream_tune_output');
  return { ok: true, sndbuf: tuned.sndbuf, rcvbuf: tuned.rcvbuf };
}
