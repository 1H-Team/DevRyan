// Behind the Rust edge the request socket is the edge's private Unix socket:
// its address, port, TLS state and server say nothing about the client. Every
// source of the server, its command line and Electron's main process reads
// those facts through ./edge-facts.js instead. This scan is the rule (oxlint
// 1.89 has no `no-restricted-syntax`); a file that reads a socket of its own
// private listener is named below with the reason.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const REPOSITORY = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../../../..');
// The server, its command line and Electron's main process: every source that can serve behind the edge.
const ROOTS = ['packages/web/server', 'packages/web/bin', 'packages/electron'];
// Generated or vendored trees, not sources.
const SKIPPED = new Set(['node_modules', 'dist', 'dist-bundle', 'out', 'build', 'resources']);
const ALLOWED = new Map([
  ['packages/web/server/lib/security/edge-facts.js', 'the accessors themselves, for a server not behind the edge'],
  ['packages/web/server/lib/opencode/openai-oauth-bridge.js', 'its own loopback callback listener, which the edge never fronts'],
  ['packages/electron/main.mjs', 'a UDP socket it connects to learn the LAN address, not a request socket'],
]);
// `req.ip`/`req.ips` (Express reads the socket when no X-Forwarded-For is sent),
// and a socket's address, port, TLS state or server under any receiver
// (`req.socket`, `res.socket`, an upgrade listener's `socket`, `ws._socket`),
// read directly or destructured.
const FACT = String.raw`(?:remoteAddress|remotePort|remoteFamily|localAddress|localPort|encrypted)`;
const SOCKET_FACT = new RegExp([
  String.raw`\b(?:req|request)\??\.ips?\b`,
  String.raw`\b(?:socket|connection|_socket)\??\.(?:${FACT}\b|server\b|address\s*\()`,
  String.raw`\{[^}]*\b${FACT}\b[^}]*\}\s*=\s*[A-Za-z_$][\w$.?]*\b(?:socket|connection|_socket)\b`,
].join('|'));

const sources = (directory) => fs.readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
  const full = path.join(directory, entry.name);
  if (entry.isDirectory()) return SKIPPED.has(entry.name) ? [] : sources(full);
  return /\.(?:js|mjs|cjs|ts)$/.test(entry.name) && !/\.test\.(?:js|mjs|cjs|ts)$/.test(entry.name) ? [full] : [];
});

describe('socket facts behind the edge', () => {
  it('are read only through edge-facts.js', () => {
    const found = [];
    const files = ROOTS.flatMap((root) => sources(path.join(REPOSITORY, root)));
    expect(files.length).toBeGreaterThan(100);
    for (const file of files) {
      const relative = path.relative(REPOSITORY, file).split(path.sep).join('/');
      if (ALLOWED.has(relative)) continue;
      fs.readFileSync(file, 'utf8').split('\n').forEach((line, index) => {
        if (SOCKET_FACT.test(line) && !/^\s*(?:\/\/|\/?\*)/.test(line)) found.push(`${relative}:${index + 1}: ${line.trim()}`);
      });
    }
    expect(found).toEqual([]);
  });

  it('catches each form it names', () => {
    for (const line of ['req.ip', 'req.ips', 'req.socket.remoteAddress', 'req?.socket?.localPort', 'req.connection?.remoteAddress', 'request.socket.encrypted', 'req.socket?.server?.address?.()',
      'socket.remoteAddress', 'res.socket.remoteAddress', 'ws._socket.remotePort', 'socket?.address()', 'const { remoteAddress, remotePort } = req.socket;', 'const { encrypted } = res.socket']) {
      expect(SOCKET_FACT.test(line), line).toBe(true);
    }
    for (const line of ['peerAddress(req)', 'req.ipAddressOf', 'req.headers.host', 'forward.localPort', 'server.address()', 'const { localPort } = forward']) {
      expect(SOCKET_FACT.test(line), line).toBe(false);
    }
  });
});
