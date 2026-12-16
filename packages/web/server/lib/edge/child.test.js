import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { edgeRequestSocket, readEdgeChild, reportEdgeReady, validateEdgeOptions } from './child.js';

const KEY = Buffer.alloc(32, 1);
const env = {
  DEVRYAN_EDGE_DIR: '/tmp/dre-0123abcd',
  DEVRYAN_EDGE_PUBLIC_HOST: '0.0.0.0',
  DEVRYAN_EDGE_PUBLIC_PORT: '3000',
  DEVRYAN_EDGE_LISTEN_HOST: '0.0.0.0',
};

describe('edge child', () => {
  it('is null when no edge started the process, and reads nothing', () => {
    const read = vi.fn();
    expect(readEdgeChild({ env: {}, read })).toBeNull();
    expect(read).not.toHaveBeenCalled();
  });

  it('reads the key and the password from descriptor 3 once, and reports ready on 4', () => {
    const read = vi.fn(() => JSON.stringify({ key: KEY.toString('base64'), uiPassword: 'pw' }) + '\n');
    const writeReady = vi.fn();
    const child = readEdgeChild({ env: { ...env }, read, writeReady });
    expect(read).toHaveBeenCalledExactlyOnceWith(3);
    expect(child.uiPassword).toBe('pw');
    expect(child.edge).toMatchObject({ dir: env.DEVRYAN_EDGE_DIR, publicHost: '0.0.0.0', publicPort: 3000, listenHost: '0.0.0.0' });
    expect(child.edge.key.equals(KEY)).toBe(true);
    expect(edgeRequestSocket(child.edge)).toBe('/tmp/dre-0123abcd/c.sock');
    const tuneListener = vi.fn();
    const tuned = readEdgeChild({ env: { ...env }, read, writeReady, tuneListener });
    const server = {};
    tuned.edge.ready(server);
    expect(tuneListener).toHaveBeenCalledExactlyOnceWith(server);
    expect(writeReady).toHaveBeenCalledOnce();
    expect(readEdgeChild({ env: { ...env }, read: () => JSON.stringify({ key: KEY.toString('base64') }) }).uiPassword).toBeNull();
  });

  it('removes the edge variables from the environment it read, so no child inherits them', () => {
    const own = { ...env, PATH: '/usr/bin' };
    expect(readEdgeChild({ env: own, read: () => JSON.stringify({ key: KEY.toString('base64') }) }).edge.publicPort).toBe(3000);
    expect(own).toEqual({ PATH: '/usr/bin' });
    const failing = { ...env };
    expect(() => readEdgeChild({ env: failing, read: () => 'not json' })).toThrow('edge_secrets_malformed');
    expect(failing).toEqual({});
  });

  it('fails by code, never echoing the secrets', () => {
    for (const [line, code] of [
      ['not json', 'edge_secrets_malformed'],
      [JSON.stringify({ uiPassword: 'secret-value' }), 'edge_secrets_malformed'],
      [JSON.stringify({ key: KEY.toString('base64'), uiPassword: 7 }), 'edge_secrets_malformed'],
      [JSON.stringify({ key: Buffer.alloc(16).toString('base64') }), 'edge_key_invalid'],
    ]) {
      let thrown;
      try { readEdgeChild({ env: { ...env }, read: () => line }); } catch (error) { thrown = error; }
      expect(thrown?.code).toBe(code);
      expect(String(thrown?.message)).not.toContain('secret-value');
    }
    expect(() => readEdgeChild({ env: { ...env, DEVRYAN_EDGE_PUBLIC_PORT: 'x' }, read: () => JSON.stringify({ key: KEY.toString('base64') }) })).toThrow('edge_port_invalid');
  });

  it('validates the start option Electron passes directly', () => {
    expect(validateEdgeOptions(undefined)).toBeNull();
    expect(() => validateEdgeOptions({ dir: 'relative', key: KEY, publicHost: 'h', publicPort: 1, listenHost: 'h' })).toThrow('edge_dir_invalid');
    expect(() => validateEdgeOptions({ dir: '/d', key: KEY, publicHost: 'h', publicPort: 0, listenHost: 'h' })).toThrow('edge_port_invalid');
    expect(Object.isFrozen(validateEdgeOptions({ dir: '/d', key: KEY, publicHost: 'h', publicPort: 1, listenHost: 'h' }))).toBe(true);
  });

  it('writes one ready line and closes the descriptor', () => {
    const file = path.join(fs.mkdtempSync(path.join(os.tmpdir(), 'edge-ready-')), 'ready');
    const fd = fs.openSync(file, 'w');
    try {
      reportEdgeReady({ fd });
      expect(fs.readFileSync(file, 'utf8')).toBe('{"event":"ready"}\n');
      expect(() => fs.fstatSync(fd)).toThrow();
    } finally {
      fs.rmSync(file, { force: true });
      fs.rmdirSync(path.dirname(file));
    }
  });
});
