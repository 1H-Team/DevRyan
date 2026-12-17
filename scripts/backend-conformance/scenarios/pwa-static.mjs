// The scenarios of the pwa-static group (BH16): the static routes of packages/web/server/lib/opencode/
// static-routes-runtime.js and pwa-manifest-routes.js, which startup-pipeline-runtime.js `run` registers last
// (after the feature routes, the preview runtimes and the OpenCode proxy), with the server's settings runtime, the
// project directory runtime and the gen-2 OpenCode client composed as application.js composes them
// (pwa-static-composition.mjs) and the OpenCode host and the native runtime scripted (scripted-stub.mjs).
//
// What the group does:
//   - express.static over the dist folder (DEVRYAN_DIST_DIR, trimmed and resolved, or packages/web/dist of the
//     checkout), with its own Cache-Control per file (sw.js, index.html, assets/, the rest);
//   - GET /manifest.webmanifest: the app name and orientation from the query or the settings file
//     (readSettingsFromDiskMigrated: the settings migrations, which write the settings file, the projects' storage
//     and the project icons), and up to three recent sessions of the request's project directory
//     (resolveProjectDirectory) read through the gen-2 client (`sessions.list`), cached 5 s per directory;
//   - every other GET that names no /api path and no asset extension: index.html (sendFile);
//   - without a dist folder: those GETs answer 404 with a text.
//
// The dist folder is `<HOME>/dist` of each arm (`environment`), its files written with fixed modification times so
// ETag and Last-Modified are the same on every arm. A directory the request names is spelt from `~` (the settings
// normalisation expands it to the arm's HOME), so one request names each arm's own folder. Project paths in the settings are system folders that are the
// same on every arm (/usr, /usr/bin, /usr/lib): a project's id is `path_` and its path in base64url, which no rule
// can pair across arms' homes. The settings migrations' own times (a project made from lastDirectory) are rule W
// (closure.mjs: addedAt, lastOpenedAt).
//
// Principal classes: the group's paths are off /api, where the edge attaches no principal (scenario.mjs PRINCIPALS
// `public-local`, `public-remote`: a loopback request and a forwarded one; the tunnel and authentication boundaries
// guard /api only). The managed classes and the local administrator cross routes under /api only (the census), so the
// group's requests under /api (passed on to the tail) are the local administrator's. In the product /robots.txt is
// devryan-edge's (front.rs answers it before the server); the group host composes no front layer, so the robots
// step checks the group's own serving of dist/robots.txt.
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { PRINCIPALS, defineScenario, rawBody, step } from '../scenario.mjs';

const principals = Object.fromEntries(['public-local', 'public-remote', 'local-admin'].map((name) => [name, PRINCIPALS[name]]));
const JSON_TYPE = [['Content-Type', 'application/json']];
const EDGE_WAIVER = { outcome: 'inconclusive', checks: ['edge-exchange'], reason: 'an edge exchange: the edge answers it before the group (design §2.1); it is compared reference against reference only, and no candidate is sent it' };
const TAIL_WAIVER = { outcome: 'inconclusive', checks: ['tail-exchange'], reason: 'a tail exchange: a method or spelling no route of the group takes, answered by what the server composes after the group (the group host\'s stand-in); compared reference against reference only, and no candidate is sent it' };

const MANIFEST = '/manifest.webmanifest';
const MALFORMED = rawBody('{"broken": ');

// ------------------------------------------------------------------ the dist folder
/** The fixed modification time of every dist file (seconds), so ETag and Last-Modified agree across arms. */
export const MTIME = 1_700_000_000;
const INDEX_HTML = '<!doctype html><html><head><title>DevRyan</title></head><body><div id="root"></div></body></html>\n';
/** The dist files: name → bytes, or { dir: true }, or { link } (a symbolic link's target). */
export const DIST = {
  'index.html': INDEX_HTML,
  'sw.js': 'self.addEventListener("install", () => self.skipWaiting());\n',
  'assets/app.js': 'console.log("app");\n'.repeat(8),
  'assets/app.css': 'body{margin:0}\n',
  'assets/logo.svg': '<svg xmlns="http://www.w3.org/2000/svg"/>\n',
  'assets/font.woff2': Buffer.from('wOF2\0\x01\0\0', 'latin1'),
  'assets/app.js.map': '{"version":3}\n',
  'assets/data.wasm': Buffer.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0]),
  'favicon.ico': Buffer.from([0, 0, 1, 0, 1, 0]),
  'pwa-192.png': Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
  'photo.jpeg': Buffer.from([0xff, 0xd8, 0xff, 0xe0]),
  'robots.txt': 'User-agent: *\n',
  'site.webmanifest': '{"name":"static"}\n',
  'data.json': '{"a":1}\n',
  'page.htm': '<p>htm</p>\n',
  'feed.xml': '<rss/>\n',
  'README': 'no extension\n',
  'file.unknownext': 'unknown\n',
  'archive.tar.gz': Buffer.from([0x1f, 0x8b, 8, 0]),
  'UPPER.JS': 'upper\n',
  '.hidden': 'secret\n',
  '.well-known/security.txt': 'Contact: harness\n',
  'space name.txt': 'space\n',
  'unicodé.txt': 'unicode\n',
  'docs/index.html': '<p>docs</p>\n',
  'docs/page.html': '<p>page</p>\n',
  'empty': { dir: true },
  'link.txt': { link: 'robots.txt' },
  'dangling.txt': { link: 'nowhere.txt' },
  'linkdir': { link: 'docs' },
};
/** Writes `files` under `root` with the fixed modification time (links and folders last, so writes do not move them). */
export function seedDist(root, files = DIST) {
  const later = [];
  for (const [name, spec] of Object.entries(files)) {
    const file = path.join(root, ...name.split('/'));
    fs.mkdirSync(path.dirname(file), { recursive: true });
    if (typeof spec === 'string' || Buffer.isBuffer(spec)) { fs.writeFileSync(file, spec); fs.utimesSync(file, MTIME, MTIME); }
    else if (spec.dir) fs.mkdirSync(file, { recursive: true });
    else if (spec.link) later.push([file, spec.link]);
  }
  for (const [file, target] of later) fs.symlinkSync(target, file);
}
const size = (name) => Buffer.byteLength(DIST[name]);
/** The weak ETag `send` makes of a dist file (its size and modification time in hex). */
export const etagOf = (name) => `W/"${size(name).toString(16)}-${(MTIME * 1000).toString(16)}"`;
const LAST_MODIFIED = new Date(MTIME * 1000).toUTCString();
const distEnvironment = ({ home }) => ({ DEVRYAN_DIST_DIR: path.join(home, 'dist') });

// ------------------------------------------------------------------ settings and projects
/** The settings file's path under the data root. */
const settingsFile = (root) => path.join(root, 'settings.json');
const writeJson = (file, value) => { fs.mkdirSync(path.dirname(file), { recursive: true }); fs.writeFileSync(file, typeof value === 'string' ? value : JSON.stringify(value, null, 2)); };
/** The deterministic project id of a path (lib/projects/project-id.js). */
export const projectId = (projectPath) => `path_${Buffer.from(projectPath.replace(/\\/g, '/').replace(/\/+$/g, '') || projectPath, 'utf8').toString('base64url')}`;
const iconBase = (id) => `project-${crypto.createHash('sha1').update(id).digest('hex')}`;

// ------------------------------------------------------------------ OpenCode 2 session lists
const TIME = 1_700_000_000_000;
const VALUE = (value) => ({ status: 200, headers: JSON_TYPE, body: value === undefined ? {} : { value } });
const REFUSED = (status, message, fields) => ({ status, headers: JSON_TYPE, body: { error: { message, fields } } });
const HOST_FAILED = { status: 500, headers: JSON_TYPE, body: { name: 'UnknownError', data: { message: 'harness: the host failed' } } };
/** A v2 session row (its location `directory`, a function of the arm's roots or a fixed text, or none). */
const session = (id, { title = `Title ${id}`, directory, updated, created = TIME } = {}) => (roots) => ({
  id, projectID: 'prj_pwa', ...(title === undefined ? {} : { title }), time: { created, ...(updated === undefined ? {} : { updated }) },
  ...(directory === undefined ? {} : { location: { directory: typeof directory === 'function' ? directory(roots) : directory } }),
});
const page = (rows, next) => ({ status: 200, headers: JSON_TYPE, body: (roots) => ({ data: rows.map((row) => (typeof row === 'function' ? row(roots) : row)), ...(next === undefined ? {} : { cursor: { next } }) }) });
const home = (rel = '') => ({ home: root }) => (rel ? path.join(root, rel) : root);
const FIRST_PAGE = [['limit', '200'], ['order', 'desc']];

/**
 * The script of one `sessions.list` in `stepId`: the native wrapper, then `GET /api/session` with the first page's
 * query (with `directory`, a text or a function of the arm's roots, the scoped list), answered `answer`; `pages` more
 * pages follow a cursor (each `[cursor, answer]`: the cursor carries the first page's directory). `refused` answers
 * the wrapper instead.
 */
function list(stepId, answer, { directory = null, pages = [], refused = null } = {}) {
  const native = [{ step: stepId, method: 'POST', path: '/withNativeWebOperation', query: null, answer: refused ?? VALUE() }];
  if (refused) return { opencode: [], native };
  const opencode = [{ step: stepId, method: 'GET', path: '/api/session', query: directory === null ? FIRST_PAGE : [...FIRST_PAGE, ['directory', directory]], answer }];
  for (const [cursor, next] of pages) {
    native.push({ step: stepId, method: 'POST', path: '/withNativeWebOperation', query: null, answer: VALUE() });
    opencode.push({ step: stepId, method: 'GET', path: '/api/session', query: [['cursor', cursor], ['limit', '200']], answer: next });
  }
  return { opencode, native };
}
/**
 * A step's own project directory (`~/<name>`, a folder of the fixture) and its scoped list: one row in it, so the
 * read never falls back to the global list. The shortcuts cache is per directory and lasts 5 s of wall time, which no
 * arm's pace bounds; a step that is not about the cache reads a directory no other step reads, so every arm lists it.
 */
const OWN = ['n1', 'n2', 'n3', 'n4', 'n5', 'n6', 'n7', 'n8', 'n9'];
const own = (name) => [['X-OpenCode-Directory', `~/${name}`]];
// The first folder's row has an id the shortcut url must percent-encode (a space, a slash, `?` and `&`).
const ownList = (stepId, name) => list(stepId, page([session(name === 'n1' ? `ses ${name}/a?b&c` : `ses_${name}`, { title: `In ${name}`, directory: home(name), updated: TIME + 4 })]), { directory: home(name) });
const scriptOf = (reads) => ({ opencode: reads.flatMap((read) => read.opencode), native: reads.flatMap((read) => read.native) });

/** A staged schedule that sends each member only once the one before it was answered: the cache the first filled is hit. */
const CACHE_HIT = (members) => members.flatMap((member) => [['send', member, 'all'], ['await', member]]);
const get = (target, { headers = [], principal = 'public-local', method = 'GET', edge = false, tail = false } = {}) => ({ method, target, headers, body: null, principal, edge, tail });

/** Rows of every shape the manifest's shortcuts read: titles, ids, times, directories, duplicates, rows the projection drops. */
const RICH = [
  session('ses_a', { title: 'Alpha', directory: home(), updated: TIME + 50 }),
  session('ses_b', { title: '  Beta   two\tspaces ', directory: home('sub'), updated: TIME + 90 }),
  session('ses_c', { title: '', directory: home(), updated: TIME + 70 }),
  session('ses_d', { title: 'D'.repeat(60), directory: home(), updated: TIME + 80 }),
  session('ses_e', { title: 'Écrit — ünïcode title that is long enough to be cut', directory: home(), updated: TIME + 85 }),
  session('ses_a', { title: 'Alpha again', directory: home(), updated: TIME + 99 }),
  session('ses_other', { title: 'Elsewhere', directory: '/elsewhere', updated: TIME + 200 }),
  session('ses_nodir', { title: 'No location', updated: TIME + 300 }),
  { id: 7, title: 'not a session' },
  'junk',
  session('ses a/b?c&d', { title: 'Needs encoding', directory: home(), updated: TIME + 60 }),
  session(`ses_${'l'.repeat(170)}`, { title: 'Long id', directory: home(), updated: TIME + 10 }),
  session('ses_created', { title: 'Created only', directory: home(), created: TIME + 95 }),
  // A one-letter location: the directory filter keeps it as it is (no trailing slash to cut), and drops it.
  session('ses_short', { title: 'Short location', directory: 'x', updated: TIME + 1 }),
];

// ------------------------------------------------------------------ scenarios
/** The manifest on a fresh data root: names, orientations, the session shortcuts, directories, the 5 s cache. */
export const MANIFEST_READS = defineScenario({
  id: 'pwa-static.manifest', group: 'pwa-static',
  description: 'GET /manifest.webmanifest on a fresh data root: the query\'s app name (pwa_name, app_name, appName) and orientation, the recent-session shortcuts of the resolved directory (header, query, the default; scoped, global fallback, filtered or not, paged), list failures, the 5 s cache per directory (hit at once after a list) and its lapse, HEAD, a remote principal',
  principals,
  environment: distEnvironment,
  fixture: (_root, _v, { home: armHome }) => {
    seedDist(path.join(armHome, 'dist'));
    for (const name of ['ws', 'ws2', 'ws3', 'ws4', 'ws5', 'ws6', 'ws7', 'ws8', 'sub', ...OWN]) fs.mkdirSync(path.join(armHome, name), { recursive: true });
    fs.writeFileSync(path.join(armHome, 'plain-file'), 'x');
  },
  steps: () => [
    step.exchange('fresh', get(MANIFEST)),
    step.exchange('pwa-name', get(`${MANIFEST}?pwa_name=%20%20My%20%20%20App%20`, { headers: own('n1') })),
    step.exchange('app-name-portrait', get(`${MANIFEST}?app_name=Other&orientation=portrait`, { headers: own('n2') })),
    step.exchange('appname-blank-landscape', get(`${MANIFEST}?appName=%20&orientation=landscape`, { headers: own('n3') })),
    step.exchange('name-array', get(`${MANIFEST}?pwa_name=a&pwa_name=b&app_name=Second`, { headers: own('n4') })),
    step.exchange('orientation-unknown', get(`${MANIFEST}?orientation=sideways`, { headers: own('n5') })),
    step.exchange('orientation-system', get(`${MANIFEST}?orientation=%20system%20`, { headers: own('n6') })),
    step.exchange('name-long', get(`${MANIFEST}?pwa_name=${encodeURIComponent(`${'Long name '.repeat(8)}end`)}`, { headers: own('n7') })),
    step.exchange('name-whitespace', get(`${MANIFEST}?pwa_name=%09A%0A%0AB%20`, { headers: own('n8') })),
    step.exchange('head', get(MANIFEST, { method: 'HEAD', headers: own('n9') })),
    step.exchange('header-dir', get(MANIFEST, { headers: [['X-OpenCode-Directory', '~/ws']] })),
    step.exchange('query-dir', get(`${MANIFEST}?directory=~/ws2`)),
    step.exchange('query-dir-array', get(`${MANIFEST}?directory=~/ws3&directory=~/ws`)),
    step.exchange('header-over-query', get(`${MANIFEST}?directory=~/ws`, { headers: [['X-OpenCode-Directory', '~/ws4']] })),
    // A folder that does not exist, then a file (not a directory): both the global key. One staged step, so the
    // second is sent the moment the first is answered: the cache's hit on every arm, whatever its pace.
    step.staged('dir-global', [['missing', get(MANIFEST, { headers: [['X-OpenCode-Directory', '~/nowhere']] })], ['file', get(MANIFEST, { headers: [['X-OpenCode-Directory', '~/plain-file']] })]], CACHE_HIT(['missing', 'file'])),
    step.exchange('dir-tilde', get(MANIFEST, { headers: [['X-OpenCode-Directory', '~/ws5']] })),
    step.exchange('dir-root', get(MANIFEST, { headers: [['X-OpenCode-Directory', '/']] })),
    // Blanks around a header value are not the value (HTTP strips them before any layer); the query keeps them.
    step.exchange('dir-spellings', get(`${MANIFEST}?directory=%20~/ws6/%20`)),
    step.exchange('list-host-500', get(MANIFEST, { headers: [['X-OpenCode-Directory', '~/ws7']] })),
    step.exchange('list-truncated', get(MANIFEST, { headers: [['X-OpenCode-Directory', '~/ws8']] })),
    step.pause('lapse', 5200),
    // After the lapse: the default directory listed again, then (staged: at once, the cache's hits) the home folder
    // spelt `~` (the same key), HEAD, and a remote principal.
    step.staged('expired', [['list', get(MANIFEST)], ['tilde', get(MANIFEST, { headers: [['X-OpenCode-Directory', '~']] })], ['head', get(MANIFEST, { method: 'HEAD' })], ['remote', get(MANIFEST, { principal: 'public-remote' })]], CACHE_HIT(['list', 'tilde', 'head', 'remote'])),
    step.exchange('post', { ...get(MANIFEST, { method: 'POST', tail: true }), headers: JSON_TYPE }),
  ],
  scripted: () => scriptOf([
    list('fresh', page(RICH), { directory: home() }),
    ...['pwa-name', 'app-name-portrait', 'appname-blank-landscape', 'name-array', 'orientation-unknown', 'orientation-system', 'name-long', 'name-whitespace', 'head'].map((stepId, index) => ownList(stepId, OWN[index])),
    // Scoped: nothing of ws (the host answers other folders); global: one row under ws.
    list('header-dir', page([session('ses_x', { directory: '/elsewhere' })]), { directory: home('ws') }),
    list('header-dir', page([session('ses_g1', { title: 'Global one', directory: home('ws/deep') }), session('ses_g2', { directory: home('wsx') })])),
    // Scoped empty, global with nothing of ws2: the global list unfiltered.
    list('query-dir', page([]), { directory: home('ws2') }),
    list('query-dir', page([session('ses_q1', { title: 'Unfiltered', directory: '/elsewhere', updated: TIME + 5 }), session('ses_q2', { directory: home('ws'), updated: TIME + 6 })])),
    // An answer that is not a page (502, with a status: an empty list), then the host failing (500: an empty list).
    list('query-dir-array', { status: 200, headers: JSON_TYPE, body: { data: 'rows' } }, { directory: home('ws3') }),
    list('query-dir-array', HOST_FAILED),
    // The header wins over the query; two pages (the cursor carries the directory).
    list('header-over-query', page([session('ses_p1', { directory: home('ws4'), updated: TIME + 1 })], 'cursor-2'), { directory: home('ws4'), pages: [['cursor-2', page([session('ses_p2', { directory: home('ws4'), updated: TIME + 2 })])]] }),
    // A directory that does not exist: the global key, the list without a directory.
    list('dir-global', page([session('ses_m1', { title: 'Global list', directory: '/elsewhere' })])),
    // A wrapper refusal without a status: the read fails, the shortcuts are empty and cached.
    list('dir-tilde', null, { refused: REFUSED(503, 'harness: refused without a status', { code: 'harness_refused' }) }),
    // The root folder: only sessions of / itself count; none, so the global list, and its rows unfiltered.
    list('dir-root', page([session('ses_r1', { directory: '/usr' })]), { directory: '/' }),
    list('dir-root', page([session('ses_r2', { title: 'Root global', directory: '/', updated: TIME + 3 }), session('ses_r3', { directory: '/usr' })])),
    // Directory spellings the filter normalises: a trailing slash, backslashes, surrounding blanks.
    list('dir-spellings', page([session('ses_s1', { title: 'Trailing', directory: (roots) => `${home('ws6')(roots)}/` }), session('ses_s2', { title: 'Backslashes', directory: (roots) => `${home('ws6')(roots).replace(/\//g, '\\')}\\deep\\` }), session('ses_s3', { title: 'Blanks', directory: (roots) => `  ${home('ws6')(roots)}  ` }), session('ses_s4', { directory: (roots) => `${home('ws6')(roots)}x` })]), { directory: home('ws6') }),
    list('list-host-500', HOST_FAILED, { directory: home('ws7') }),
    list('list-host-500', HOST_FAILED),
    // A list whose cursor never ends: the client stops at its page budget (V2_MAX_PAGES, 50) with the diagnostic
    // `opencode_client_list_truncated` (a hub event on `diagnostic`) and a 503, read as an empty list: the global list.
    list('list-truncated', page([], 'more-1'), { directory: home('ws8'), pages: Array.from({ length: 49 }, (_, index) => [`more-${index + 1}`, page(index === 48 ? [session('ses_t', { directory: home('ws8') })] : [], `more-${index + 2}`)]) }),
    list('list-truncated', page([session('ses_t2', { title: 'After the budget', directory: home('ws8'), updated: TIME + 7 })])),
    list('expired', page([session('ses_n1', { title: 'After the lapse', directory: home(), updated: TIME + 1 })]), { directory: home() }),
  ]),
  waivers: { post: TAIL_WAIVER },
});

/** The legacy settings every migration reads (lastDirectory, themes, collapsed projects, notifications, named tunnels, wide chat). */
const LEGACY_SETTINGS = {
  pwaAppName: '  Stored \t  Name  ',
  pwaOrientation: ' landscape ',
  lastDirectory: '/usr',
  homeDirectory: '~',
  approvedDirectories: ['~/approved', '/usr', '/usr', '', 7],
  pinnedDirectories: ['~', '/opt/x'],
  themeId: 'carbonfox-dark',
  themeVariant: 'dark',
  themeCatalogVersion: 2,
  collapsedProjects: ['gone', 'gone', ''],
  notifyOnQuestion: false,
  notificationTemplates: { completion: { title: '{agent_name} is ready', message: '{last_message}' }, error: { title: 'Custom', message: 'Kept' }, question: 'not a template' },
  namedTunnelHostname: ' HTTPS://Example.COM:8443/path ',
  namedTunnelToken: '  token  ',
  namedTunnelPresets: [{ id: ' p ', name: ' Preset ', hostname: 'a.example.com', originPort: 8080 }, { id: 'p', name: 'dup', hostname: 'b.example.com' }, { id: 'q', name: 'Q', hostname: 'A.example.com' }, { id: 'r', name: 'R', hostname: 'r.example.com', originPort: 80 }, null],
  namedTunnelPresetTokens: { ' p ': ' t1 ', q: '', 3: 'num' },
  namedTunnelSelectedPresetId: '  ',
  wideChatLayoutEnabled: true,
  typographySizes: { body: 14 },
  other: { kept: [1, 2.5, -0, 1e21, null] },
};

/** Stored names and orientations, every legacy migration, and a restart (a new process reads the migrated file). */
export const STORED_SETTINGS = defineScenario({
  id: 'pwa-static.stored-settings', group: 'pwa-static',
  description: 'the stored app name and orientation, read through every settings migration (a project made from lastDirectory, theme preferences and catalog, collapsed projects, notification defaults and templates, named tunnel keys, wide chat, persisted paths), the directory lastDirectory names, a second read of the migrated file, and a restart',
  principals,
  environment: distEnvironment,
  fixture: (root, _v, { home: armHome }) => { seedDist(path.join(armHome, 'dist')); writeJson(settingsFile(root), LEGACY_SETTINGS); },
  steps: () => [
    step.exchange('migrate', get(MANIFEST)),
    step.exchange('query-wins', get(`${MANIFEST}?pwa_name=Query&orientation=portrait`, { headers: [['X-OpenCode-Directory', '/usr/bin']] })),
    step.exchange('orientation-only', get(`${MANIFEST}?orientation=bogus`, { headers: [['X-OpenCode-Directory', '/usr/sbin']] })),
    step.restart('restart'),
    step.exchange('after-restart', get(MANIFEST)),
  ],
  scripted: () => scriptOf([
    list('migrate', page([session('ses_u1', { title: 'In usr', directory: '/usr/share', updated: TIME + 1 })]), { directory: '/usr' }),
    list('query-wins', page([session('ses_u3', { title: 'In bin', directory: '/usr/bin', updated: TIME + 3 })]), { directory: '/usr/bin' }),
    list('orientation-only', page([session('ses_u4', { title: 'In sbin', directory: '/usr/sbin', updated: TIME + 4 })]), { directory: '/usr/sbin' }),
    list('after-restart', page([session('ses_u2', { title: 'Again', directory: '/usr', updated: TIME + 2 })]), { directory: '/usr' }),
  ]),
});

/** Projects with legacy ids: storage, icons and orphan configs move to the deterministic ids. */
const PROJECT_SETTINGS = (root) => ({
  pwaAppName: 'Projects',
  pwaOrientation: 'portrait',
  projects: [
    { id: 'p1', path: '/usr/bin', label: ' Bin ', icon: ' i ', iconBackground: '#ABC', color: ' red ', addedAt: 5, lastOpenedAt: -1, sidebarCollapsed: false, iconImage: { mime: 'image/png', updatedAt: 3.7, source: 'custom' }, extra: 'dropped' },
    { id: 'p2', path: '/usr/lib/', iconImage: null, iconBackground: null, addedAt: 1.5 },
    { id: 'p1', path: '/usr/share' },
    { id: 'p3', path: '/usr/bin' },
    { id: '', path: '/usr/sbin' },
    { id: 'p5', path: '   ' },
    'junk',
    { id: projectId('/usr/libexec'), path: '/usr/libexec', iconImage: { mime: 'image/svg+xml', updatedAt: 9, source: 'auto' }, iconBackground: 'nothex' },
  ],
  activeProjectId: 'p2',
  collapsedProjects: ['p1', 'p9'],
  notifyOnSubtasks: true, notifyOnCompletion: false, notifyOnPlanReady: false, notifyOnError: false, notifyOnQuestion: true, notifyOnPermission: false,
  notificationTemplates: { completion: { title: 'c', message: 'c' }, planReady: { title: 'p', message: 'p' }, error: { title: 'e', message: 'e' }, question: { title: 'q', message: 'q' }, permission: { title: 'x', message: 'x' }, subtask: { title: 's', message: 's' } },
  lightThemeId: 'onedarkpro-light', darkThemeId: 'onedarkpro-dark', themeCatalogVersion: 3,
  approvedDirectories: [path.join(root, 'kept')],
});
const ICON_PNG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 1, 2, 3]);
function seedProjects(root) {
  writeJson(settingsFile(root), PROJECT_SETTINGS(root));
  const projects = path.join(root, 'projects');
  const bin = projectId('/usr/bin');
  writeJson(path.join(projects, 'p1.json'), { projectNotes: 'old notes', 'setup-worktree': ['cp $ROOT_PROJECT_PATH/.env .', ''], projectTodos: [{ id: 't0' }, { id: 't1', text: 'old' }], projectPlanFiles: [{ id: 'a', path: ` ${path.join(projects, 'p1', 'plans', 'a.md')}` }, { path: path.join(projects, 'p1', 'plans', 'b.md') }, { id: 'c', path: '/elsewhere/c.md' }, 'junk'], projectActionsPrimaryId: ' ', projectActions: [{ id: 'run' }] });
  writeJson(path.join(projects, 'p1', 'plans', 'a.md'), '# a\n');
  writeJson(path.join(projects, 'p1', 'plans', 'nested', 'n.md'), '# n\n');
  writeJson(path.join(projects, `${bin}.json`), { projectTodos: [{ id: 't1', text: 'new' }, { id: 't2' }], projectActionsPrimaryId: 'run', 'setup-worktree': ['cp $ROOT_PROJECT_PATH/.env .', 'npm ci'] });
  writeJson(path.join(projects, bin, 'plans', 'a.md'), '# kept target\n');
  fs.mkdirSync(path.join(projects, 'p2', 'empty'), { recursive: true });
  // Orphans: one matched by its basename (lib), one by a command naming bin, one empty, one unmatched, a canonical name, a text file.
  writeJson(path.join(projects, 'orphan-lib.json'), { 'setup-worktree': ['cd LIB && make'], projectNotes: 'orphan notes' });
  writeJson(path.join(projects, 'orphan-lib', 'plans', 'x.md'), '# x\n');
  writeJson(path.join(projects, 'orphan-bin.json'), { projectActions: [{ id: 'o1', name: 'Run', command: '${ROOT_WORKTREE_PATH}/bin/true' }] });
  writeJson(path.join(projects, 'orphan-empty.json'), { projectNotes: '  ', projectTodos: [] });
  writeJson(path.join(projects, 'orphan-none.json'), { projectTodos: [{ id: 'x' }] });
  writeJson(path.join(projects, 'orphan-both.json'), { 'setup-worktree': ['cp bin lib'] });
  writeJson(path.join(projects, 'path_zzz.json'), { projectNotes: 'canonical name: never an orphan' });
  writeJson(path.join(projects, 'notes.txt'), 'not json\n');
  // Icons: p1 in the manifest (moved to the new id), p2 by the legacy file name only, the libexec entry's file missing.
  const icons = path.join(root, 'project-icons');
  fs.mkdirSync(icons, { recursive: true });
  fs.writeFileSync(path.join(icons, `${iconBase('p1')}.png`), ICON_PNG);
  fs.writeFileSync(path.join(icons, `${iconBase('p2')}.svg`), '<svg/>');
  fs.writeFileSync(path.join(icons, `${iconBase('p2')}.webp`), 'webp');
  fs.writeFileSync(path.join(icons, `${iconBase(projectId('/usr/lib'))}.webp`), 'existing');
  writeJson(path.join(icons, 'manifest.json'), { version: 1, icons: [
    { projectId: 'p1', projectPath: '/usr/bin', mime: 'image/png', source: 'custom', updatedAt: TIME + 0.4, fileName: `${iconBase('p1')}.png` },
    { projectId: projectId('/usr/libexec'), projectPath: '/usr/libexec', mime: 'image/svg+xml', source: 'auto', updatedAt: TIME, fileName: `${iconBase(projectId('/usr/libexec'))}.svg` },
  ] });
}
export const PROJECTS = defineScenario({
  id: 'pwa-static.projects', group: 'pwa-static',
  description: 'projects with legacy ids: sanitised, collapsed, moved to their deterministic ids (configs merged, storage moved, plan paths remapped), their icons moved and reconciled with the icon manifest, orphan configs recovered by basename or command, the active project\'s directory, a second read, and a restart (orphan recovery runs once per process)',
  principals,
  environment: distEnvironment,
  fixture: (root, _v, { home: armHome }) => { seedDist(path.join(armHome, 'dist')); seedProjects(root); },
  steps: () => [
    step.exchange('migrate', get(MANIFEST)),
    step.exchange('stable', get(MANIFEST, { headers: [['X-OpenCode-Directory', '/usr/bin']] })),
    step.restart('restart'),
    step.exchange('after-restart', get(MANIFEST)),
  ],
  scripted: () => scriptOf([
    list('migrate', page([session('ses_l1', { title: 'Lib', directory: '/usr/lib', updated: TIME + 1 })]), { directory: '/usr/lib' }),
    list('stable', page([]), { directory: '/usr/bin' }),
    list('stable', page([])),
    list('after-restart', page([session('ses_l2', { title: 'Lib again', directory: '/usr/lib/x', updated: TIME + 2 })]), { directory: '/usr/lib' }),
  ]),
});

/** Settings files the reader cannot use, temporary files the sweep removes, and an icon manifest that fails the read. */
function brokenScenario(id, description, seed, script, steps = null) {
  return defineScenario({
    id: `pwa-static.${id}`, group: 'pwa-static', description, principals, environment: distEnvironment,
    fixture: (root, _v, { home: armHome }) => { seedDist(path.join(armHome, 'dist')); seed(root, armHome); },
    steps: () => steps ?? [step.exchange('read', get(MANIFEST)), step.exchange('again', get(`${MANIFEST}?orientation=portrait`, { headers: [['X-OpenCode-Directory', '/usr/share']] }))],
    scripted: () => scriptOf([...script, againList]),
  });
}
/** The second read of a broken scenario names /usr/share (its own cache key): the settings are read again, the list is its own. */
const againList = list('again', page([session('ses_again', { title: 'Again', directory: '/usr/share', updated: TIME })]), { directory: '/usr/share' });
const homeList = (stepId) => list(stepId, page([session('ses_h', { title: 'Home', directory: home(), updated: TIME })]), { directory: home() });
const globalList = (stepId) => list(stepId, page([session('ses_g', { title: 'Global', directory: '/elsewhere', updated: TIME })]));
export const BROKEN = [
  brokenScenario('settings-invalid', 'a settings file that is not JSON: read as empty and replaced by the migrated settings', (root) => writeJson(settingsFile(root), '{"pwaAppName": "Broken",'), [homeList('read')]),
  brokenScenario('settings-array', 'a settings file holding an array: an object to the reader, its items spread into the migrated settings', (root) => writeJson(settingsFile(root), '["a", {"pwaAppName": "In array"}]'), [homeList('read')]),
  brokenScenario('settings-null', 'a settings file holding null: read as empty', (root) => writeJson(settingsFile(root), 'null'), [homeList('read')]),
  brokenScenario('settings-folder', 'a settings path that is a folder: the read is empty, the write fails, the manifest falls back to the defaults and the global list', (root) => fs.mkdirSync(settingsFile(root), { recursive: true }), [globalList('read'), globalList('again')].slice(0, 1)),
  brokenScenario('icon-manifest-invalid', 'an icon manifest of another version: the migrated read fails, nothing is written, the defaults and the global list answer', (root) => {
    writeJson(settingsFile(root), { pwaAppName: 'Not read', projects: [{ id: projectId('/usr'), path: '/usr' }] });
    writeJson(path.join(root, 'project-icons', 'manifest.json'), { version: 2, icons: [] });
  }, [globalList('read')]),
  brokenScenario('icon-manifest-entry', 'an icon manifest with an entry that does not normalise (a file name of another type): the read fails', (root) => {
    writeJson(settingsFile(root), { projects: [{ id: projectId('/usr'), path: '/usr' }] });
    writeJson(path.join(root, 'project-icons', 'manifest.json'), { version: 1, icons: [{ projectId: 'x', projectPath: '/usr', mime: 'image/png', source: 'auto', updatedAt: 1, fileName: 'x.svg' }] });
  }, [globalList('read')]),
  brokenScenario('orphan-invalid', 'an orphan project config that is not JSON: orphan recovery fails and is skipped, the migration goes on', (root) => {
    writeJson(settingsFile(root), { projects: [{ id: 'old', path: '/usr' }], activeProjectId: 'missing' });
    writeJson(path.join(root, 'projects', 'bad.json'), '{');
    writeJson(path.join(root, 'projects', 'old.json'), { projectNotes: 'moved' });
  }, [list('read', page([]), { directory: '/usr' }), list('read', page([]))]),
  brokenScenario('stale-temporary', 'settings temporary files: one older than a day is swept once per process, a fresh one and a folder are kept', (root) => {
    writeJson(settingsFile(root), { pwaAppName: 'Swept', lastDirectory: '/nowhere-devryan-harness', activeProjectId: 'none' });
    for (const name of ['settings.json.tmp-1-1-old', 'settings.json.tmp-2-2-new', 'other.tmp-1-1-old']) writeJson(path.join(root, name), '{}');
    for (const name of ['settings.json.tmp-1-1-old', 'other.tmp-1-1-old']) fs.utimesSync(path.join(root, name), MTIME, MTIME);
    fs.mkdirSync(path.join(root, 'settings.json.tmp-dir'));
  }, [globalList('read')]),
];

/** Static files: types, Cache-Control per file, ranges, conditionals, redirects, dotfiles, traversal, the index fallback, the tail. */
function staticSteps() {
  const steps = [];
  const open = [];
  const add = (id, target, options = {}) => { steps.push(step.exchange(id, get(target, options))); if (options.tail) open.push([id, TAIL_WAIVER]); if (options.edge) open.push([id, EDGE_WAIVER]); };
  // In the product devryan-edge answers /robots.txt before the server (front.rs, X4c); here the group serves dist's file.
  add('txt', '/robots.txt');
  for (const [id, target] of [['root', '/'], ['index', '/index.html'], ['sw', '/sw.js'], ['sw-query', '/sw.js?v=1'], ['asset-js', '/assets/app.js'], ['asset-css', '/assets/app.css'], ['asset-svg', '/assets/logo.svg'],
    ['asset-woff2', '/assets/font.woff2'], ['asset-map', '/assets/app.js.map'], ['asset-wasm', '/assets/data.wasm'], ['favicon', '/favicon.ico'], ['png', '/pwa-192.png'], ['jpeg', '/photo.jpeg'],
    ['webmanifest', '/site.webmanifest'], ['json', '/data.json'], ['htm', '/page.htm'], ['xml', '/feed.xml'], ['no-extension', '/README'], ['unknown-extension', '/file.unknownext'], ['double-extension', '/archive.tar.gz'],
    ['upper-extension', '/UPPER.JS'], ['space', '/space%20name.txt'], ['unicode', '/unicod%C3%A9.txt'], ['unicode-nfd', '/unicode%CC%81.txt'], ['encoded-letter', '/%61ssets/app.js'], ['symlink', '/link.txt'], ['symlink-dangling', '/dangling.txt'],
    ['symlink-dir', '/linkdir/page.html'], ['dotfile', '/.hidden'], ['dot-folder', '/.well-known/security.txt'], ['docs-redirect', '/docs'], ['docs-redirect-query', '/docs?x=1&y=%20'], ['docs-index', '/docs/'], ['docs-page', '/docs/page.html'],
    ['empty-redirect', '/empty'], ['empty-dir', '/empty/'], ['deep-link', '/settings/deep/link'], ['deep-link-query', '/s?session=abc'], ['upper-path', '/INDEX.HTML'], ['traversal-encoded', '/%2e%2e/%2e%2e/etc/hosts'],
    ['traversal-inner', '/assets/../sw.js'], ['malformed-escape', '/%E0%A4%A'], ['null-byte', '/a%00b'], ['encoded-slash', '/assets%2fapp.js'], ['double-slash', '//index.html'], ['long-name', `/${'n'.repeat(300)}`]]) add(id, target);
  for (const [id, target] of [['missing-js', '/nothing.js'], ['missing-png', '/deep/link.png'], ['missing-map', '/x.map'], ['api-prefix', '/apiary'], ['file-trailing-slash', '/sw.js/'], ['traversal-js', '/../x.js'], ['traversal', '/../package.json'], ['backslash', '/assets\\app.js']]) add(id, target, { tail: true });
  // Under /api the edge attaches the local administrator; the dist folder has no api/ file, so the group passes it on.
  add('api', '/api/nothing', { tail: true, principal: 'local-admin' });
  const js = '/assets/app.js';
  const conditional = [
    ['head', js, [], 'HEAD'],
    ['range-start', js, [['Range', 'bytes=0-3']]], ['range-suffix', js, [['Range', 'bytes=-5']]], ['range-open', js, [['Range', 'bytes=10-']]], ['range-past-end', js, [['Range', 'bytes=0-99999']]],
    ['range-unsatisfiable', js, [['Range', 'bytes=9999-']]], ['range-multiple', js, [['Range', 'bytes=0-1,3-4']]], ['range-overlapping', js, [['Range', 'bytes=0-5,2-8']]], ['range-other-unit', js, [['Range', 'items=0-1']]], ['range-malformed', js, [['Range', 'bytes=x-y']]],
    ['if-range-etag', js, [['Range', 'bytes=0-3'], ['If-Range', etagOf('assets/app.js')]]], ['if-range-stale', js, [['Range', 'bytes=0-3'], ['If-Range', 'W/"stale"']]], ['if-range-date', js, [['Range', 'bytes=0-3'], ['If-Range', LAST_MODIFIED]]],
    ['if-range-old-date', js, [['Range', 'bytes=0-3'], ['If-Range', 'Thu, 01 Jan 1970 00:00:00 GMT']]],
    ['if-none-match-fresh', js, [['If-None-Match', etagOf('assets/app.js')]]], ['if-none-match-list', js, [['If-None-Match', `"x", ${etagOf('assets/app.js')}`]]], ['if-none-match-star', js, [['If-None-Match', '*']]],
    ['if-none-match-stale', js, [['If-None-Match', 'W/"stale"']]], ['if-none-match-no-cache', js, [['If-None-Match', etagOf('assets/app.js')], ['Cache-Control', 'no-cache']]],
    ['if-modified-since-later', js, [['If-Modified-Since', 'Fri, 01 Jan 2100 00:00:00 GMT']]], ['if-modified-since-earlier', js, [['If-Modified-Since', 'Thu, 01 Jan 1970 00:00:00 GMT']]],
    ['if-modified-since-equal', '/sw.js', [['If-Modified-Since', LAST_MODIFIED]]], ['if-modified-since-bad', js, [['If-Modified-Since', 'not a date']]],
    ['if-match-fails', js, [['If-Match', '"other"']]], ['if-match-star', js, [['If-Match', '*']]], ['if-match-weak', js, [['If-Match', etagOf('assets/app.js')]]], ['if-unmodified-since-past', js, [['If-Unmodified-Since', 'Thu, 01 Jan 1970 00:00:00 GMT']]],
    ['if-unmodified-since-future', js, [['If-Unmodified-Since', 'Fri, 01 Jan 2100 00:00:00 GMT']]],
    ['index-range', '/deep/link', [['Range', 'bytes=0-9']]], ['index-fresh', '/deep/link', [['If-None-Match', etagOf('index.html')]]], ['index-head', '/deep/link', [], 'HEAD'], ['index-if-match', '/deep/link', [['If-Match', '"other"']]],
    ['gzip', js, [['Accept-Encoding', 'gzip']]],
  ];
  for (const [id, target, headers, method = 'GET'] of conditional) add(id, target, { headers, method });
  for (const [id, target, method] of [['post-root', '/', 'POST'], ['put-file', '/sw.js', 'PUT'], ['delete-file', '/sw.js', 'DELETE'], ['options-file', '/sw.js', 'OPTIONS'], ['patch-deep', '/deep/link', 'PATCH']]) add(id, target, { method, tail: true });
  add('remote', '/', { principal: 'public-remote' });
  add('remote-file', '/sw.js', { principal: 'public-remote' });
  // A remote client route: the tunnel boundary (lib/tunnels/access-control.js) passes only /, /assets/…, /favicon.ico,
  // /manifest.webmanifest and /sw.js of a remote GET to the groups; it answers the rest 401 itself.
  add('remote-route', '/deep/link', { principal: 'public-remote', edge: true });
  return { steps, open };
}
const STATIC = staticSteps();
export const STATIC_FILES = defineScenario({
  id: 'pwa-static.static', group: 'pwa-static',
  description: 'the dist folder\'s files: content types, the Cache-Control of each kind of file, links, dotfiles, folders (redirects and indexes), traversal and spellings, ranges and conditionals, HEAD, the index.html fallback for client routes, and what goes on to the tail (asset extensions, /api, other methods)',
  principals,
  environment: distEnvironment,
  fixture: (_root, _v, { home: armHome }) => { seedDist(path.join(armHome, 'dist')); fs.writeFileSync(path.join(armHome, 'package.json'), '{"outside":true}\n'); },
  steps: () => staticSteps().steps,
  waivers: Object.fromEntries(STATIC.open),
});

/** No dist folder: the client-route GETs answer 404 with a text, and the manifest route is not registered. */
export const NO_DIST = defineScenario({
  id: 'pwa-static.no-dist', group: 'pwa-static',
  description: 'DEVRYAN_DIST_DIR naming no folder: GETs of client routes (the manifest path among them) answer 404 with a text; asset extensions, /api and other methods go on to the tail',
  principals,
  environment: ({ home: armHome }) => ({ DEVRYAN_DIST_DIR: `${path.join(armHome, 'no-dist')} \t ` }),
  fixture: () => {},
  steps: () => [
    step.exchange('root', get('/')),
    step.exchange('manifest', get(MANIFEST)),
    step.exchange('deep', get('/a/b?c=d')),
    step.exchange('head', get('/', { method: 'HEAD' })),
    // The request forms of the 404 route (a 404 is never fresh: no conditional form answers 304).
    step.exchange('stale', get('/a', { headers: [['If-None-Match', 'W/"stale"']] })),
    step.exchange('no-cache', get('/a', { headers: [['If-None-Match', '*'], ['Cache-Control', 'no-cache']] })),
    step.exchange('if-modified-since', get('/a', { headers: [['If-Modified-Since', 'Fri, 01 Jan 2100 00:00:00 GMT']] })),
    step.exchange('gzip', get('/a', { headers: [['Accept-Encoding', 'gzip']] })),
    step.exchange('malformed-json', { ...get('/a', { headers: JSON_TYPE, edge: true }), body: MALFORMED }),
    step.exchange('asset', get('/sw.js', { tail: true })),
    step.exchange('api', get('/api/x', { tail: true })),
    step.exchange('post', get('/', { method: 'POST', tail: true })),
  ],
  waivers: { ...Object.fromEntries(['asset', 'api', 'post'].map((id) => [id, TAIL_WAIVER])), 'malformed-json': EDGE_WAIVER },
});

/**
 * DEVRYAN_DIST_DIR unset: the checkout's own packages/web/dist (read only: a client route and the manifest). A blank
 * or relative value is a location the isolation guard refuses (arm-environment.mjs keeps only absolute places inside
 * the arm's own roots), so trimming to nothing and resolving against the working directory are judged only through
 * the unset variable and a value with trailing blanks.
 */
export const CHECKOUT_DIST = defineScenario({
  id: 'pwa-static.checkout-dist', group: 'pwa-static',
  description: 'DEVRYAN_DIST_DIR unset: the dist folder beside the server (packages/web/dist of the checkout, read only), its index.html for a client route and the manifest',
  principals,
  fixture: () => {},
  steps: () => [step.exchange('client-route', get('/projects/x', { headers: [['If-None-Match', 'W/"stale"']] })), step.exchange('manifest', get(MANIFEST))],
  scripted: () => scriptOf([homeList('manifest')]),
});

/**
 * The request forms of the census (coverage-census.mjs FORMS) on the manifest route and the client-route fallback:
 * spellings, query strings, conditionals and Accept-Encoding. Each read of the manifest lists the sessions of a folder
 * of its own.
 */
function formSteps() {
  const steps = [];
  const open = [];
  const add = (id, target, options = {}) => { steps.push(step.exchange(id, { ...get(target, options), ...(options.body ? { body: options.body } : {}) })); if (options.tail) open.push([id, TAIL_WAIVER]); if (options.edge) open.push([id, EDGE_WAIVER]); };
  add('manifest', MANIFEST);
  // Each form the manifest route takes reads a folder of its own (FORM_DIRS): no read leans on another's cache.
  add('manifest-trailing-slash', `${MANIFEST}/`, { headers: own('n1') });
  add('manifest-letter-case', '/MANIFEST.WEBMANIFEST', { headers: own('n2') });
  add('manifest-literal-encoded', '/manifest.webm%61nifest');
  add('manifest-empty-segment', `/${MANIFEST}`);
  add('manifest-fresh', MANIFEST, { headers: [...own('n3'), ['If-None-Match', '*']] });
  add('manifest-stale', MANIFEST, { headers: [...own('n4'), ['If-None-Match', 'W/"stale"']] });
  add('manifest-no-cache', MANIFEST, { headers: [...own('n5'), ['If-None-Match', '*'], ['Cache-Control', 'no-cache']] });
  add('manifest-if-modified-since', MANIFEST, { headers: [...own('n6'), ['If-Modified-Since', 'Fri, 01 Jan 2100 00:00:00 GMT']] });
  add('manifest-gzip', MANIFEST, { headers: [...own('n7'), ['Accept-Encoding', 'gzip, br']] });
  // A JSON body that does not parse: the edge's shared JSON parser (every path) answers 400 before any group.
  add('manifest-malformed-json', MANIFEST, { headers: JSON_TYPE, body: MALFORMED, edge: true });
  add('manifest-options', MANIFEST, { method: 'OPTIONS', tail: true });
  add('manifest-delete', MANIFEST, { method: 'DELETE', tail: true });
  add('route-trailing-slash', '/client/route/');
  add('route-letter-case', '/Client/Route');
  add('route-query', '/client/route?x=1');
  add('route-literal-encoded', '/client/r%6Fute');
  add('route-empty-segment', '/client//route');
  add('route-fresh', '/client/route', { headers: [['If-None-Match', etagOf('index.html')]] });
  add('route-stale', '/client/route', { headers: [['If-None-Match', 'W/"stale"']] });
  add('route-no-cache', '/client/route', { headers: [['If-None-Match', etagOf('index.html')], ['Cache-Control', 'no-cache']] });
  add('route-if-modified-since', '/client/route', { headers: [['If-Modified-Since', 'Fri, 01 Jan 2100 00:00:00 GMT']] });
  add('route-gzip', '/client/route', { headers: [['Accept-Encoding', 'gzip']] });
  add('route-malformed-json', '/client/route', { headers: JSON_TYPE, body: MALFORMED, edge: true });
  add('route-options', '/client/route', { method: 'OPTIONS', tail: true });
  return { steps, open };
}
const FORM_DIRS = [['manifest-trailing-slash', 'n1'], ['manifest-letter-case', 'n2'], ['manifest-fresh', 'n3'], ['manifest-stale', 'n4'], ['manifest-no-cache', 'n5'], ['manifest-if-modified-since', 'n6'], ['manifest-gzip', 'n7']];
const FORMS = formSteps();
export const REQUEST_FORMS = defineScenario({
  id: 'pwa-static.request-forms', group: 'pwa-static',
  description: 'every request form of the census on the manifest route and the client-route fallback: spellings, query strings, conditionals, Accept-Encoding and methods no route takes',
  principals,
  environment: distEnvironment,
  fixture: (_root, _v, { home: armHome }) => { seedDist(path.join(armHome, 'dist')); for (const name of OWN) fs.mkdirSync(path.join(armHome, name), { recursive: true }); },
  steps: () => formSteps().steps,
  scripted: () => scriptOf([homeList('manifest'), ...FORM_DIRS.map(([stepId, name]) => ownList(stepId, name))]),
  waivers: Object.fromEntries(FORMS.open),
});

export const SCENARIOS = Object.freeze([MANIFEST_READS, STORED_SETTINGS, PROJECTS, ...BROKEN, STATIC_FILES, NO_DIST, CHECKOUT_DIST, REQUEST_FORMS]);

/** The census waivers (coverage-census.mjs): items of the group no scenario can exercise, each with why. */
const waive = (reason, ids) => Object.fromEntries(ids.map((id) => [id, { reason }]));
const SHORTCUTS = 'pwa-manifest-routes.js:registerPwaManifestRoute>getRecentPwaSessionShortcuts';
export const CENSUS_WAIVERS = Object.freeze({
  ...waive('unreachable through the gen-2 client: sessions.list answers an array of projected sessions (v2/projection/sessions.js toV1SessionList: a row that is not a record or has no non-empty string id is dropped; toV1Session gives every session a string directory and a time record whose created and updated are finite numbers), so the manifest never meets a non-array, a non-object item, an id that is not a string or empty, a missing time, or a time that is not a number', [
    `${SHORTCUTS}>toFiniteNumber:else if (typeof value === 'number' && Number.isFinite(value)) (no else)`,
    `${SHORTCUTS}>toFiniteNumber:decides typeof value === 'number' (operand 1 of && chain typeof value === 'number' && Number.isFinite(valu…~528140a8)`,
    `${SHORTCUTS}>toFiniteNumber:then if (typeof value === 'string' && value.trim().length > 0)`,
    `${SHORTCUTS}>toFiniteNumber:else if (typeof value === 'string' && value.trim().length > 0) (no else)`,
    `${SHORTCUTS}>toFiniteNumber:decides typeof value === 'string' (operand 1 of && chain typeof value === 'string' && value.trim().length …~0f4a79ab)`,
    `${SHORTCUTS}>toFiniteNumber:reached value.trim().length > 0 (operand 2 of && chain typeof value === 'string' && value.trim().length …~0f4a79ab)`,
    `${SHORTCUTS}>toFiniteNumber:then if (Number.isFinite(parsed))`,
    `${SHORTCUTS}>toFiniteNumber:else if (Number.isFinite(parsed)) (no else)`,
    `${SHORTCUTS}>normalizeDirectory:then if (typeof value !== 'string')`,
    `${SHORTCUTS}>sessionUpdatedAt:false session && typeof session.time === 'object' : null`,
    `${SHORTCUTS}>sessionUpdatedAt:decides session (operand 1 of && chain session && typeof session.time === 'object')`,
    `${SHORTCUTS}>sessionUpdatedAt:decides toFiniteNumber(time?.created) (operand 2 of ?? chain toFiniteNumber(time?.updated) ?? toFiniteNumber(t…~3be78982)`,
    `${SHORTCUTS}>sessionUpdatedAt:reached 0 (operand 3 of ?? chain toFiniteNumber(time?.updated) ?? toFiniteNumber(t…~3be78982)`,
    `${SHORTCUTS}>listSessions:false Array.isArray(sessions) : []`,
    `${SHORTCUTS}:then if (!item || typeof item !== 'object')`,
    `${SHORTCUTS}:decides !item (operand 1 of || chain !item || typeof item !== 'object')`,
    `${SHORTCUTS}:false typeof item.id === 'string' : ''`,
    `${SHORTCUTS}:decides !id (operand 1 of || chain !id || seen.has(id))`,
  ]),
  'form conditional-fresh GET /^(?!\\/api|.*\\.(js|css|svg|png|jpg|jpeg|gif|ico|woff|woff2|ttf|eot|map)).*$/ (line 75)': { reason: 'unreachable: the route without a dist folder answers 404, and Express answers 304 only for a 2xx answer (a 404 is never fresh); the conditional forms that apply are no-dist/stale, no-cache and if-modified-since' },
  [`${SHORTCUTS}>filterSessionsByDirectory:then if (!normalizedDirectory)`]: { reason: 'unreachable: the filter is only called with the preferred directory, which resolveProjectDirectory answers as an absolute, resolved path (never blank)' },
  'static-routes-runtime.js:createStaticRoutesRuntime>registerStaticRoutes>setHeaders:then if (typeof filePath !== \'string\')': { reason: 'unreachable: serve-static calls setHeaders with the path send resolved, always a string' },
  "static-routes-runtime.js:createStaticRoutesRuntime>registerStaticRoutes>GET /^(?!\\/api|.*\\.(js|css|svg|png|jpg|jpeg|gif|ico|woff|woff2|ttf|eot|map)).*$/ handler:answer res.sendFile(path.join(distPath, 'index.html'))": { reason: 'not attributable by stack: send writes the answer of res.sendFile after its own fs.stat callback, when no frame of the group file is on the stack (the tap gives those writes to the group as package send, groups.mjs groupPackages); the answer is judged by the passed rows that serve index.html for a client route (static/deep-link, static/root, request-forms/route-*)' },
});

/** The errors a write call can meet (census `error` items): the group writes nothing itself. */
export const CENSUS_ERRORS = Object.freeze([]);
