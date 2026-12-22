import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterAll, describe, expect, it, vi } from 'vitest';
import { receiveEdgeEnvironment } from './child-secrets.js';
import { edgeRequestSocket, readEdgeChild, reopenCloseOnExec, reportEdgeReady, validateEdgeOptions } from './child.js';

const KEY = Buffer.alloc(32, 1);
// A private directory as the edge makes it (0700, this user's).
const EDGE_DIR = fs.mkdtempSync(path.join(os.tmpdir(), 'dre-child-'));
fs.chmodSync(EDGE_DIR, 0o700);
afterAll(() => fs.rmdirSync(EDGE_DIR));
const env = {
  DEVRYAN_EDGE_DIR: EDGE_DIR,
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
    expect(edgeRequestSocket(child.edge)).toBe(path.join(EDGE_DIR, 'c.sock'));
    const tuneListener = vi.fn();
    const tuned = readEdgeChild({ env: { ...env }, read, writeReady, tuneListener, awaitOpen: async () => {} });
    const server = {};
    tuned.edge.ready(server);
    expect(tuneListener).toHaveBeenCalledExactlyOnceWith(server);
    expect(writeReady).toHaveBeenCalledOnce();
    expect(readEdgeChild({ env: { ...env }, read: () => JSON.stringify({ key: KEY.toString('base64') }), writeReady }).uiPassword).toBeNull();
  });

  it('is ready only once the edge says it is open, after the ready line', async () => {
    const order = [];
    let open;
    const child = readEdgeChild({ env: { ...env }, read: () => JSON.stringify({ key: KEY.toString('base64') }), tuneListener: () => {},
      writeReady: () => order.push('line'), awaitOpen: (edge) => { order.push(edge.dir); return new Promise((resolve, reject) => { open = { resolve, reject }; }); } });
    const ready = child.edge.ready({}).then(() => order.push('ready'));
    await new Promise((resolve) => { setImmediate(resolve); });
    expect(order).toEqual(['line', EDGE_DIR]);
    open.resolve();
    await ready;
    expect(order).toEqual(['line', EDGE_DIR, 'ready']);
    // An edge that never opens fails the start; the recovery entry, which does not wait, raises nothing.
    const failed = child.edge.ready({});
    open.reject(Object.assign(new Error('edge_open_timeout'), { code: 'edge_open_timeout' }));
    await expect(failed).rejects.toMatchObject({ code: 'edge_open_timeout' });
    child.edge.ready({}, 'recovery');
    open.reject(new Error('unheard'));
    await new Promise((resolve) => { setImmediate(resolve); });
  });

  it('takes the shell\'s fact and token, the token from descriptor 3 only', () => {
    const line = (more) => () => JSON.stringify({ key: KEY.toString('base64'), uiPassword: null, ...more });
    const own = { ...env, DEVRYAN_EDGE_SHELL: '1' };
    expect(readEdgeChild({ env: own, read: line({ browserCdpDiscoveryToken: 'token' }), writeReady: () => {} }).shell).toEqual({ browserCdpDiscoveryToken: 'token' });
    expect(own).toEqual({});
    expect(readEdgeChild({ env: { ...env, DEVRYAN_EDGE_SHELL: '1' }, read: line({ browserCdpDiscoveryToken: null }), writeReady: () => {} }).shell).toEqual({ browserCdpDiscoveryToken: '' });
    expect(readEdgeChild({ env: { ...env }, read: line({}), writeReady: () => {} }).shell).toBeNull();
    expect(() => readEdgeChild({ env: { ...env, DEVRYAN_EDGE_SHELL: '1' }, read: line({ browserCdpDiscoveryToken: 7 }) })).toThrow('edge_secrets_malformed');
    expect(() => readEdgeChild({ env: { ...env }, read: line({ browserCdpDiscoveryToken: 'token' }) })).toThrow('edge_secrets_malformed');
  });

  it('removes the edge variables from the environment it read, so no child inherits them', () => {
    const own = { ...env, PATH: '/usr/bin' };
    expect(readEdgeChild({ env: own, read: () => JSON.stringify({ key: KEY.toString('base64') }), writeReady: () => {} }).edge.publicPort).toBe(3000);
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

  it("takes the app's launch secrets into its environment first, and the rest of the line later", () => {
    const line = JSON.stringify({ key: KEY.toString('base64'), uiPassword: 'pw', environment: { ACME_TOKEN: 'secret-value', OPENCHAMBER_ACME_KEY: 'legacy' } });
    const own = { ...env, ACME_TOKEN: 'inherited' };
    receiveEdgeEnvironment({ env: own, read: () => line });
    expect(own).toEqual({ ...env, ACME_TOKEN: 'secret-value', OPENCHAMBER_ACME_KEY: 'legacy', DEVRYAN_ACME_KEY: 'legacy' });
    // The descriptor was read once: this uses the same line.
    expect(readEdgeChild({ env: own, writeReady: () => {} }).uiPassword).toBe('pw');
    const read = vi.fn();
    receiveEdgeEnvironment({ env: {}, read });
    expect(read).not.toHaveBeenCalled();
    for (const bad of ['not json secret-value', 'null', JSON.stringify({ environment: ['secret-value'] }), JSON.stringify({ environment: { A: 7 } }), JSON.stringify({ environment: 'secret-value' })]) {
      expect(() => receiveEdgeEnvironment({ env: { ...env }, read: () => bad })).toThrow(/^edge_secrets_malformed$/);
    }
  });

  it('moves the ready descriptor to a close-on-exec one before anything is started', () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'edge-ready-'));
    const file = path.join(dir, 'ready');
    try {
      const inherited = fs.openSync(file, 'w');
      const moved = reopenCloseOnExec(inherited);
      expect(moved).not.toBe(inherited);
      expect(() => fs.fstatSync(inherited)).toThrow(/EBADF/);
      // Where the kernel says, the new descriptor is close-on-exec (O_CLOEXEC is 02000000 in Linux's fdinfo flags).
      const info = `/proc/self/fdinfo/${moved}`;
      if (fs.existsSync(info)) expect(Number.parseInt(/flags:\s*([0-7]+)/.exec(fs.readFileSync(info, 'utf8'))[1], 8) & 0o2000000).not.toBe(0);
      reportEdgeReady({ fd: moved });
      expect(fs.readFileSync(file, 'utf8')).toBe('{"event":"ready"}\n');
      expect(() => fs.fstatSync(moved)).toThrow(/EBADF/);
      // Where neither path reopens it, the descriptor stays as it is.
      const closed = [];
      expect(reopenCloseOnExec(42, { open: () => { throw new Error('ENOENT'); }, close: (fd) => closed.push(fd) })).toBe(42);
      expect(closed).toEqual([]);
    } finally { fs.rmSync(file, { force: true }); fs.rmdirSync(dir); }
  });

  it('validates the start option Electron passes directly', () => {
    expect(validateEdgeOptions(undefined)).toBeNull();
    expect(() => validateEdgeOptions({ dir: 'relative', key: KEY, publicHost: 'h', publicPort: 1, listenHost: 'h' })).toThrow('edge_dir_invalid');
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'edge-dir-'));
    try {
      fs.chmodSync(dir, 0o700);
      expect(() => validateEdgeOptions({ dir, key: KEY, publicHost: 'h', publicPort: 0, listenHost: 'h' })).toThrow('edge_port_invalid');
      expect(Object.isFrozen(validateEdgeOptions({ dir, key: KEY, publicHost: 'h', publicPort: 1, listenHost: 'h' }))).toBe(true);
      // The private socket is guarded only by its directory: one other users can enter, a link or a missing one is refused.
      const options = (at) => ({ dir: at, key: KEY, publicHost: 'h', publicPort: 1, listenHost: 'h' });
      expect(() => validateEdgeOptions(options(path.join(dir, 'missing')))).toThrow('edge_dir_invalid');
      fs.chmodSync(dir, 0o750);
      expect(() => validateEdgeOptions(options(dir))).toThrow('edge_dir_insecure');
      fs.chmodSync(dir, 0o701);
      expect(() => validateEdgeOptions(options(dir))).toThrow('edge_dir_insecure');
      fs.chmodSync(dir, 0o700);
      const link = `${dir}-link`;
      fs.symlinkSync(dir, link);
      try { expect(() => validateEdgeOptions(options(link))).toThrow('edge_dir_insecure'); } finally { fs.unlinkSync(link); }
      const file = path.join(dir, 'file');
      fs.writeFileSync(file, '', { mode: 0o600 });
      try { expect(() => validateEdgeOptions(options(file))).toThrow('edge_dir_insecure'); } finally { fs.unlinkSync(file); }
    } finally { fs.rmdirSync(dir); }
  });

  it('writes one ready line and closes the descriptor', () => {
    const file = path.join(fs.mkdtempSync(path.join(os.tmpdir(), 'edge-ready-')), 'ready');
    const fd = fs.openSync(file, 'w');
    try {
      reportEdgeReady({ fd });
      expect(fs.readFileSync(file, 'utf8')).toBe('{"event":"ready"}\n');
      expect(() => fs.fstatSync(fd)).toThrow();
      // The recovery entry names its profile; an unknown one is refused before anything is written.
      const recovery = fs.openSync(file, 'w');
      reportEdgeReady({ fd: recovery, profile: 'recovery' });
      expect(fs.readFileSync(file, 'utf8')).toBe('{"event":"ready","profile":"recovery"}\n');
      const other = fs.openSync(file, 'w');
      try { expect(() => reportEdgeReady({ fd: other, profile: 'main\n' })).toThrow('edge_profile_invalid'); } finally { fs.closeSync(other); }
      expect(fs.readFileSync(file, 'utf8')).toBe('');
    } finally {
      fs.rmSync(file, { force: true });
      fs.rmdirSync(path.dirname(file));
    }
  });
});
