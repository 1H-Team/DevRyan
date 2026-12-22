// The server's variables that a program started for a managed principal may
// see. Everything else in the server's environment (its keys, tokens and
// settings) stays out, whatever it is called. The terminal and managed Git
// share this list; what one of them needs beyond it is passed as `also`.
const SHARED_NAMES = new Set([
  'PATH', 'HOME', 'USER', 'LOGNAME', 'SHELL', 'TMPDIR', 'TMP', 'TEMP', 'LANG', 'TERM', 'COLORTERM',
]);

export const managedProcessEnv = (env, also = () => false) => Object.fromEntries(
  Object.entries(env).filter(([name]) => SHARED_NAMES.has(name) || name.startsWith('LC_') || also(name)),
);

// Windows cannot start a program without these; names there ignore case.
const WINDOWS_NAMES = new Set([
  'PATH', 'PATHEXT', 'SYSTEMROOT', 'SYSTEMDRIVE', 'WINDIR', 'COMSPEC', 'USERPROFILE', 'USERNAME', 'HOMEDRIVE',
  'HOMEPATH', 'APPDATA', 'LOCALAPPDATA', 'PROGRAMDATA', 'PROGRAMFILES', 'PROGRAMFILES(X86)',
]);

// What Git needs beyond the shared list: proxies, certificates, the XDG
// folders, the time zone of commit dates, the selected Xcode (macOS's git is a
// shim that reads it), and the settings that say which configuration and
// transports Git uses. Other GIT_* variables are the server's own business,
// except the safe.directory pairs below.
const GIT_NAMES = new Set([
  'TZ', 'DEVELOPER_DIR',
  'HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY', 'NO_PROXY', 'http_proxy', 'https_proxy', 'all_proxy', 'no_proxy',
  // Paths, no secrets. npm, pip and the like in hooks and managed commands need them behind a company's certificate authority.
  'SSL_CERT_FILE', 'SSL_CERT_DIR', 'CURL_CA_BUNDLE', 'NODE_EXTRA_CA_CERTS', 'REQUESTS_CA_BUNDLE', 'PIP_CERT', 'GIT_SSL_CAINFO', 'GIT_SSL_CAPATH',
  'GIT_CONFIG_GLOBAL', 'GIT_CONFIG_SYSTEM', 'GIT_CONFIG_NOSYSTEM', 'GIT_CONFIG_PARAMETERS', 'GIT_ALLOW_PROTOCOL',
  'GIT_EXEC_PATH', 'GIT_TERMINAL_PROMPT',
]);

// Containers name the repositories Git may open for another owner with
// safe.directory pairs in GIT_CONFIG_COUNT. Other pairs can hold a credential.
const safeDirectoryPairs = (env) => {
  const directories = [];
  for (let index = 0; index < Number(env.GIT_CONFIG_COUNT); index += 1) {
    const key = env[`GIT_CONFIG_KEY_${index}`];
    const value = env[`GIT_CONFIG_VALUE_${index}`];
    // Git refuses to run with an incomplete list.
    if (key === undefined || value === undefined) break;
    if (key.toLowerCase() === 'safe.directory') directories.push(value);
  }
  if (directories.length === 0) return {};
  return Object.assign({ GIT_CONFIG_COUNT: String(directories.length) }, ...directories.map((directory, index) => ({
    [`GIT_CONFIG_KEY_${index}`]: 'safe.directory',
    [`GIT_CONFIG_VALUE_${index}`]: directory,
  })));
};

// What a Cursor worker reads beyond managed Git's list.
const CURSOR_WORKER_NAMES = new Set([
  'NODE_USE_ENV_PROXY', 'NODE_USE_SYSTEM_CA',
  'CURSOR_SDK_RIPGREP_PATH', 'CURSOR_RIPGREP_PATH', 'DEVRYAN_CURSOR_SETTING_SOURCES',
]);

export const managedCursorWorkerEnv = (env) => ({
  ...managedGitProcessEnv(env),
  ...Object.fromEntries(Object.entries(env).filter(([name]) => CURSOR_WORKER_NAMES.has(name))),
});

export const managedGitProcessEnv = (env, platform = process.platform) => ({
  ...managedProcessEnv(env, (name) => (
    GIT_NAMES.has(name) || name.startsWith('XDG_') || (platform === 'win32' && WINDOWS_NAMES.has(name.toUpperCase()))
  )),
  ...safeDirectoryPairs(env),
});
