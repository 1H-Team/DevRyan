// The saved SSH remotes and who may use them (./DOCUMENTATION.md). `ssh`
// itself runs in the edge (packages/native/crates/edge/src/ssh); this owns the
// settings and the owner check. The app calls these as rows of the shell
// channel; there is no HTTP route.
const LOCAL_HOST_ID = 'local';
const NO_URL = 'http://127.0.0.1/';
const EVERY_ADDRESS = '0.0.0.0';
const BIND_HOSTS = ['127.0.0.1', 'localhost', EVERY_ADDRESS];
const MAX_REMOTES = 200;
const MAX_FORWARDS = 50;
const DEFAULT_TIMEOUT_SEC = 60;

const fail = (code, message) => Object.assign(new Error(message), { code });
const invalid = (message) => fail('ssh_remote_invalid', message);
const isRecord = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);
const text = (value, limit = 1024) => (typeof value === 'string' && value.trim() && value.length <= limit ? value.trim() : undefined);
const port = (value) => (Number.isInteger(value) && value > 0 && value <= 65535 ? value : undefined);
/** Without the names whose value is undefined. */
const given = (value) => Object.fromEntries(Object.entries(value).filter(([, entry]) => entry !== undefined));

const readForward = (forward) => {
  const id = text(forward?.id, 200);
  const type = ['remote', 'dynamic'].includes(forward?.type) ? forward.type : 'local';
  const localPort = port(forward?.localPort), remotePort = port(forward?.remotePort);
  if (!id || !localPort || (type !== 'dynamic' && !remotePort)) return null;
  return given({ id, enabled: forward.enabled !== false, type, localPort, remotePort,
    localHost: BIND_HOSTS.includes(forward.localHost) ? forward.localHost : '127.0.0.1',
    remoteHost: type === 'dynamic' ? undefined : text(forward.remoteHost, 255) ?? '127.0.0.1' });
};

/** A saved remote in the settings' shape, without its passwords; null for what is none. */
const readRemote = (value) => {
  const id = text(value?.id, 200), sshCommand = text(value?.sshCommand, 4096);
  if (!id || id === LOCAL_HOST_ID || !sshCommand) return null;
  const remote = value.remoteDevRyan ?? value.remoteOpenchamber ?? value.remote_openchamber;
  const forwards = (Array.isArray(value.portForwards) ? value.portForwards.slice(0, MAX_FORWARDS) : []).map(readForward).filter(Boolean);
  return given({
    id, nickname: text(value.nickname, 200), sshCommand,
    sshParsed: isRecord(value.sshParsed) ? value.sshParsed : undefined,
    connectionTimeoutSec: value.connectionTimeoutSec > 0 && value.connectionTimeoutSec <= 600 ? value.connectionTimeoutSec : DEFAULT_TIMEOUT_SEC,
    remoteDevRyan: given({
      mode: remote?.mode === 'external' ? 'external' : 'managed',
      keepRunning: remote?.keepRunning !== false && remote?.keep_running !== false,
      preferredPort: port(remote?.preferredPort ?? remote?.preferred_port),
      // Kept as saved for an older app; nothing is installed on a remote.
      installMethod: text(remote?.installMethod, 40),
      uploadBundleOverSsh: typeof remote?.uploadBundleOverSsh === 'boolean' ? remote.uploadBundleOverSsh : undefined,
    }),
    localForward: given({
      bindHost: BIND_HOSTS.includes(value.localForward?.bindHost) ? value.localForward.bindHost : '127.0.0.1',
      preferredLocalPort: port(value.localForward?.preferredLocalPort),
    }),
    portForwards: forwards.filter((forward, index) => forwards.findIndex(({ id: other }) => other === forward.id) === index),
  });
};

const savedRemotes = (settings) => (Array.isArray(settings.desktopSshInstances) ? settings.desktopSshInstances : []);
const readRemotes = (settings) => savedRemotes(settings).map(readRemote).filter(Boolean);
const passwordsSaved = (settings) => savedRemotes(settings).some((remote) => isRecord(remote?.auth)
  && Object.values(remote.auth).some((secret) => typeof secret?.value === 'string' && secret.value !== ''));
/** The addresses of this remote that anybody on the network can reach. */
const openAddresses = (remote) => [
  ...(remote.localForward.bindHost === EVERY_ADDRESS ? ['tunnel'] : []),
  ...remote.portForwards.filter(({ type, localHost }) => type !== 'remote' && localHost === EVERY_ADDRESS).map(({ id }) => `forward ${id}`),
];
/** What the edge refuses in a saved command, by code; the message names the option. */
const COMMAND_REFUSALS = ['ssh_option_refused', 'ssh_command_invalid', 'ssh_path_not_full'];
const nameOf = (remote) => remote.nickname ?? remote.sshParsed?.destination ?? remote.id;

/** Writes `remotes` as the saved ones; says whether passwords went with the old ones. */
const writeRemotes = (settings, remotes) => {
  const passwordsRemoved = passwordsSaved(settings);
  settings.desktopSshInstances = remotes;
  return passwordsRemoved;
};

/** Each remote is also a host the app can open: `url` for the one it names, else what was there. */
const writeHosts = (settings, before, remotes, opened = {}) => {
  const ids = new Set(remotes.map(({ id }) => id));
  const gone = new Set(before.map(({ id }) => id).filter((id) => !ids.has(id)));
  const hosts = (Array.isArray(settings.desktopHosts) ? settings.desktopHosts : []).filter((host) => isRecord(host) && !gone.has(host.id));
  for (const remote of remotes) {
    let host = hosts.find(({ id }) => id === remote.id);
    if (!host) hosts.push(host = { id: remote.id });
    host.label = nameOf(remote);
    host.url = opened[remote.id] ?? (text(host.url) || NO_URL);
  }
  settings.desktopHosts = hosts;
  if (gone.has(settings.desktopDefaultHostId)) settings.desktopDefaultHostId = LOCAL_HOST_ID;
};

/**
 * The app's `sshRemotes.*` rows. `ownsHost(session)` decides who asks;
 * `edge(method, params)` calls the edge's `ssh.*` rows; `updateSettings(change)`
 * runs `change(settings)` on the settings file under its lock and saves it.
 */
export function createSshRemotes({ ownsHost, readSettings, updateSettings, edge, version, environment = process.env }) {
  const owned = (run) => async (params) => {
    if (!await ownsHost(params?.session)) throw fail('ssh_owner_only', 'Only the owner of this computer can use its SSH remotes');
    return run(params);
  };
  /** Why the edge will not connect with this command, saved by an older app; undefined when it will. */
  const refusalOf = async ({ sshCommand }) => {
    try { await edge('ssh.check', { command: sshCommand }); } catch (error) {
      if (!COMMAND_REFUSALS.includes(error?.code)) throw error;
      return { code: error.code, message: error.message };
    }
    return undefined;
  };
  const shown = (remotes) => Promise.all(remotes.map(async (remote) => given({
    ...remote, warnings: openAddresses(remote).length ? ['open_to_network'] : undefined, refused: await refusalOf(remote),
  })));

  const readList = async (remotes, settings) => {
    if (!Array.isArray(remotes) || remotes.length > MAX_REMOTES) throw invalid('The list of SSH remotes cannot be read');
    const before = new Map(readRemotes(settings).map((remote) => [remote.id, remote]));
    const next = [];
    for (const value of remotes) {
      const remote = readRemote(value);
      if (!remote || next.some(({ id }) => id === remote.id)) throw invalid('An SSH remote needs its own id and an SSH command');
      const old = before.get(remote.id);
      const known = old ? openAddresses(old) : [];
      if (openAddresses(remote).some((address) => !known.includes(address))) {
        throw fail('ssh_bind_address', `${nameOf(remote)}: a new tunnel listens on 127.0.0.1 only`);
      }
      // An old command stays as it is, also one the edge will refuse: the list says why.
      if (old?.sshCommand === remote.sshCommand) next.push(given({ ...remote, sshParsed: old.sshParsed }));
      else next.push({ ...remote, sshParsed: await edge('ssh.check', { command: remote.sshCommand }) });
    }
    return next;
  };

  const find = (settings, id) => {
    const remote = readRemotes(settings).find((entry) => entry.id === id);
    if (!remote) throw fail('ssh_remote_unknown', 'There is no such SSH remote');
    return remote;
  };

  return {
    'sshRemotes.list': owned(async () => {
      const [settings, statuses] = [await readSettings(), await edge('ssh.status', null)];
      return { remotes: await shown(readRemotes(settings)), statuses, passwordsSaved: passwordsSaved(settings) };
    }),

    'sshRemotes.save': owned(async ({ remotes }) => {
      const { gone, ...saved } = await updateSettings(async (settings) => {
        const before = readRemotes(settings);
        const next = await readList(remotes, settings);
        writeHosts(settings, before, next);
        return { remotes: next, passwordsRemoved: writeRemotes(settings, next),
          gone: before.filter(({ id }) => !next.some((remote) => remote.id === id)) };
      });
      for (const { id } of gone) await edge('ssh.close', { id });
      return { ...saved, remotes: await shown(saved.remotes) };
    }),

    'sshRemotes.import': owned(() => edge('ssh.hosts', null)),

    'sshRemotes.connect': owned(async ({ id }) => {
      const remote = find(await readSettings(), id);
      const status = await edge('ssh.open', {
        id, name: nameOf(remote), command: remote.sshCommand, mode: remote.remoteDevRyan.mode, keepRunning: remote.remoteDevRyan.keepRunning,
        remotePort: remote.remoteDevRyan.preferredPort ?? null, localPort: remote.localForward.preferredLocalPort ?? null, bindHost: remote.localForward.bindHost,
        timeoutSec: remote.connectionTimeoutSec, forwards: remote.portForwards.filter(({ enabled }) => enabled), version,
        // What the login shell set and the edge, started by the app, does not have.
        environment: given({ PATH: environment.PATH, SSH_AUTH_SOCK: environment.SSH_AUTH_SOCK }),
      });
      try {
        const passwordsRemoved = await updateSettings((settings) => {
          find(settings, id);
          const next = readRemotes(settings);
          next.find((entry) => entry.id === id).localForward.preferredLocalPort = status.localPort;
          writeHosts(settings, next, next, { [id]: `http://127.0.0.1:${status.localPort}` });
          return writeRemotes(settings, next);
        });
        return { ...status, passwordsRemoved };
      } catch (error) {
        // Deleted meanwhile, or not saved: no tunnel the app does not know of.
        await edge('ssh.close', { id });
        throw error;
      }
    }),

    'sshRemotes.disconnect': owned(({ id }) => edge('ssh.close', { id })),
    'sshRemotes.logs': owned(({ id, limit = 200, clear = false }) => edge('ssh.logs', { id, limit, clear })),
  };
}
