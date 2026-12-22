import { describe, expect, it, vi } from 'vitest';
import { createSshRemotes } from './remotes.js';

const SECRET = 'made-up-password';
/** A remote as Electron saved it. */
const saved = (id = 'one', more = {}) => ({
  id, nickname: `Box ${id}`, sshCommand: `ssh ${id}.example`, sshParsed: { destination: `${id}.example`, args: [] }, connectionTimeoutSec: 60,
  remoteDevRyan: { mode: 'managed', keepRunning: true, installMethod: 'bun', uploadBundleOverSsh: false },
  localForward: { bindHost: '127.0.0.1' },
  auth: { sshPassword: { enabled: true, store: 'settings', value: SECRET }, devryanPassword: { enabled: true, store: 'settings', value: SECRET } },
  portForwards: [], ...more,
});
const clean = (remote) => { const { auth: _auth, ...rest } = remote; return rest; };

const setup = (settings = {}, { owner = true, edge = {} } = {}) => {
  const state = { settings: structuredClone(settings), calls: [], writes: 0 };
  const answers = {
    'ssh.check': ({ command }) => ({ destination: command.replace(/^ssh /, ''), args: [] }),
    'ssh.status': () => [], 'ssh.close': () => null,
    'ssh.open': ({ id }) => ({ id, phase: 'ready', localPort: 41000, remotePort: 30000 }), ...edge,
  };
  const remotes = createSshRemotes({
    ownsHost: vi.fn(async (session) => owner && session === 'cookie'), version: '2.0.15', environment: { PATH: '/usr/bin:/bin', SSH_AUTH_SOCK: '/agent', CANARY: 'x' },
    readSettings: async () => structuredClone(state.settings),
    updateSettings: async (change) => { const next = structuredClone(state.settings); const result = await change(next); state.settings = next; state.writes += 1; return result; },
    edge: async (method, params) => { state.calls.push({ method, params }); return answers[method](params); },
  });
  return { state, call: (name, params) => remotes[`sshRemotes.${name}`]({ session: 'cookie', ...params }) };
};

describe('the saved SSH remotes', () => {
  it('are nobody\'s but the owner\'s, whatever is asked', async () => {
    const { state, call } = setup({ desktopSshInstances: [saved()] }, { owner: false });
    for (const [name, params] of [['list'], ['save', { remotes: [] }], ['import'], ['connect', { id: 'one' }], ['disconnect', { id: 'one' }], ['logs', { id: 'one' }]]) {
      await expect(call(name, params), name).rejects.toMatchObject({ code: 'ssh_owner_only' });
    }
    expect(state).toMatchObject({ calls: [], writes: 0 });
    const other = setup();
    await expect(other.call('list', { session: undefined })).rejects.toMatchObject({ code: 'ssh_owner_only' });
  });

  it('are listed as they were saved, without their passwords', async () => {
    const { state, call } = setup({ desktopSshInstances: [saved(), null, { id: 'broken' }] }, { edge: { 'ssh.status': () => [{ id: 'one', phase: 'ready' }] } });
    const list = await call('list');
    expect(list).toEqual({ remotes: [clean(saved())], statuses: [{ id: 'one', phase: 'ready' }], passwordsSaved: true });
    expect(JSON.stringify(list)).not.toContain(SECRET);
    expect(state.writes).toBe(0);
  });

  it('lose their saved passwords with the first save, which says so once', async () => {
    const other = { theme: 'x', desktopHosts: [{ id: 'web', label: 'Web', url: 'https://a.example' }] };
    const { state, call } = setup({ ...other, desktopSshInstances: [saved('one'), saved('two')] });
    const first = await call('save', { remotes: [clean(saved('one')), { ...clean(saved('two')), nickname: 'Second' }] });
    expect(first.passwordsRemoved).toBe(true);
    expect(JSON.stringify([first, state.settings])).not.toContain(SECRET);
    expect(state.settings.theme).toBe('x');
    expect(state.settings.desktopSshInstances).toEqual([clean(saved('one')), { ...clean(saved('two')), nickname: 'Second' }]);
    expect(state.settings.desktopHosts).toEqual([other.desktopHosts[0],
      { id: 'one', label: 'Box one', url: 'http://127.0.0.1/' }, { id: 'two', label: 'Second', url: 'http://127.0.0.1/' }]);
    expect((await call('save', { remotes: [clean(saved('one'))] })).passwordsRemoved).toBe(false);
    // A password the app sends all the same is not kept.
    await call('save', { remotes: [saved('one')] });
    expect(JSON.stringify(state.settings)).not.toContain(SECRET);
  });

  it('are checked by the edge when the command is new, and one it refuses saves nothing', async () => {
    const old = saved('one', { sshCommand: 'ssh -i ~/key old.example' });
    const { state, call } = setup({ desktopSshInstances: [old] }, { edge: { 'ssh.check': ({ command }) => {
      if (command.includes('ProxyCommand')) throw Object.assign(new Error('not allowed'), { code: 'ssh_option_refused' });
      return { destination: 'two.example', args: ['-p', '22'] };
    } } });
    // The old remote stays as it is, and is not checked before it is saved.
    await call('save', { remotes: [clean(old), clean(saved('two', { sshCommand: 'ssh -p 22 two.example' }))] });
    expect(state.calls[0]).toEqual({ method: 'ssh.check', params: { command: 'ssh -p 22 two.example' } });
    expect(state.settings.desktopSshInstances[1].sshParsed).toEqual({ destination: 'two.example', args: ['-p', '22'] });
    const before = structuredClone(state.settings);
    await expect(call('save', { remotes: [clean(old), clean(saved('two', { sshCommand: 'ssh -o ProxyCommand=x two' }))] }))
      .rejects.toMatchObject({ code: 'ssh_option_refused' });
    expect(state.settings).toEqual(before);
  });

  it('stay in the list with the reason when the edge refuses their old command', async () => {
    const refused = { code: 'ssh_option_refused', message: 'the SSH option -A is not allowed in a saved remote' };
    const { state, call } = setup({ desktopSshInstances: [saved('one', { sshCommand: 'ssh -A one.example' }), saved('two')] }, { edge: { 'ssh.check': ({ command }) => {
      if (command.includes('-A')) throw Object.assign(new Error(refused.message), { code: refused.code });
      return { destination: 'two.example', args: [] };
    } } });
    const { remotes } = await call('list');
    expect(remotes.map(({ id, sshCommand, refused: why }) => [id, sshCommand, why])).toEqual([['one', 'ssh -A one.example', refused], ['two', 'ssh two.example', undefined]]);
    // Sent back with it, the remote is kept and the reason is not saved.
    const again = await call('save', { remotes: [{ ...remotes[0], nickname: 'Renamed' }, remotes[1]] });
    expect(again.remotes[0]).toMatchObject({ nickname: 'Renamed', refused });
    expect(state.settings.desktopSshInstances.map(({ refused: why }) => why)).toEqual([undefined, undefined]);
    const broken = setup({ desktopSshInstances: [saved()] }, { edge: { 'ssh.check': () => { throw Object.assign(new Error('gone'), { code: 'shell_peer_gone' }); } } });
    await expect(broken.call('list')).rejects.toMatchObject({ code: 'shell_peer_gone' });
  });

  it('keep a tunnel that is open to the network, with a warning, and take no new one', async () => {
    const open = saved('one', { localForward: { bindHost: '0.0.0.0', preferredLocalPort: 41000 } });
    const { call, state } = setup({ desktopSshInstances: [open] });
    expect((await call('list')).remotes[0].warnings).toEqual(['open_to_network']);
    const { warnings: _warnings, ...again } = (await call('list')).remotes[0];
    await call('save', { remotes: [again] });
    expect(state.settings.desktopSshInstances[0].localForward).toEqual({ bindHost: '0.0.0.0', preferredLocalPort: 41000 });
    const two = clean(saved('two', { localForward: { bindHost: '0.0.0.0' } }));
    await expect(call('save', { remotes: [again, two] })).rejects.toMatchObject({ code: 'ssh_bind_address' });
    const forward = { id: 'f', enabled: true, type: 'local', localHost: '0.0.0.0', localPort: 5000, remoteHost: 'db', remotePort: 5432 };
    await expect(call('save', { remotes: [clean(saved('two', { portForwards: [forward] }))] })).rejects.toMatchObject({ code: 'ssh_bind_address' });
    const kept = setup({ desktopSshInstances: [saved('one', { portForwards: [forward] })] });
    expect((await kept.call('list')).remotes[0]).toMatchObject({ portForwards: [forward], warnings: ['open_to_network'] });
  });

  it('are refused when they cannot be what the app means', async () => {
    const { call, state } = setup();
    for (const remotes of [undefined, {}, [null], [{ id: 'local', sshCommand: 'ssh a' }], [{ id: '', sshCommand: 'ssh a' }], [{ id: 'a' }],
      [saved('a'), saved('a')], [saved('a', { id: 'x'.repeat(300) })], Array.from({ length: 300 }, (_, index) => saved(`n${index}`))]) {
      await expect(call('save', { remotes }), JSON.stringify(remotes)?.slice(0, 60)).rejects.toMatchObject({ code: 'ssh_remote_invalid' });
    }
    expect(state.writes).toBe(0);
  });

  it('that are gone from the list are disconnected and leave the host list', async () => {
    const { state, call } = setup({ desktopDefaultHostId: 'one', desktopHosts: [{ id: 'one', label: 'a', url: 'http://127.0.0.1:1' }], desktopSshInstances: [saved('one')] });
    await call('save', { remotes: [] });
    expect(state.calls).toEqual([{ method: 'ssh.close', params: { id: 'one' } }]);
    expect(state.settings).toMatchObject({ desktopSshInstances: [], desktopHosts: [], desktopDefaultHostId: 'local' });
  });
});

describe('connecting a saved remote', () => {
  it('gives the edge what was saved and no password, and keeps the port it got', async () => {
    const forward = { id: 'f', enabled: true, type: 'dynamic', localHost: '127.0.0.1', localPort: 1080 };
    const { state, call } = setup({ desktopSshInstances: [saved('one', { portForwards: [forward, { ...forward, id: 'off', enabled: false }] })] });
    const status = await call('connect', { id: 'one' });
    expect(state.calls).toEqual([{ method: 'ssh.open', params: {
      id: 'one', name: 'Box one', command: 'ssh one.example', mode: 'managed', keepRunning: true, remotePort: null, localPort: null, bindHost: '127.0.0.1',
      timeoutSec: 60, forwards: [forward], version: '2.0.15', environment: { PATH: '/usr/bin:/bin', SSH_AUTH_SOCK: '/agent' },
    } }]);
    expect(status).toEqual({ id: 'one', phase: 'ready', localPort: 41000, remotePort: 30000, passwordsRemoved: true });
    expect(state.settings.desktopHosts).toEqual([{ id: 'one', label: 'Box one', url: 'http://127.0.0.1:41000' }]);
    expect(state.settings.desktopSshInstances[0].localForward.preferredLocalPort).toBe(41000);
    expect(JSON.stringify([state.calls, state.settings])).not.toContain(SECRET);
    expect((await call('connect', { id: 'one' })).passwordsRemoved).toBe(false);
  });

  it('fails with the edge\'s reason and changes nothing', async () => {
    const before = { desktopSshInstances: [saved('one')] };
    const { state, call } = setup(before, { edge: { 'ssh.open': () => { throw Object.assign(new Error('no'), { code: 'ssh_host_key_changed' }); } } });
    await expect(call('connect', { id: 'one' })).rejects.toMatchObject({ code: 'ssh_host_key_changed' });
    await expect(call('connect', { id: 'nobody' })).rejects.toMatchObject({ code: 'ssh_remote_unknown' });
    expect(state.settings).toEqual(before);
  });

  it('does not bring back a remote that was deleted meanwhile', async () => {
    const rig = setup({ desktopSshInstances: [saved('one')] }, { edge: { 'ssh.open': async ({ id }) => {
      await rig.call('save', { remotes: [] });
      return { id, phase: 'ready', localPort: 41000 };
    } } });
    await expect(rig.call('connect', { id: 'one' })).rejects.toMatchObject({ code: 'ssh_remote_unknown' });
    expect(rig.state.settings).toMatchObject({ desktopSshInstances: [], desktopHosts: [] });
    expect(rig.state.calls.at(-1)).toEqual({ method: 'ssh.close', params: { id: 'one' } });
  });

  it('passes the rest to the edge', async () => {
    const { state, call } = setup({ desktopSshInstances: [saved('one')] }, { edge: { 'ssh.hosts': () => ['h'], 'ssh.logs': () => ['line'] } });
    expect(await call('import')).toEqual(['h']);
    expect(await call('logs', { id: 'one', limit: 20 })).toEqual(['line']);
    await call('disconnect', { id: 'one' });
    expect(state.calls).toEqual([{ method: 'ssh.hosts', params: null }, { method: 'ssh.logs', params: { id: 'one', limit: 20, clear: false } },
      { method: 'ssh.close', params: { id: 'one' } }]);
  });
});
