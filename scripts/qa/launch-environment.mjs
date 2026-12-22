import path from 'node:path';

// Only platform launch inputs may flow from the invoking shell. Provider,
// runtime, proxy, preload, Git and account configuration belongs to the owned
// profile, never an inherited wildcard or a secret-name denylist.
const PLATFORM_KEYS = Object.freeze([
  'PATH', 'USER', 'LOGNAME', 'SHELL', 'LANG', 'LC_ALL', 'LC_CTYPE', 'TERM', 'TZ',
  'DISPLAY', 'WAYLAND_DISPLAY', 'XAUTHORITY', 'SystemRoot', 'SYSTEMROOT', 'WINDIR',
  'COMSPEC', 'PATHEXT',
]);

export const qaPlatformEnvironment = (baseEnvironment = process.env) => Object.fromEntries(
  PLATFORM_KEYS.filter(key => typeof baseEnvironment[key] === 'string').map(key => [key, baseEnvironment[key]]),
);

/**
 * Launch environment for a packaged release app on a private profile: platform
 * inputs only, HOME and XDG inside the run root, no global Git configuration.
 * Used by the release visual QA; a packaged launch adds its Electron profile
 * through `qaPackagedAppProfileEnvironment`.
 */
export const qaPackagedAppEnvironment = ({ home, root }, baseEnvironment = process.env) => ({ ...qaPlatformEnvironment(baseEnvironment), HOME: home,
  XDG_CONFIG_HOME: path.join(home, '.config'), XDG_DATA_HOME: path.join(home, '.local/share'), XDG_STATE_HOME: path.join(home, '.local/state'),
  XDG_CACHE_HOME: path.join(home, '.cache'), TMPDIR: root, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1', GIT_TERMINAL_PROMPT: '0', GIT_CEILING_DIRECTORIES: root });

/**
 * The packaged-app environment plus a private Electron profile. HOME moves the
 * logs (~/Library/Logs/DevRyan follows os.homedir()) and every data root, but a
 * packaged app's early startup otherwise takes userData, and with it the
 * single-instance lock, from the account's Application Support, which does not
 * follow HOME. Every packaged launch must set DEVRYAN_ELECTRON_USER_DATA_DIR
 * inside its run root; the final-DMG smoke and the runtime-service package
 * verifier get it from here.
 */
export const qaPackagedAppProfileEnvironment = ({ home, root }, baseEnvironment = process.env) => ({
  ...qaPackagedAppEnvironment({ home, root }, baseEnvironment), DEVRYAN_ELECTRON_USER_DATA_DIR: path.join(home, 'electron-profile'),
});

export const createQaHostLaunchEnvironment = (profileEnvironment, overrides = {}, baseEnvironment = process.env) => ({
  ...qaPlatformEnvironment(baseEnvironment), ...profileEnvironment, ...overrides,
});

// The private-home host environment of run.mjs (web or Electron). Legacy
// loopback-fixture flags (OPENCODE_HOST, OPENCODE_SKIP_START, ...) arrive only
// through `overrides`; a native first launch omits them and provisions itself.
export const createQaIsolatedRuntimeEnvironment = ({ runtime, runtimeRoot, home, data, profile, distDirectory, port,
  overrides = {}, runtimeEnv = {} }, baseEnvironment = process.env) => {
  const env = createQaHostLaunchEnvironment({}, { DEVRYAN_DATA_DIR: data, DEVRYAN_ELECTRON_USER_DATA_DIR: profile,
    DEVRYAN_DIST_DIR: distDirectory, DEVRYAN_PORT: String(port), ...overrides,
    DEVRYAN_ELECTRON_DEV: '1', NO_PROXY: 'localhost,127.0.0.1', no_proxy: 'localhost,127.0.0.1' }, baseEnvironment);
  // The QA entry may itself run under Electron's Node (opencode-node.mjs); the app never inherits that.
  delete env.ELECTRON_RUN_AS_NODE; delete env.ELECTRON_NO_ASAR;
  Object.assign(env, { DEVRYAN_QA_HOME: home, DEVRYAN_QA_RUNTIME_ROOT: runtimeRoot, DEVRYAN_QA_RUNTIME: runtime });
  for (const key of Object.keys(env)) if (/TOKEN|SECRET|PASSWORD|API_KEY/.test(key)) delete env[key];
  Object.assign(env, { HOME: home, OPENCODE_TEST_HOME: home, XDG_CONFIG_HOME: path.join(home, '.config'),
    XDG_DATA_HOME: path.join(home, '.local/share'), XDG_STATE_HOME: path.join(home, '.local/state'), XDG_CACHE_HOME: path.join(home, '.cache'),
    OPENCODE_CONFIG_DIR: path.join(home, '.config/opencode'), GH_CONFIG_DIR: path.join(home, 'gh'), ...runtimeEnv });
  for (const key of ['OPENCODE_CONFIG', 'OPENCODE_CONFIG_CONTENT', 'NODE_OPTIONS', 'CLAUDE_CONFIG_DIR', 'MERIDIAN_CONFIG_DIR', 'MERIDIAN_SESSION_DIR']) delete env[key];
  return env;
};
