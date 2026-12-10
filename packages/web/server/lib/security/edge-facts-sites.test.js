// Behind the Rust edge the request socket is the edge's private Unix socket:
// its address, port, TLS state and server say nothing about the client. Every
// server source reads those facts through ./edge-facts.js instead. This scan is
// the rule (oxlint 1.89 has no `no-restricted-syntax`); a file that reads the
// request socket for its own private listener is named below with the reason.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const SERVER = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const ALLOWED = new Map([
  ['lib/security/edge-facts.js', 'the accessors themselves, for a server not behind the edge'],
  ['lib/opencode/openai-oauth-bridge.js', 'its own loopback callback listener, which the edge never fronts'],
]);
// `req.ip`/`req.ips` (Express reads the socket when no X-Forwarded-For is sent),
// and the request socket's address, port, TLS state or server.
const SOCKET_FACT = /\b(?:req|request)\??\.(?:ips?\b|(?:socket|connection)\??\.(?:remoteAddress|remotePort|remoteFamily|localAddress|localPort|encrypted|server|address\s*\())/;

const sources = (directory) => fs.readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
  const full = path.join(directory, entry.name);
  if (entry.isDirectory()) return entry.name === 'node_modules' ? [] : sources(full);
  return /\.(?:js|mjs|ts)$/.test(entry.name) && !/\.test\.(?:js|mjs|ts)$/.test(entry.name) ? [full] : [];
});

describe('socket facts behind the edge', () => {
  it('are read only through edge-facts.js', () => {
    const found = [];
    for (const file of sources(SERVER)) {
      const relative = path.relative(SERVER, file).split(path.sep).join('/');
      if (ALLOWED.has(relative)) continue;
      fs.readFileSync(file, 'utf8').split('\n').forEach((line, index) => {
        if (SOCKET_FACT.test(line) && !/^\s*(?:\/\/|\*)/.test(line)) found.push(`${relative}:${index + 1}: ${line.trim()}`);
      });
    }
    expect(found).toEqual([]);
  });

  it('catches each form it names', () => {
    for (const line of ['req.ip', 'req.ips', 'req.socket.remoteAddress', 'req?.socket?.localPort', 'req.connection?.remoteAddress', 'request.socket.encrypted', 'req.socket?.server?.address?.()']) {
      expect(SOCKET_FACT.test(line), line).toBe(true);
    }
    for (const line of ['peerAddress(req)', 'req.ipAddressOf', 'req.headers.host', 'socket.remoteAddress']) {
      expect(SOCKET_FACT.test(line), line).toBe(false);
    }
  });
});
