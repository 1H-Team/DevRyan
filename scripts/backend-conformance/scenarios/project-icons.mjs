// The scenarios of the project-icons group (BH17): the four routes of packages/web/server/lib/opencode/
// project-icon-routes.js (GET, PUT and DELETE /api/projects/:projectId/icon, POST /api/projects/:projectId/icon/discover)
// and the icon store of project-icon-store.js, as feature-routes-runtime.js registers them, with the server's settings
// runtime, the fs search runtime and the disabled multi-user runtime composed as application.js composes them
// (project-icons-composition.mjs).
//
// What the group does:
//   - GET: the project from the migrated settings (readSettingsFromDiskMigrated: the settings migrations, which
//     reconcile the projects with the icon manifest), its icon file (the manifest's, then the one its metadata's type
//     names, then every other type), an SVG themed by `theme` and `iconColor` (a style element after the opening tag);
//   - PUT: a data URL (PNG, JPEG or SVG, at most 5 MB) written through the icon store (a temporary file, a backup of
//     the file it replaces, the manifest, then the settings through persistSettings; any failure rolls them back);
//   - DELETE: the manifest entry and the settings metadata removed, then every icon file of the project;
//   - discover: the project folder searched for a favicon (the fs search runtime, gitignore not consulted: no Git is
//     started), the shortest path taken, written as PUT writes (`source: 'auto'`), unless a custom icon is present and
//     `force` is not true.
//
// A project's id is `path_` and its path in base64url, and its icon files are named by the id's SHA-1, so a project
// path under an arm's HOME or data root would give each arm another id and other file names, which no rule pairs. The
// projects these routes only name (GET, PUT, DELETE) are system folders, the same path on every arm (/usr/bin, ...: the
// routes never read them). The projects discover searches are folders of the scenario's shared folder (shared.mjs,
// BH17): one tree, at one path, that every arm reads and none may change. Times the group writes (an icon's updatedAt,
// a project made from lastDirectory) are rule W (closure.mjs).
//
// Principal classes: as for the other groups. Managed principals need the Supabase-backed runtime the reference does
// not run (waived principal-unavailable); a remote request is refused by the edge.
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';
import { PRINCIPALS, defineScenario, jsonBody, rawBody, step } from '../scenario.mjs';

const principals = Object.fromEntries(['local-admin', 'managed-admin', 'managed-developer', 'remote-unauthenticated'].map((name) => [name, PRINCIPALS[name]]));
const JSON_TYPE = [['Content-Type', 'application/json']];
const MANAGED_WAIVER = { outcome: 'inconclusive', checks: ['principal-unavailable'], reason: 'managed principals need the Supabase-backed runtime, which the reference group host does not run (design §6, pilot scope; inventory B12); for them the multi-user runtime resolves managed projects (resolveManagedProject)' };
const EDGE_WAIVER = { outcome: 'inconclusive', checks: ['edge-exchange'], reason: 'an edge exchange: the edge answers it before the group (design §2.1); it is compared reference against reference only, and no candidate is sent it' };
const TAIL_WAIVER = { outcome: 'inconclusive', checks: ['tail-exchange'], reason: 'a tail exchange: a method or spelling no route of the group takes, answered by what the server composes after the group (the group host\'s stand-in); compared reference against reference only, and no candidate is sent it' };

// ------------------------------------------------------------------ projects, files and the manifest
/** The deterministic project id of a path (lib/projects/project-id.js). */
export const projectId = (projectPath) => `path_${Buffer.from(projectPath.replace(/\\/g, '/').replace(/\/+$/g, '') || projectPath, 'utf8').toString('base64url')}`;
/** The base name of a project's icon files (the SHA-1 of its id). */
export const iconBase = (id) => `project-${crypto.createHash('sha1').update(id).digest('hex')}`;
const TIME = 1_700_000_000_000;
const settingsFile = (root) => path.join(root, 'settings.json');
const iconsDir = (root) => path.join(root, 'project-icons');
const writeFile = (file, bytes, mode = null) => { fs.mkdirSync(path.dirname(file), { recursive: true }); fs.writeFileSync(file, bytes); if (mode !== null) fs.chmodSync(file, mode); };
const writeJson = (file, value) => writeFile(file, typeof value === 'string' ? value : JSON.stringify(value, null, 2));
const iconFile = (root, projectPath, extension) => path.join(iconsDir(root), `${iconBase(projectId(projectPath))}.${extension}`);
const entry = (projectPath, mime, extension, { source = 'custom', updatedAt = TIME, id = projectId(projectPath) } = {}) => ({ projectId: id, projectPath, mime, source, updatedAt, fileName: `${iconBase(id)}.${extension}` });
const project = (projectPath, extra = {}) => ({ id: projectId(projectPath), path: projectPath, addedAt: 1, lastOpenedAt: 2, ...extra });

export const PNG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52]);
const JPEG = Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0, 16, 0x4a, 0x46, 0x49, 0x46, 0]);
const ICO = Buffer.from([0, 0, 1, 0, 1, 0, 16, 16]);
const WEBP = Buffer.concat([Buffer.from('RIFF'), Buffer.from([12, 0, 0, 0]), Buffer.from('WEBPVP8 ')]);
const SVG = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M0 0h16v16H0z" fill="currentColor"/></svg>\n';
const dataUrl = (mime, bytes) => `data:${mime};base64,${Buffer.from(bytes).toString('base64')}`;

const ROUTE = '/api/projects/:projectId/icon';
const DISCOVER_ROUTE = '/api/projects/:projectId/icon/discover';
const iconPath = (projectPath) => `/api/projects/${projectId(projectPath)}/icon`;
const discoverPath = (projectPath) => `${iconPath(projectPath)}/discover`;
const get = (target, { headers = [], principal = 'local-admin', method = 'GET', edge = false, tail = false } = {}) => ({ method, target, headers, body: null, principal, edge, tail });
const put = (target, body, { headers = JSON_TYPE, principal = 'local-admin', edge = false, tail = false } = {}) => ({ method: 'PUT', target, headers, body: body === null ? null : (Buffer.isBuffer(body) || typeof body === 'string' ? rawBody(body) : jsonBody(body)), principal, edge, tail });
const del = (target, { headers = [], principal = 'local-admin', edge = false, tail = false, body = null } = {}) => ({ method: 'DELETE', target, headers, body, principal, edge, tail });
const discover = (target, body = null, { headers = body === null ? [] : JSON_TYPE, principal = 'local-admin', edge = false, tail = false } = {}) => ({ method: 'POST', target, headers, body: body === null ? null : (typeof body === 'string' || Buffer.isBuffer(body) ? rawBody(body) : jsonBody(body)), principal, edge, tail });
/** The waivers of a scenario's steps: an edge step's or a tail step's, by what the step says. */
const waiversOf = (steps, extra = {}) => ({ ...Object.fromEntries(steps.filter((item) => item.kind === 'exchange' && (item.request.edge || item.request.tail)).map((item) => [item.id, item.request.tail ? TAIL_WAIVER : EDGE_WAIVER])), ...extra });

// ------------------------------------------------------------------ reads
const READ_PROJECTS = {
  png: '/usr/bin', svg: '/usr/lib', none: '/usr/share', webpMeta: '/usr/sbin', jpgMeta: '/usr/libexec', byExtension: '/usr/local',
  noSvgTag: '/opt/harness-a', svgCase: '/opt/harness-b', svgOpen: '/opt/harness-c', svgBytes: '/opt/harness-d', eisdir: '/opt/harness-e', eacces: '/opt/harness-f', svgThemed: '/opt/harness-g',
};
const SVG_MARKUP = {
  noSvgTag: '<html><body>no svg here</body></html>\n',
  svgCase: '<svgfoo/><SVG viewBox="0 0 1 1"><g/></SVG>\n',
  svgOpen: '<?xml version="1.0"?><svg',
  svgThemed: '<svg><style data-devryan-theme-icon="1">:root{color:#000!important;}</style></svg>',
};
function seedReads(root) {
  const R = READ_PROJECTS;
  writeJson(settingsFile(root), {
    projects: [
      project(R.png, { iconImage: { mime: 'image/png', updatedAt: TIME, source: 'custom' } }),
      project(R.svg, { iconImage: { mime: 'image/svg+xml', updatedAt: TIME, source: 'auto' } }),
      project(R.none),
      project(R.webpMeta, { iconImage: { mime: 'image/webp', updatedAt: TIME, source: 'auto' } }),
      project(R.jpgMeta, { iconImage: { mime: ' IMAGE/JPG ', updatedAt: TIME, source: 'custom' } }),
      project(R.byExtension),
      ...['noSvgTag', 'svgCase', 'svgOpen', 'svgBytes', 'svgThemed'].map((name) => project(R[name], { iconImage: { mime: 'image/svg+xml', updatedAt: TIME, source: 'custom' } })),
      project(R.eisdir, { iconImage: { mime: 'image/png', updatedAt: TIME, source: 'custom' } }),
      project(R.eacces),
    ],
    activeProjectId: projectId(R.png),
  });
  writeFile(iconFile(root, R.png, 'png'), PNG);
  writeFile(iconFile(root, R.svg, 'svg'), SVG);
  writeFile(iconFile(root, R.webpMeta, 'ico'), ICO);
  writeFile(iconFile(root, R.jpgMeta, 'jpg'), JPEG);
  writeFile(iconFile(root, R.jpgMeta, 'png'), PNG);
  writeFile(iconFile(root, R.byExtension, 'webp'), WEBP);
  writeFile(iconFile(root, R.byExtension, 'svg'), SVG);
  for (const name of ['noSvgTag', 'svgCase', 'svgOpen', 'svgThemed']) writeFile(iconFile(root, R[name], 'svg'), SVG_MARKUP[name]);
  // Bytes that are not UTF-8 around the tag (each read as U+FFFD), and a character beyond ASCII.
  writeFile(iconFile(root, R.svgBytes, 'svg'), Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf, 0xff, 0xc3]), Buffer.from('<svg a="é">'), Buffer.from([0xe2, 0x82]), Buffer.from('</svg>')]));
  fs.mkdirSync(iconFile(root, R.eisdir, 'png'), { recursive: true });
  writeFile(iconFile(root, R.eacces, 'png'), PNG, 0o000);
  writeJson(path.join(iconsDir(root), 'manifest.json'), { version: 1, icons: [entry(R.png, 'image/png', 'png'), entry(R.svg, 'image/svg+xml', 'svg', { source: 'auto' })] });
}
const kebab = (name) => name.replace(/[A-Z]/g, (letter) => `-${letter.toLowerCase()}`);
function readSteps() {
  const R = READ_PROJECTS;
  const svg = iconPath(R.svg);
  const steps = [
    step.exchange('png', get(iconPath(R.png))),
    step.exchange('png-head', get(iconPath(R.png), { method: 'HEAD' })),
    step.exchange('svg', get(svg)),
    step.exchange('svg-light', get(`${svg}?theme=light`)),
    step.exchange('svg-dark-spelt', get(`${svg}?theme=%20DARK%20`)),
    step.exchange('svg-theme-unknown', get(`${svg}?theme=sepia`)),
    step.exchange('svg-theme-array', get(`${svg}?theme=dark&theme=light`)),
    step.exchange('svg-theme-object', get(`${svg}?theme[a]=dark`)),
    step.exchange('svg-color-3', get(`${svg}?iconColor=%23abc`)),
    step.exchange('svg-color-4', get(`${svg}?iconColor=%20%23AbCd%20`)),
    step.exchange('svg-color-6-theme', get(`${svg}?theme=light&iconColor=%23123456`)),
    step.exchange('svg-color-8', get(`${svg}?iconColor=%2312345678&theme=dark`)),
    step.exchange('svg-color-invalid', get(`${svg}?iconColor=red`)),
    step.exchange('svg-color-5', get(`${svg}?iconColor=%2312345`)),
    step.exchange('svg-color-array', get(`${svg}?iconColor=%23111&iconColor=%23222`)),
    step.exchange('svg-color-invalid-theme', get(`${svg}?iconColor=nope&theme=light`)),
    step.exchange('svg-head-themed', get(`${svg}?theme=dark`, { method: 'HEAD' })),
    step.exchange('none', get(iconPath(R.none))),
    step.exchange('webp-meta', get(iconPath(R.webpMeta))),
    step.exchange('jpg-meta', get(iconPath(R.jpgMeta))),
    step.exchange('by-extension', get(iconPath(R.byExtension))),
    step.exchange('by-extension-themed', get(`${iconPath(R.byExtension)}?theme=light`)),
    ...['noSvgTag', 'svgCase', 'svgOpen', 'svgBytes', 'svgThemed'].flatMap((name) => [step.exchange(`markup-${kebab(name)}`, get(`${iconPath(R[name])}?theme=dark`)), step.exchange(`markup-${kebab(name)}-plain`, get(iconPath(R[name])))]),
    step.exchange('eisdir', get(iconPath(R.eisdir))),
    step.exchange('eacces', get(iconPath(R.eacces))),
    step.exchange('unknown-project', get(iconPath('/usr/nowhere'))),
    step.exchange('blank-id', get('/api/projects/%20/icon')),
    step.exchange('tab-id', get('/api/projects/%09/icon')),
    step.exchange('spaced-id', get(`/api/projects/%20${projectId(R.png)}%20/icon`)),
    step.exchange('managed-admin', get(iconPath(R.png), { principal: 'managed-admin' })),
    step.exchange('managed-developer', get(iconPath(R.png), { principal: 'managed-developer' })),
    step.exchange('remote', get(iconPath(R.png), { principal: 'remote-unauthenticated', edge: true })),
    step.restart('restart'),
    step.exchange('png-after-restart', get(iconPath(R.png))),
  ];
  return steps;
}
const READ_STEPS = readSteps();
export const READS = defineScenario({
  id: 'project-icons.reads', group: 'project-icons',
  description: 'GET of icons: by the manifest, by the metadata\'s type, by extension; SVG theming by theme and iconColor (every spelling, arrays, markups without a tag, a tag in capitals, bytes that are not UTF-8); a folder or an unreadable file at the icon\'s path; unknown and blank ids; HEAD; the principals; a restart',
  principals,
  fixture: (root) => seedReads(root),
  steps: () => readSteps(),
  waivers: waiversOf(READ_STEPS, { 'managed-admin': MANAGED_WAIVER, 'managed-developer': MANAGED_WAIVER }),
});

// ------------------------------------------------------------------ writes
const WRITE_PROJECTS = { fresh: '/usr/bin', legacy: '/usr/lib', other: '/usr/share', meta: '/usr/sbin' };
export const MAX_ICON_BYTES = 5 * 1024 * 1024;
function seedWrites(root) {
  const W = WRITE_PROJECTS;
  writeJson(settingsFile(root), {
    projects: [project(W.fresh), project(W.legacy, { label: ' Legacy ', iconBackground: '#ABC' }), project(W.other, { iconImage: { mime: 'image/png', updatedAt: TIME, source: 'auto' } }), project(W.meta, { iconImage: { mime: 'image/jpeg', updatedAt: TIME, source: 'custom' } })],
    activeProjectId: 'gone',
    approvedDirectories: ['/usr'],
    pwaAppName: '  Icons  ',
    typographySizes: { body: 14 },
    notificationTemplates: { completion: { title: 't', message: 'm' } },
    wideChatLayoutEnabled: true,
    extraKey: { kept: true },
  });
  // Legacy files of the legacy project (no manifest entry): PUT removes every type but the one it writes.
  writeFile(iconFile(root, W.legacy, 'jpg'), JPEG);
  writeFile(iconFile(root, W.legacy, 'webp'), WEBP);
  writeFile(iconFile(root, W.meta, 'jpg'), JPEG);
}
function writeSteps() {
  const W = WRITE_PROJECTS;
  const fresh = iconPath(W.fresh);
  const legacy = iconPath(W.legacy);
  const steps = [
    // Validation, in the route's order: the id, then the data URL, then the project.
    step.exchange('blank-id', put('/api/projects/%20/icon', { dataUrl: dataUrl('image/png', PNG) })),
    step.exchange('no-body', put(fresh, null, { headers: [] })),
    step.exchange('empty-object', put(fresh, {})),
    step.exchange('number', put(fresh, { dataUrl: 7 })),
    step.exchange('not-data-url', put(fresh, { dataUrl: 'https://example.com/icon.png' })),
    step.exchange('no-base64', put(fresh, { dataUrl: 'data:image/png,iVBORw0K' })),
    step.exchange('bad-character', put(fresh, { dataUrl: 'data:image/png;base64,iVBO_Rw0K' })),
    step.exchange('gif', put(fresh, { dataUrl: dataUrl('image/gif', PNG) })),
    step.exchange('webp', put(fresh, { dataUrl: dataUrl('image/webp', WEBP) })),
    step.exchange('icon-type', put(fresh, { dataUrl: dataUrl('image/x-icon', ICO) })),
    step.exchange('empty', put(fresh, { dataUrl: 'data:image/png;base64,====' })),
    step.exchange('only-blanks', put(fresh, { dataUrl: 'data:image/png;base64, \n ' })),
    step.exchange('oversize', put(fresh, { dataUrl: dataUrl('image/png', Buffer.alloc(MAX_ICON_BYTES + 1, 0x2a)) })),
    step.exchange('unknown-project', put(iconPath('/usr/nowhere'), { dataUrl: dataUrl('image/png', PNG) })),
    step.exchange('get-none', get(fresh)),
    // Writes.
    step.exchange('png', put(fresh, { dataUrl: dataUrl('image/png', PNG) })),
    step.exchange('get-png', get(fresh)),
    step.exchange('svg-replaces-png', put(fresh, { dataUrl: `  ${dataUrl('image/svg+xml', SVG)}\n` })),
    step.exchange('get-svg', get(`${fresh}?theme=light`)),
    step.exchange('svg-again', put(fresh, { dataUrl: dataUrl('image/svg+xml', '<svg viewBox="0 0 2 2"/>') })),
    step.exchange('jpg-spelt', put(fresh, { dataUrl: `DATA:Image/JPG;BASE64,${JPEG.toString('base64')}` })),
    step.exchange('jpeg-blank-mime', put(fresh, { dataUrl: `data: image/jpeg ;base64,${JPEG.toString('base64')}` })),
    step.exchange('base64-blanks', put(legacy, { dataUrl: `data:image/png;base64,${PNG.toString('base64').replace(/(.{4})/g, '$1 \n\t\r\u000b\f')}` })),
    step.exchange('base64-unicode-blanks', put(legacy, { dataUrl: `data:image/png;base64,${PNG.toString('base64').slice(0, 8)}  ﻿　${PNG.toString('base64').slice(8)}` })),
    step.exchange('base64-padding-inside', put(legacy, { dataUrl: 'data:image/png;base64,QUJD=REVG' })),
    step.exchange('base64-unpadded', put(legacy, { dataUrl: 'data:image/png;base64,QUJDRA' })),
    step.exchange('base64-one-char', put(legacy, { dataUrl: 'data:image/png;base64,Q' })),
    step.exchange('get-legacy', get(legacy)),
    step.exchange('unicode-trim', put(legacy, { dataUrl: ` ﻿${dataUrl('image/png', PNG)} ` })),
    step.exchange('mime-semicolon', put(legacy, { dataUrl: `data:image/png;charset=x;base64,${PNG.toString('base64')}` })),
    step.exchange('at-limit', put(iconPath(W.other), { dataUrl: dataUrl('image/png', Buffer.alloc(MAX_ICON_BYTES, 0x2b)) })),
    step.exchange('get-at-limit', get(iconPath(W.other), { headers: [['Range', 'bytes=0-3']] })),
    // Deletes.
    step.exchange('delete', del(fresh)),
    step.exchange('get-deleted', get(fresh)),
    step.exchange('delete-again', del(fresh)),
    step.exchange('delete-meta-only', del(iconPath(W.meta))),
    step.exchange('delete-unknown', del(iconPath('/usr/nowhere'))),
    step.exchange('delete-blank', del('/api/projects/%20/icon')),
    step.restart('restart'),
    step.exchange('get-after-restart', get(legacy)),
    step.exchange('put-after-restart', put(fresh, { dataUrl: dataUrl('image/png', PNG) })),
    // Principals.
    step.exchange('put-managed-admin', put(fresh, { dataUrl: dataUrl('image/png', PNG) }, { principal: 'managed-admin' })),
    step.exchange('put-managed-developer', put(fresh, { dataUrl: dataUrl('image/png', PNG) }, { principal: 'managed-developer' })),
    step.exchange('put-remote', put(fresh, { dataUrl: dataUrl('image/png', PNG) }, { principal: 'remote-unauthenticated', edge: true })),
    step.exchange('delete-managed-admin', del(fresh, { principal: 'managed-admin' })),
    step.exchange('delete-managed-developer', del(fresh, { principal: 'managed-developer' })),
    step.exchange('delete-remote', del(fresh, { principal: 'remote-unauthenticated', edge: true })),
    // Two projects at once: a read of one beside a delete of the other. (A PUT here could never be judged: its answer
    // and the settings it writes carry Date.now(), and the serialisations the driver replays are compared byte for
    // byte, so no replay could equal it: driver.mjs admissibleSet.)
    step.concurrent('read-beside-delete', [['read', get(legacy)], ['delete', del(iconPath(W.other))]]),
    step.exchange('get-other', get(iconPath(W.other))),
  ];
  return steps;
}
const WRITE_STEPS = writeSteps();
const MANAGED_IDS = (steps) => Object.fromEntries(steps.filter((item) => item.kind === 'exchange' && /managed-(admin|developer)$/.test(item.id)).map((item) => [item.id, MANAGED_WAIVER]));
export const WRITES = defineScenario({
  id: 'project-icons.writes', group: 'project-icons',
  description: 'PUT and DELETE: the data URL\'s validation in order (types, base64 spellings, blanks, size), writes that replace another type and the same type, legacy files removed, the settings answered (every field formatted), deletes with and without an entry, a restart, the principals, and a read beside a write',
  principals,
  fixture: (root) => seedWrites(root),
  steps: () => writeSteps(),
  waivers: waiversOf(WRITE_STEPS, MANAGED_IDS(WRITE_STEPS)),
});

// ------------------------------------------------------------------ discover (the shared folder)
const sized = (head, size) => { const bytes = Buffer.alloc(size, 0x2a); head.copy(bytes); return bytes; };
/** The tree discover searches: one folder per project (name → bytes, or { link }, { dir: true }). */
const DISCOVER_TREE = {
  'plain/favicon.svg': SVG,
  'plain/public/favicon.png': PNG,
  'plain/a/b/favicon.ico': ICO,
  'plain/README.md': 'readme\n',
  'none/README.md': 'readme\n',
  'none/fav.png': PNG,
  'none/favicon.gif': 'GIF89a',
  'none/favicon.png.bak': PNG,
  'none/my-favicon.png': PNG,
  'hidden/.well-known/favicon.png': PNG,
  'excluded/node_modules/favicon.png': PNG,
  'excluded/Dist/favicon.ico': ICO,
  'excluded/BUILD/favicon.png': PNG,
  'excluded/.git/favicon.png': PNG,
  'excluded/.cache/favicon.png': PNG,
  'excluded/coverage/favicon.png': PNG,
  'excluded/tmp/favicon.png': PNG,
  'excluded/logs/favicon.png': PNG,
  'excluded/.next/favicon.png': PNG,
  'excluded/.turbo/favicon.png': PNG,
  'excluded/src/app/favicon.webp': WEBP,
  'jpeg/favicon.jpeg': JPEG,
  'jpg/favicon.jpg': JPEG,
  'empty/favicon.ico': Buffer.alloc(0),
  'big/favicon.png': { size: MAX_ICON_BYTES + 1, head: PNG },
  'exact/favicon.png': { size: MAX_ICON_BYTES, head: PNG },
  'upper/FAVICON.PNG': PNG,
  'tie/B/favicon.png': PNG,
  'tie/a/favicon.png': PNG,
  'tie/_/favicon.png': PNG,
  'tie/~/favicon.png': PNG,
  'link/favicon.png': { link: '../plain/public/favicon.png' },
  'link/deep/favicon.ico': ICO,
  'dirnamed/favicon.png/x.txt': 'x\n',
  'dirnamed/sub/favicon.svg': SVG,
  'custom/favicon.png': PNG,
  'svgdir/favicon.svg': SVG,
  'svgdir/zz/favicon.png': PNG,
  'linkdir/real/favicon.png': PNG,
  'linkdir/alias': { link: 'real' },
  'unreadable/favicon.png': { bytes: PNG, mode: 0o000 },
  // A favicon past what the search collects: 600 matching names before it in the first folder (none is a favicon).
  ...Object.fromEntries(Array.from({ length: 610 }, (_, index) => [`crowded/favicon-${String(index).padStart(3, '0')}.txt`, 'x'])),
  'crowded/favicon.png': PNG,
  // A favicon the search collects but ranks past its first 200 (250 better matches in the first folder).
  ...Object.fromEntries(Array.from({ length: 250 }, (_, index) => [`ranked/favicon-${String(index).padStart(3, '0')}.txt`, 'x'])),
  'ranked/deep/favicon.png': PNG,
  // Fewer better matches: the deep favicon is within the first 200.
  ...Object.fromEntries(Array.from({ length: 150 }, (_, index) => [`within/favicon-${String(index).padStart(3, '0')}.txt`, 'x'])),
  'within/deep/favicon.png': PNG,
  // Matches out of order (the fuzzy scorer's letters apart, then the regex picks).
  'fuzzy/f-a-v-i-c-o-n.png': PNG,
  'fuzzy/xfavicon.png': PNG,
  'fuzzy/sub/favicon.PnG': PNG,
  'wide/a/b/c/d/e/f/favicon.png': PNG,
  ...Object.fromEntries(Array.from({ length: 7 }, (_, index) => [`wide/d${index}/x.txt`, 'x'])),
  'wide/d6/favicon.ico': ICO,
  'fileroot': 'a file, not a folder\n',
};
/** Builds the shared tree under `dir` (modes last, so the writes go through). */
function buildDiscoverTree(dir) {
  const later = [];
  for (const [name, spec] of Object.entries(DISCOVER_TREE)) {
    const file = path.join(dir, ...name.split('/'));
    fs.mkdirSync(path.dirname(file), { recursive: true });
    if (typeof spec === 'string' || Buffer.isBuffer(spec)) fs.writeFileSync(file, spec);
    else if (spec.link) fs.symlinkSync(spec.link, file);
    else if (spec.dir) fs.mkdirSync(file, { recursive: true });
    else if (spec.size) fs.writeFileSync(file, sized(spec.head, spec.size));
    else if (spec.bytes) { fs.writeFileSync(file, spec.bytes); later.push([file, spec.mode]); }
  }
  for (const [file, mode] of later) fs.chmodSync(file, mode);
}
const DISCOVER_NAMES = ['plain', 'none', 'hidden', 'excluded', 'jpeg', 'jpg', 'empty', 'big', 'exact', 'upper', 'tie', 'link', 'dirnamed', 'custom', 'svgdir', 'linkdir', 'unreadable', 'crowded', 'ranked', 'within', 'fuzzy', 'wide', 'fileroot', 'missing'];
function seedDiscover(root, shared) {
  const at = (name) => path.join(shared, name);
  writeJson(settingsFile(root), {
    projects: DISCOVER_NAMES.map((name) => project(at(name), name === 'custom' || name === 'svgdir' ? { iconImage: { mime: 'image/png', updatedAt: TIME, source: 'custom' } } : {})),
    activeProjectId: projectId(at('plain')),
  });
  writeFile(path.join(iconsDir(root), `${iconBase(projectId(at('custom')))}.png`), ICO);
  writeJson(path.join(iconsDir(root), 'manifest.json'), { version: 1, icons: [entry(at('custom'), 'image/png', 'png')] });
}
function discoverSteps(shared) {
  const at = (name) => path.join(shared ?? '/shared-folder-unset', name);
  const steps = [];
  for (const name of DISCOVER_NAMES.filter((item) => item !== 'custom' && item !== 'svgdir')) steps.push(step.exchange(name, discover(discoverPath(at(name)))));
  steps.push(
    step.exchange('get-plain', get(`${iconPath(at('plain'))}?theme=dark`)),
    step.exchange('plain-again', discover(discoverPath(at('plain')))),
    step.exchange('custom-skipped', discover(discoverPath(at('custom')))),
    step.exchange('custom-force-string', discover(discoverPath(at('custom')), { force: 'true' })),
    step.exchange('custom-force-one', discover(discoverPath(at('custom')), { force: 1 })),
    step.exchange('custom-forced', discover(discoverPath(at('custom')), { force: true })),
    step.exchange('custom-after-force', discover(discoverPath(at('custom')))),
    step.exchange('get-custom', get(iconPath(at('custom')))),
    step.exchange('svgdir-custom-put', put(iconPath(at('svgdir')), { dataUrl: dataUrl('image/png', PNG) })),
    step.exchange('svgdir-skipped', discover(discoverPath(at('svgdir')), { force: false })),
    step.exchange('svgdir-forced', discover(discoverPath(at('svgdir')), { force: true, extra: [1] })),
    step.exchange('unknown-project', discover(discoverPath(at('nowhere')))),
    step.exchange('blank-id', discover('/api/projects/%20/icon/discover')),
    step.exchange('managed-admin', discover(discoverPath(at('plain')), null, { principal: 'managed-admin' })),
    step.exchange('managed-developer', discover(discoverPath(at('plain')), null, { principal: 'managed-developer' })),
    step.exchange('remote', discover(discoverPath(at('plain')), null, { principal: 'remote-unauthenticated', edge: true })),
    step.restart('restart'),
    step.exchange('get-after-restart', get(iconPath(at('jpg')))),
  );
  return steps;
}
const DISCOVER_STEPS = discoverSteps(null);
export const DISCOVER = defineScenario({
  id: 'project-icons.discover', group: 'project-icons',
  description: 'discover in a shared tree: the shortest favicon path, hidden folders searched, excluded folders skipped (any letter case), types (a .jpeg refused, .jpg taken), empty and oversize files, links skipped, a folder named like a favicon, an unreadable favicon, the search\'s collect and rank limits, a custom icon skipped unless force is true, a file or nothing at the project\'s path',
  principals,
  shared: buildDiscoverTree,
  fixture: (root, _v, { shared }) => seedDiscover(root, shared),
  steps: (_v, { shared } = {}) => discoverSteps(shared),
  waivers: waiversOf(DISCOVER_STEPS, { 'managed-admin': MANAGED_WAIVER, 'managed-developer': MANAGED_WAIVER }),
});

// ------------------------------------------------------------------ migrations
/** Projects with legacy ids: the migrated read moves their icons to the deterministic ids and reconciles the manifest. */
function seedMigrations(root) {
  writeJson(settingsFile(root), {
    projects: [
      { id: 'p1', path: '/usr/bin', iconImage: { mime: 'image/png', updatedAt: TIME + 0.4, source: 'custom' } },
      { id: 'p2', path: '/usr/lib' },
      { id: 'p3', path: '/usr/share', iconImage: { mime: 'image/svg+xml', updatedAt: 5, source: 'auto' } },
      project('/usr/sbin', { iconImage: { mime: 'image/png', updatedAt: TIME, source: 'custom' } }),
      project('/usr/libexec', { iconImage: { mime: 'image/png', updatedAt: TIME, source: 'auto' } }),
      project('/usr/local'),
      { id: 'p4', path: '/opt/harness-m1', iconImage: { mime: 'image/png', updatedAt: TIME, source: 'custom' } },
      { id: 'p5', path: '/opt/harness-m2', iconImage: { mime: 'image/png', updatedAt: TIME, source: 'custom' } },
      { id: 'p6', path: '/opt/harness-m3', iconImage: { mime: 'image/png', updatedAt: TIME, source: 'custom' } },
    ],
    activeProjectId: 'p2',
  });
  const dir = iconsDir(root);
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, `${iconBase('p1')}.png`), PNG);
  fs.writeFileSync(path.join(dir, `${iconBase('p2')}.svg`), SVG);
  fs.writeFileSync(path.join(dir, `${iconBase('p2')}.webp`), WEBP);
  fs.writeFileSync(path.join(dir, `${iconBase(projectId('/usr/lib'))}.webp`), 'existing');
  fs.writeFileSync(path.join(dir, `${iconBase('p3')}.svg`), SVG);
  // /usr/sbin's entry names another id and its file; /usr/libexec's entry names a file that is missing; /usr/local has
  // an entry by path only, under an id no project has.
  fs.writeFileSync(path.join(dir, `${iconBase('old-sbin')}.png`), PNG);
  fs.writeFileSync(path.join(dir, `${iconBase('by-path')}.jpg`), JPEG);
  writeJson(path.join(dir, 'manifest.json'), { version: 1, icons: [
    entry('/usr/bin', 'image/png', 'png', { id: 'p1', updatedAt: TIME + 0.4 }),
    entry('/usr/share', 'image/svg+xml', 'svg', { id: 'p3', source: 'auto', updatedAt: 9 }),
    entry('/usr/sbin', 'image/png', 'png', { id: 'old-sbin' }),
    entry('/usr/libexec', 'image/png', 'png'),
    entry('/usr/local', 'image/jpeg', 'jpg', { id: 'by-path', source: 'auto' }),
    entry('/gone', 'image/png', 'png', { id: 'gone' }),
    // p4's entry already names the file of its new id; p5's new id already has a file (kept as a backup while the
    // move runs, then replaced); p6's entry names a file that is missing (the move is skipped).
    { ...entry('/opt/harness-m1', 'image/png', 'png'), projectId: 'p4' },
    entry('/opt/harness-m2', 'image/png', 'png', { id: 'p5' }),
    entry('/opt/harness-m3', 'image/png', 'png', { id: 'p6' }),
  ] });
  fs.writeFileSync(iconFile(root, '/opt/harness-m1', 'png'), PNG);
  fs.writeFileSync(path.join(dir, `${iconBase('p5')}.png`), PNG);
  fs.writeFileSync(iconFile(root, '/opt/harness-m2', 'png'), JPEG);
}
export const MIGRATIONS = defineScenario({
  id: 'project-icons.migrations', group: 'project-icons',
  description: 'legacy project ids on the first read: icons moved to the deterministic ids (by the manifest, by legacy file names, an existing target kept), entries under another id or by path reconciled, an entry whose file is missing dropped with the metadata, then reads, a delete of a migrated icon, and a restart',
  principals,
  fixture: (root) => seedMigrations(root),
  steps: () => [
    step.exchange('first-read', get(iconPath('/usr/bin'))),
    step.exchange('legacy-names', get(iconPath('/usr/lib'))),
    step.exchange('by-manifest', get(`${iconPath('/usr/share')}?theme=light`)),
    step.exchange('other-id', get(iconPath('/usr/sbin'))),
    step.exchange('missing-file', get(iconPath('/usr/libexec'))),
    step.exchange('by-path', get(iconPath('/usr/local'))),
    step.exchange('same-file-name', get(iconPath('/opt/harness-m1'))),
    step.exchange('target-existing', get(iconPath('/opt/harness-m2'))),
    step.exchange('entry-file-missing', get(iconPath('/opt/harness-m3'))),
    step.exchange('delete-migrated', del(iconPath('/usr/sbin'))),
    step.restart('restart'),
    step.exchange('after-restart', get(iconPath('/usr/share'))),
    step.exchange('discover-missing', discover(discoverPath('/usr/libexec/devryan-harness-missing'))),
  ],
});

// ------------------------------------------------------------------ broken stores
const BROKEN_PROJECT = '/usr/bin';
/** One broken state: every route on one project whose icon store or settings cannot be used as they are. */
function brokenScenario(id, description, seed, steps = null) {
  const own = steps ?? [
    step.exchange('get', get(iconPath(BROKEN_PROJECT))),
    step.exchange('put', put(iconPath(BROKEN_PROJECT), { dataUrl: dataUrl('image/png', PNG) })),
    step.exchange('delete', del(iconPath(BROKEN_PROJECT))),
    step.exchange('discover', discover(discoverPath(BROKEN_PROJECT), { force: true })),
  ];
  return defineScenario({
    id: `project-icons.${id}`, group: 'project-icons', description, principals,
    fixture: (root) => {
      writeJson(settingsFile(root), { projects: [project(BROKEN_PROJECT, { iconImage: { mime: 'image/png', updatedAt: TIME, source: 'custom' } })], activeProjectId: projectId(BROKEN_PROJECT) });
      seed(root);
    },
    steps: () => own,
  });
}
const manifestAt = (root) => path.join(iconsDir(root), 'manifest.json');
/** Manifest texts that are not JSON: V8's JSON.parse message, as the PUT, DELETE and discover routes answer it. */
export const MANIFEST_TEXTS = Object.freeze({
  empty: '',
  blank: '  \n',
  truncated: '{"version": 1, "icons": [',
  'unterminated-string': '{"version": 1, "icons": [], "a": "b',
  'trailing-comma': '{"version": 1, "icons": [],}',
  'trailing-text': '{"version": 1, "icons": []} x',
  'trailing-object': '{"version": 1, "icons": []}{}',
  'single-quotes': "{'version': 1}",
  'bare-word': 'manifest',
  'bare-word-long': 'not a manifest at all, just words',
  'token-middle': '{"version": 1, "icons": [] # comment here and more words}',
  'token-end': '{"version": 1, "icons": [], "x": tru}',
  undefined: 'undefined',
  nan: 'NaN',
  'number-then': '1 2',
  'missing-colon': '{"version" 1}',
  'missing-comma': '{"version": 1 "icons": []}',
  'array-missing-comma': '[1 2]',
  'string-after-value': '{"version": 1, "icons": [] "x"}',
  'bad-escape': '{"version": "\\x"}',
  'bad-unicode': '{"version": "\\u12G4"}',
  'control-character': '{"version": "a\u0001b"}',
  minus: '{"version": -}',
  exponent: '{"version": 1e}',
  fraction: '{"version": 1.}',
  'leading-zero': '{"version": 01}',
  'multi-line': '{\n  "version": 1,\n  "icons": [\n    oops\n  ]\n}',
  'unicode-before': '{"name": "é€😀", "version": 1, oops}',
  'null-prototype-key': '{"__proto__": 1, "version": 1, "icons": [] ,, }',
});
export const BROKEN = [
  brokenScenario('icons-file', 'the icons folder is a file: the migrated read fails (ENOTDIR) on every route', (root) => writeFile(iconsDir(root), 'not a folder\n')),
  brokenScenario('manifest-folder', 'the manifest is a folder: the migrated read fails (EISDIR)', (root) => fs.mkdirSync(manifestAt(root), { recursive: true })),
  brokenScenario('manifest-unreadable', 'the manifest cannot be read (mode 000): EACCES', (root) => writeFile(manifestAt(root), '{"version":1,"icons":[]}', 0o000)),
  brokenScenario('manifest-version', 'a manifest of another version: Project icon manifest is invalid', (root) => writeJson(manifestAt(root), { version: 2, icons: [] })),
  brokenScenario('manifest-not-array', 'a manifest whose icons is not an array', (root) => writeJson(manifestAt(root), { version: 1, icons: {} })),
  brokenScenario('manifest-null', 'a manifest holding null', (root) => writeJson(manifestAt(root), 'null')),
  brokenScenario('manifest-entry', 'a manifest with an entry that does not normalise (a file name of another type): contains an invalid entry', (root) => writeJson(manifestAt(root), { version: 1, icons: [{ projectId: 'x', projectPath: '/usr/bin', mime: 'image/png', source: 'auto', updatedAt: 1, fileName: 'x.svg' }] })),
  brokenScenario('manifest-entries', 'manifest entries of every shape that does not normalise, one at a time (blank fields, a path in the file name, a source, a time, a type)', (root) => writeJson(manifestAt(root), { version: 1, icons: [{ projectId: ' x ', projectPath: ' /usr/bin ', mime: 'image/png', source: 'custom', updatedAt: 1.6, fileName: ' x.png ' }] }), [
    step.exchange('trimmed-entry', get(iconPath(BROKEN_PROJECT))),
    ...[
      ['blank-id', { projectId: '  ' }], ['blank-path', { projectPath: '' }], ['mime-other', { mime: 'image/gif' }], ['mime-number', { mime: 5 }], ['source-other', { source: 'user' }],
      ['time-zero', { updatedAt: 0 }], ['time-string', { updatedAt: '5' }], ['time-infinite', { updatedAt: Number.POSITIVE_INFINITY }], ['file-in-folder', { fileName: 'a/x.png' }], ['file-blank', { fileName: '' }], ['file-extension', { fileName: 'x.PNG' }], ['id-number', { projectId: 5 }], ['path-number', { projectPath: 5 }], ['file-number', { fileName: 5 }], ['entry-null', null], ['entry-string', 'x'],
    ].flatMap(([name, change]) => [
      step.external(`write-${name}`, { op: 'write', path: 'project-icons/manifest.json', data: Buffer.from(JSON.stringify({ version: 1, icons: [change === null || typeof change === 'string' ? change : { projectId: 'x', projectPath: '/usr/bin', mime: 'image/png', source: 'auto', updatedAt: 1, fileName: 'x.png', ...change }] })) }),
      step.exchange(`put-${name}`, put(iconPath(BROKEN_PROJECT), { dataUrl: dataUrl('image/png', PNG) })),
    ]),
  ]),
  brokenScenario('manifest-syntax', 'manifests that are not JSON, one at a time: V8\'s JSON.parse message in the PUT answer, the fixed text in the GET answer', (root) => writeFile(manifestAt(root), ''), [
    ...Object.entries(MANIFEST_TEXTS).flatMap(([name, text]) => [
      step.external(`write-${name}`, { op: 'write', path: 'project-icons/manifest.json', data: Buffer.from(text) }),
      step.exchange(`put-${name}`, put(iconPath(BROKEN_PROJECT), { dataUrl: dataUrl('image/png', PNG) })),
    ]),
    step.exchange('get', get(iconPath(BROKEN_PROJECT))),
    step.exchange('delete', del(iconPath(BROKEN_PROJECT))),
    step.exchange('discover', discover(discoverPath(BROKEN_PROJECT), { force: true })),
  ]),
  brokenScenario('settings-no-projects', 'settings without a projects list: no project is found (findProjectById\'s empty list)', (root) => writeJson(settingsFile(root), { activeProjectId: 'x' })),
  // Only the read: a write's settings rename fails naming its temporary file (`settings.json.tmp-<pid>-<ms>-<rand>`),
  // which no rule pairs across arms, so the reference is unstable against itself on PUT, DELETE and discover.
  brokenScenario('settings-folder', 'the settings file is a folder: the read', (root) => { fs.rmSync(settingsFile(root)); fs.mkdirSync(settingsFile(root)); }, [
    step.exchange('get', get(iconPath(BROKEN_PROJECT))),
  ]),
];

// ------------------------------------------------------------------ rollback and store edges
const ROLLBACK_PROJECTS = { existing: '/usr/bin', fresh: '/usr/lib', svg: '/usr/share' };
/**
 * A settings file whose stored tunnel config path is outside HOME: persistSettings writes the settings, then its answer
 * (formatSettingsResponse: normalizeOptionalPath) throws, so every icon write fails after the store installed the file
 * and the manifest, and the store rolls them back (the settings it wrote stay: settings-helpers.js:292).
 */
export const ROLLBACK = defineScenario({
  id: 'project-icons.rollback', group: 'project-icons',
  description: 'icon writes whose settings answer throws after the write (a stored tunnel config path outside HOME): the store\'s rollback of the file, the backup and the manifest, on PUT over an icon, PUT of a first icon, and DELETE with and without a manifest entry',
  principals,
  fixture: (root) => {
    const R = ROLLBACK_PROJECTS;
    writeJson(settingsFile(root), {
      projects: [project(R.existing, { iconImage: { mime: 'image/png', updatedAt: TIME, source: 'custom' } }), project(R.fresh), project(R.svg, { iconImage: { mime: 'image/svg+xml', updatedAt: TIME, source: 'custom' } })],
      activeProjectId: projectId(R.existing),
      managedLocalTunnelConfigPath: '/opt/harness-tunnel.yml',
    });
    writeFile(iconFile(root, R.existing, 'png'), PNG);
    writeFile(iconFile(root, R.svg, 'svg'), SVG);
    writeJson(manifestAt(root), { version: 1, icons: [entry(R.existing, 'image/png', 'png'), entry(R.svg, 'image/svg+xml', 'svg')] });
  },
  steps: () => {
    const R = ROLLBACK_PROJECTS;
    return [
      step.exchange('get-existing', get(iconPath(R.existing))),
      step.exchange('put-over-existing', put(iconPath(R.existing), { dataUrl: dataUrl('image/png', JPEG) })),
      step.exchange('get-existing-after', get(iconPath(R.existing))),
      step.exchange('put-first', put(iconPath(R.fresh), { dataUrl: dataUrl('image/svg+xml', SVG) })),
      step.exchange('get-first-after', get(iconPath(R.fresh))),
      step.exchange('delete-entry', del(iconPath(R.svg))),
      step.exchange('get-svg-after', get(iconPath(R.svg))),
      step.exchange('delete-no-entry', del(iconPath(R.fresh))),
    ];
  },
});

const EDGE_PROJECTS = { byPath: '/usr/bin', missing: '/usr/lib', folder: '/usr/sbin', nullImage: '/opt/harness-n', renamed: '/opt/harness-r' };
/** The icon store's lookups and removals at their edges, each from a fixture state. */
export const STORE_EDGES = defineScenario({
  id: 'project-icons.store-edges', group: 'project-icons',
  description: 'the store at its edges: an entry found by path under another id, an entry whose file is missing (the route falls back to the candidates), an entry whose file is missing of a project whose metadata is null, an entry under another id already named for the project, and a candidate name that is a folder (the removal after a write fails, and is only logged)',
  principals,
  fixture: (root) => {
    const E = EDGE_PROJECTS;
    writeJson(settingsFile(root), {
      projects: [project(E.byPath), project(E.missing), project(E.folder), project(E.nullImage, { iconImage: null }), project(E.renamed)],
      activeProjectId: projectId(E.byPath),
    });
    const dir = iconsDir(root);
    writeFile(path.join(dir, `${iconBase('another-id')}.png`), PNG);
    writeFile(iconFile(root, E.missing, 'jpg'), JPEG);
    writeFile(path.join(iconFile(root, E.folder, 'webp'), 'inside'), 'x');
    writeJson(manifestAt(root), { version: 1, icons: [
      entry(E.byPath, 'image/png', 'png', { id: 'another-id' }),
      entry(E.missing, 'image/png', 'png'),
      // An entry whose file is missing, of a project whose icon metadata is already null; an entry under another id
      // whose file already has the project's own name (reconciled without a copy).
      entry(E.nullImage, 'image/png', 'png'),
      { ...entry(E.renamed, 'image/png', 'png'), projectId: 'old-renamed' },
    ] });
    writeFile(iconFile(root, E.renamed, 'png'), PNG);
  },
  steps: () => {
    const E = EDGE_PROJECTS;
    return [
      step.exchange('by-path', get(iconPath(E.byPath))),
      step.exchange('entry-file-missing', get(iconPath(E.missing))),
      step.exchange('folder-write', put(iconPath(E.folder), { dataUrl: dataUrl('image/png', PNG) })),
      step.exchange('folder-read', get(iconPath(E.folder))),
      step.exchange('folder-delete', del(iconPath(E.folder))),
      step.exchange('null-image', get(iconPath(E.nullImage))),
      step.exchange('renamed', get(iconPath(E.renamed))),
    ];
  },
});

const LOOP_PROJECT = '/usr/share';
/** An icon file that is a symbolic link to itself: pathExists's access fails with ELOOP, which it throws. */
export const ICON_LOOP = defineScenario({
  id: 'project-icons.icon-loop', group: 'project-icons',
  description: 'a manifest entry whose icon file is a symbolic link to itself: the migrated settings read (reconcileProjects) throws ELOOP, so every route fails, on that project and on another',
  principals,
  fixture: (root) => {
    writeJson(settingsFile(root), { projects: [project(LOOP_PROJECT), project('/usr/bin')], activeProjectId: projectId(LOOP_PROJECT) });
    fs.mkdirSync(iconsDir(root), { recursive: true });
    fs.symlinkSync(`${iconBase(projectId(LOOP_PROJECT))}.png`, iconFile(root, LOOP_PROJECT, 'png'));
    writeJson(manifestAt(root), { version: 1, icons: [entry(LOOP_PROJECT, 'image/png', 'png')] });
  },
  steps: () => [
    step.exchange('read', get(iconPath(LOOP_PROJECT))),
    step.exchange('write', put(iconPath(LOOP_PROJECT), { dataUrl: dataUrl('image/png', PNG) })),
    step.exchange('delete', del(iconPath(LOOP_PROJECT))),
    step.exchange('other-read', get(iconPath('/usr/bin'))),
    step.exchange('other-discover', discover(discoverPath('/usr/bin'), { force: true })),
  ],
});

// ------------------------------------------------------------------ request forms
/**
 * The request forms of the census (coverage-census.mjs FORMS) on the four routes: spellings, percent escapes, query
 * strings, conditionals, the body forms of the two routes that read a body (PUT's dataUrl, discover's force), and the
 * methods no route registers (the tail).
 */
function formSteps() {
  const steps = [];
  const P = '/usr/bin';
  const id = projectId(P);
  const icon = iconPath(P);
  const body = JSON.stringify({ dataUrl: dataUrl('image/png', PNG) });
  const add = (name, spec) => steps.push(step.exchange(name, spec));
  const raw = (method, target, bytes, headers = JSON_TYPE, extra = {}) => ({ method, target, headers, body: rawBody(bytes), principal: 'local-admin', ...extra });
  const pngEtag = `W/"${PNG.length.toString(16)}-${crypto.createHash('sha1').update(PNG).digest('base64').slice(0, 27)}"`;
  add('put', raw('PUT', icon, body));
  // GET: conditionals and spellings.
  add('get-etag', get(icon));
  add('get-fresh', get(icon, { headers: [['If-None-Match', pngEtag]] }));
  add('get-fresh-list', get(icon, { headers: [['If-None-Match', `W/"0-x", ${pngEtag}`]] }));
  add('get-stale', get(icon, { headers: [['If-None-Match', 'W/"stale"']] }));
  add('get-star', get(icon, { headers: [['If-None-Match', '*']] }));
  add('get-no-cache', get(icon, { headers: [['If-None-Match', pngEtag], ['Cache-Control', 'no-cache']] }));
  add('get-if-modified-since', get(icon, { headers: [['If-Modified-Since', 'Tue, 01 Jan 2030 00:00:00 GMT']] }));
  add('get-gzip', get(icon, { headers: [['Accept-Encoding', 'gzip']] }));
  add('get-range', get(icon, { headers: [['Range', 'bytes=0-1']] }));
  add('get-trailing-slash', get(`${icon}/`));
  add('get-letter-case', get(`/API/Projects/${id}/ICON`));
  add('get-query', get(`${icon}?x=1&theme=`));
  add('get-param-encoded', get(`/api/projects/${id.replace('path_', 'path%5F')}/icon`));
  add('get-param-slash', get('/api/projects/a%2Fb/icon'));
  add('get-param-malformed', get('/api/projects/%E0%A4%A/icon', { edge: true }));
  add('get-literal-encoded', get(`/api/projects/${id}/ic%6Fn`, { tail: true }));
  add('get-empty-segment', get(`/api//projects/${id}/icon`, { tail: true }));
  add('get-malformed-body', { ...get(icon), headers: JSON_TYPE, body: rawBody('{"x":'), edge: true });
  add('get-json-body', { ...get(icon), headers: JSON_TYPE, body: rawBody('{"theme":"dark"}') });
  // PUT: spellings and body forms.
  add('put-trailing-slash', raw('PUT', `${icon}/`, body));
  add('put-letter-case-api', raw('PUT', `/api/Projects/${id}/Icon`, body));
  add('put-letter-case-all', raw('PUT', `/API/PROJECTS/${id}/ICON`, body));
  add('put-query', raw('PUT', `${icon}?dataUrl=x`, body));
  add('put-param-encoded', raw('PUT', `/api/projects/${id.replace('path_', 'path%5F')}/icon`, body));
  add('put-param-slash', raw('PUT', '/api/projects/a%2Fb/icon', body));
  add('put-param-malformed', raw('PUT', '/api/projects/%zz/icon', body, JSON_TYPE, { edge: true }));
  add('put-literal-encoded', raw('PUT', `/api/projects/${id}/ic%6Fn`, body, JSON_TYPE, { tail: true }));
  add('put-empty-segment', raw('PUT', `/api/projects//${id}/icon`, body, JSON_TYPE, { tail: true }));
  add('put-malformed', raw('PUT', icon, '{"dataUrl":', JSON_TYPE, { edge: true }));
  add('put-if-none-match', raw('PUT', icon, body, [...JSON_TYPE, ['If-None-Match', '*']]));
  add('put-array', raw('PUT', icon, `[${body}]`));
  add('put-primitive', raw('PUT', icon, '"text"', JSON_TYPE, { edge: true }));
  add('put-duplicate-key', raw('PUT', icon, `{"dataUrl":"x",${body.slice(1)}`));
  add('put-lone-surrogate', raw('PUT', icon, `${body.slice(0, -1)},"note":"\\ud800"}`));
  add('put-lone-surrogate-value', raw('PUT', icon, '{"dataUrl":"data:image/png;base64,QUJD\\ud800"}'));
  add('put-big-integer', raw('PUT', icon, `${body.slice(0, -1)},"n":17000000000000000000}`));
  add('put-not-utf8', raw('PUT', icon, Buffer.concat([Buffer.from(`${body.slice(0, -1)},"note":"`), Buffer.from([0xff, 0xfe]), Buffer.from('"}')])));
  add('put-not-utf8-value', raw('PUT', icon, Buffer.concat([Buffer.from('{"dataUrl":"data:image/png;base64,QUJD'), Buffer.from([0xff]), Buffer.from('"}')])));
  add('put-bom', raw('PUT', icon, Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), Buffer.from(body)])));
  add('put-json-empty', raw('PUT', icon, ''));
  add('put-charset-utf8', raw('PUT', icon, body, [['Content-Type', 'application/json; charset=utf-8']]));
  add('put-charset-other', raw('PUT', icon, body, [['Content-Type', 'application/json; charset=latin1']], { edge: true }));
  add('put-plus-json', raw('PUT', icon, body, [['Content-Type', 'application/merge-patch+json']]));
  add('put-text', raw('PUT', icon, body, [['Content-Type', 'text/plain']]));
  add('put-no-type', raw('PUT', icon, body, []));
  add('put-urlencoded', raw('PUT', icon, `dataUrl=${encodeURIComponent(dataUrl('image/png', PNG))}`, [['Content-Type', 'application/x-www-form-urlencoded']]));
  add('put-urlencoded-nested', raw('PUT', icon, 'dataUrl[a]=b', [['Content-Type', 'application/x-www-form-urlencoded']]));
  for (const [encoding, pack] of [['gzip', zlib.gzipSync], ['deflate', zlib.deflateSync], ['br', zlib.brotliCompressSync]]) add(`put-${encoding}`, raw('PUT', icon, pack(Buffer.from(body)), [...JSON_TYPE, ['Content-Encoding', encoding]]));
  add('put-encoding-unknown', raw('PUT', icon, body, [...JSON_TYPE, ['Content-Encoding', 'compress']], { edge: true }));
  add('put-chunked', raw('PUT', icon, Buffer.from(`${Buffer.byteLength(body).toString(16)}\r\n${body}\r\n0\r\n\r\n`), [...JSON_TYPE, ['Transfer-Encoding', 'chunked']]));
  // DELETE: spellings, a conditional, a malformed body it never reads.
  add('delete-trailing-slash', del(`${icon}/`));
  add('put-back-1', raw('PUT', icon, body));
  add('delete-letter-case', del(`/API/projects/${id}/icon`));
  add('put-back-2', raw('PUT', icon, body));
  add('delete-query', del(`${icon}?force=1`));
  add('delete-param-encoded', del(`/api/projects/${id.replace('path_', 'path%5F')}/icon`));
  add('delete-param-slash', del('/api/projects/a%2Fb/icon'));
  add('delete-param-malformed', del('/api/projects/%zz/icon', { edge: true }));
  add('delete-literal-encoded', del(`/api/projects/${id}/ic%6Fn`, { tail: true }));
  add('delete-empty-segment', del(`/api/projects/${id}//icon`, { tail: true }));
  add('delete-if-none-match', del(icon, { headers: [['If-None-Match', '*']] }));
  add('delete-malformed-body', del(icon, { headers: JSON_TYPE, body: rawBody('{"x":'), edge: true }));
  add('delete-json-body', del(icon, { headers: JSON_TYPE, body: rawBody('{"x":1}') }));
  // POST discover: spellings and body forms (force), the project a system folder (/usr/bin: never a favicon there is
  // assumed; a custom icon makes it skip without searching).
  const disc = discoverPath(P);
  add('put-custom', raw('PUT', icon, body));
  const force = '{"force":false}';
  add('discover-trailing-slash', raw('POST', `${disc}/`, force));
  add('discover-letter-case-api', raw('POST', `/api/projects/${id}/Icon/Discover`, force));
  add('discover-letter-case-all', raw('POST', `/API/PROJECTS/${id}/ICON/DISCOVER`, force));
  add('discover-query', raw('POST', `${disc}?force=true`, force));
  add('discover-param-encoded', raw('POST', `/api/projects/${id.replace('path_', 'path%5F')}/icon/discover`, force));
  add('discover-param-slash', raw('POST', '/api/projects/a%2Fb/icon/discover', force));
  add('discover-param-malformed', raw('POST', '/api/projects/%zz/icon/discover', force, JSON_TYPE, { edge: true }));
  add('discover-literal-encoded', raw('POST', `/api/projects/${id}/icon/disc%6Fver`, force, JSON_TYPE, { tail: true }));
  add('discover-empty-segment', raw('POST', `/api/projects/${id}/icon//discover`, force, JSON_TYPE, { tail: true }));
  add('discover-malformed', raw('POST', disc, '{"force":', JSON_TYPE, { edge: true }));
  add('discover-if-none-match', raw('POST', disc, force, [...JSON_TYPE, ['If-None-Match', '*']]));
  add('discover-array', raw('POST', disc, '[true]'));
  add('discover-primitive', raw('POST', disc, 'true', JSON_TYPE, { edge: true }));
  add('discover-wrong-type', raw('POST', disc, '{"force":"yes"}'));
  add('discover-duplicate-key', raw('POST', disc, '{"force":true,"force":false}'));
  add('discover-lone-surrogate', raw('POST', disc, '{"force":false,"note":"\\udc00"}'));
  add('discover-big-integer', raw('POST', disc, '{"force":false,"n":17000000000000000000}'));
  add('discover-not-utf8', raw('POST', disc, Buffer.concat([Buffer.from('{"force":false,"note":"'), Buffer.from([0xc3]), Buffer.from('"}')])));
  add('discover-bom', raw('POST', disc, Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), Buffer.from(force)])));
  add('discover-empty', raw('POST', disc, ''));
  add('discover-charset-utf8', raw('POST', disc, force, [['Content-Type', 'application/json; charset=UTF-8']]));
  add('discover-charset-other', raw('POST', disc, force, [['Content-Type', 'application/json; charset=utf-16']], { edge: true }));
  add('discover-plus-json', raw('POST', disc, force, [['Content-Type', 'application/vnd.x+json']]));
  add('discover-text', raw('POST', disc, force, [['Content-Type', 'text/plain']]));
  add('discover-no-type', raw('POST', disc, force, []));
  add('discover-urlencoded', raw('POST', disc, 'force=true', [['Content-Type', 'application/x-www-form-urlencoded']]));
  for (const [encoding, pack] of [['gzip', zlib.gzipSync], ['deflate', zlib.deflateSync], ['br', zlib.brotliCompressSync]]) add(`discover-${encoding}`, raw('POST', disc, pack(Buffer.from(force)), [...JSON_TYPE, ['Content-Encoding', encoding]]));
  add('discover-encoding-unknown', raw('POST', disc, force, [...JSON_TYPE, ['Content-Encoding', 'x-harness']], { edge: true }));
  add('discover-letter-case-projects', raw('POST', `/api/Projects/${id}/icon/discover`, force));
  // What the tail answers: methods no route registers.
  for (const [name, method, target] of [['post-icon', 'POST', icon], ['patch-icon', 'PATCH', icon], ['options-icon', 'OPTIONS', icon], ['get-discover', 'GET', disc], ['put-discover', 'PUT', disc], ['delete-discover', 'DELETE', disc], ['options-discover', 'OPTIONS', disc], ['head-discover', 'HEAD', disc]]) {
    add(name, { method, target, headers: [], body: null, principal: 'local-admin', tail: true });
  }
  add('get-after', get(icon));
  return steps;
}
const FORM_STEPS = formSteps();
export const REQUEST_FORMS = defineScenario({
  id: 'project-icons.request-forms', group: 'project-icons',
  description: 'every request form of the census on the four routes: spellings, percent escapes, queries, conditionals, the JSON and form bodies of PUT and discover (types, charsets, encodings, chunked coding), and the methods no route registers',
  principals,
  fixture: (root) => writeJson(settingsFile(root), { projects: [project('/usr/bin')], activeProjectId: projectId('/usr/bin') }),
  steps: () => formSteps(),
  waivers: waiversOf(FORM_STEPS),
});

export const SCENARIOS = Object.freeze([READS, WRITES, DISCOVER, MIGRATIONS, ...BROKEN, ROLLBACK, STORE_EDGES, ICON_LOOP, REQUEST_FORMS]);

/** The census waivers (coverage-census.mjs): items of the group no scenario can exercise, each with why. */
const waive = (reason, ids) => Object.fromEntries(ids.map((id) => [id, { reason }]));
const R = 'project-icon-routes.js:registerProjectIconRoutes>';
const S = 'project-icon-store.js:createProjectIconStore>';
const H = (method, route) => `${R}${method} ${route} handler`;
const HANDLERS = [H('GET', ROUTE), H('PUT', ROUTE), H('DELETE', ROUTE), H('POST', DISCOVER_ROUTE)];
const ERROR_CHAIN = "error.code…~8d65ac56";
const TEMPORARY = 'unjudgeable: the only failures that reach it are of a write to or a rename of a temporary file (`<name>.tmp-<pid>-<ms>-<rand>`), whose Node message names that file in the answer; rule T pairs temporary names in the tree, not in a body, so the reference is unstable against itself there (as the settings-folder scenario showed before it was cut to its read)';
export const CENSUS_WAIVERS = Object.freeze({
  ...Object.fromEntries(['managed-admin', 'managed-developer'].flatMap((principalClass) => [['GET', ROUTE], ['PUT', ROUTE], ['DELETE', ROUTE], ['POST', DISCOVER_ROUTE]].map(([method, route]) => [`principal ${principalClass} ${method} ${route}`, { reason: MANAGED_WAIVER.reason }]))),
  ...Object.fromEntries([['PUT', ROUTE], ['POST', DISCOVER_ROUTE]].map(([method, route]) => [`form body-over-limit ${method} ${route}`, { reason: 'not sent: the shared parser\'s limit on /api/projects is 50 MiB, and a body over it on three arms at once holds about a gigabyte of recordings on a 16 GiB machine (BH10 memory budget, as for plans and image-assets); the edge answers it before the group' }])),
  ...waive('unreachable in this composition: feature-routes-runtime.js always hands the routes an icon store (createProjectIconStore), so the branches for no store, and removeProjectIconFiles that only they call, never run', [
    `${R}removeProjectIconFiles:function removeProjectIconFiles`,
    ...['function candidates.map(callback)', 'then if (keepPath && candidatePath === keepPath)', 'else if (keepPath && candidatePath === keepPath) (no else)', 'decides keepPath (operand 1 of && chain keepPath && candidatePath === keepPath)', 'reached candidatePath === keepPath (operand 2 of && chain keepPath && candidatePath === keepPath)', 'call fsPromises.unlink(candidatePath)', 'catch catch (error)', "then if (!error || typeof error !== 'object' || error.code !== 'ENOENT')", "else if (!error || typeof error !== 'object' || error.code !== 'ENOENT') (no else)", `decides !error (operand 1 of || chain !error || typeof error !== 'object' || ${ERROR_CHAIN})`, `decides typeof error !== 'object' (operand 2 of || chain !error || typeof error !== 'object' || ${ERROR_CHAIN})`, `reached error.code !== 'ENOENT' (operand 3 of || chain !error || typeof error !== 'object' || ${ERROR_CHAIN})`, 'throw error'].map((item) => `${R}removeProjectIconFiles>candidates.map(callback):${item}`),
    `${H('GET', ROUTE)}:false projectIconStore : null`,
    `${H('PUT', ROUTE)}:false projectIconStore : await (async () => { await fs…~b4709d2e`,
    `${H('PUT', ROUTE)}>anonymous@314:function anonymous@314`,
    `${H('PUT', ROUTE)}>anonymous@314:call fsPromises.mkdir(projectIconsDirPath, { recursive: true })`,
    `${H('PUT', ROUTE)}>anonymous@314:call fsPromises.writeFile(iconPath, parsed.bytes)`,
    `${H('DELETE', ROUTE)}:false projectIconStore : await (async () => { await re…~a60e12e6`,
    `${H('DELETE', ROUTE)}>anonymous@348:function anonymous@348`,
    `${H('POST', DISCOVER_ROUTE)}:false projectIconStore : await (async () => { await fs…~252aa94f`,
    `${H('POST', DISCOVER_ROUTE)}>anonymous@431:function anonymous@431`,
    `${H('POST', DISCOVER_ROUTE)}>anonymous@431:call fsPromises.mkdir(projectIconsDirPath, { recursive: true })`,
    `${H('POST', DISCOVER_ROUTE)}>anonymous@431:call fsPromises.writeFile(iconPath, bytes)`,
  ]),
  ...waive('unreachable on the judged principals: resolveManagedProject is not a function in this composition (the multi-user runtime is disabled), so no project is managed: the managed branches, the 403 and 400 answers they give, a settings-less answer (only a managed write returns settings null) and an error with a statusCode (only the managed 403 carries one) need the Supabase-backed runtime (design §6)', [
    `${R}resolveProjectById:else if (typeof resolveManagedProject !== 'function') (no else)`,
    `${R}resolveProjectById:decides managed?.project (operand 1 of ?? chain managed?.project ?? null)`,
    `${R}resolveProjectById:reached null (operand 2 of ?? chain managed?.project ?? null)`,
    `${R}resolveProjectById:reached null (operand 2 of ?? chain managed ?? null)`,
    `${R}persistProjectIconImage:then if (managed)`,
    `${R}persistProjectIconImage:then if (!managed.canMutate)`,
    `${R}persistProjectIconImage:else if (!managed.canMutate) (no else)`,
    `${R}persistProjectIconImage:throw Object.assign(new Error('Project metadata can only be changed by an a…~7dc87ed1`,
    ...['PUT', 'DELETE'].flatMap((method) => [
      `${H(method, ROUTE)}:then if (managed && !managed.canMutate)`,
      `${H(method, ROUTE)}:reached !managed.canMutate (operand 2 of && chain managed && !managed.canMutate)`,
      `${H(method, ROUTE)}:answer res.status(403).json({ error: 'Project metadata can only be changed by an administrator' …~bf9782fd`,
      `${H(method, ROUTE)}:answer res.json({ project: persisted.project, ...(persisted.settings ? { settings: persisted.set…~4bee9122`,
      `${H(method, ROUTE)}:false persisted.settings : {}`,
      `${H(method, ROUTE)}:decides error?.statusCode (operand 1 of || chain error?.statusCode || 500)`,
    ]),
    `${H('POST', DISCOVER_ROUTE)}:then if (managed && !managed.canDiscover)`,
    `${H('POST', DISCOVER_ROUTE)}:reached !managed.canDiscover (operand 2 of && chain managed && !managed.canDiscover)`,
    `${H('POST', DISCOVER_ROUTE)}:answer res.status(400).json({ error: 'Icon discovery requires administrator repository access' })`,
    `${H('POST', DISCOVER_ROUTE)}:answer res.json({ project: persisted.project, ...(persisted.settings ? { settings: persisted.set…~077d207d`,
    `${H('POST', DISCOVER_ROUTE)}:false persisted.settings : {}`,
    `${H('POST', DISCOVER_ROUTE)}:decides error?.statusCode (operand 1 of || chain error?.statusCode || 500)`,
  ]),
  ...waive('unreachable: Express 5 always gives a route parameter as a string', HANDLERS.map((handler) => `${handler}:false typeof req.params.projectId === 'string' : ''`)),
  ...waive('unreachable: every thrown error that reaches these answers has a non-empty message (Node\'s fs errors, V8\'s SyntaxError, the store\'s and the settings writer\'s own Errors)', [
    `${H('PUT', ROUTE)}:reached 'Failed to upload project icon' (operand 2 of || chain error?.message || 'Failed to upload project icon')`,
    `${H('DELETE', ROUTE)}:reached 'Failed to remove project icon' (operand 2 of || chain error?.message || 'Failed to remove project icon')`,
    `${H('POST', DISCOVER_ROUTE)}:reached 'Failed to discover project icon' (operand 2 of || chain error?.message || 'Failed to discover project ico…~603d3019)`,
  ]),
  ...waive('unreachable: a type reaches these only after normalizeProjectIconMime or the extension table chose it, so it always has a file extension', [
    `${R}projectIconPathForMime:then if (!normalizedMime)`,
    `${H('PUT', ROUTE)}:then if (!iconPath)`,
    `${H('PUT', ROUTE)}:answer res.status(400).json({ error: 'Unsupported icon format' })`,
    `${H('POST', DISCOVER_ROUTE)}:then if (!iconPath)`,
    `${H('POST', DISCOVER_ROUTE)}:answer res.status(415).json({ error: 'Unsupported favicon format' })#2`,
    `${S}fileNameFor:false extension : null`,
    `${S}replaceIcon>runExclusive(callback):then if (!fileName)`,
    `${S}replaceIcon>runExclusive(callback):throw new Error('Unsupported icon format')`,
  ]),
  ...waive('unreachable: every candidate file name ends in an extension of the table, so its type is always known', [
    `${H('GET', ROUTE)}:reached 'application/octet-stream' (operand 3 of || chain metadataMime || projectIconExtensionToMime[ext] |…~2f2dbce9)`,
  ]),
  ...waive('unreachable: applyProjectIconSvgTheme is called with the decoded text and only when a theme or a colour was given (both normalised), so the markup is a string and a colour is chosen', [
    `${R}applyProjectIconSvgTheme:then if (typeof svgMarkup !== 'string')`,
    `${R}applyProjectIconSvgTheme:then if (!color)`,
  ]),
  ...waive('unreachable: Buffer.from(string, \'base64\') never throws (it skips what is not of the alphabet)', [`${R}parseProjectIconDataUrl:catch catch ()`]),
  ...waive('unreachable: a rejected fs promise always rejects with an Error object', [
    `${H('GET', ROUTE)}:decides !error (operand 1 of || chain !error || typeof error !== 'object' || ${ERROR_CHAIN})`,
    `${H('GET', ROUTE)}:decides typeof error !== 'object' (operand 2 of || chain !error || typeof error !== 'object' || ${ERROR_CHAIN})`,
    `${S}readManifestUnlocked:decides error (operand 1 of && chain error && typeof error === 'object' && error.code …~81461a19)`,
    `${S}readManifestUnlocked:decides typeof error === 'object' (operand 2 of && chain error && typeof error === 'object' && error.code …~81461a19)`,
    `${S}pathExists:decides error (operand 1 of && chain error && typeof error === 'object' && error.code …~81461a19)`,
    `${S}pathExists:decides typeof error === 'object' (operand 2 of && chain error && typeof error === 'object' && error.code …~81461a19)`,
    `${S}removePaths>Array.from(new Set(paths)).map(callback):decides !error (operand 1 of || chain !error || typeof error !== 'object' || ${ERROR_CHAIN})`,
    `${S}removePaths>Array.from(new Set(paths)).map(callback):decides typeof error !== 'object' (operand 2 of || chain !error || typeof error !== 'object' || ${ERROR_CHAIN})`,
  ]),
  ...waive('unreachable: readSettingsFromDiskMigrated always gives a projects array; with none stored its migrations make the list (the settings-no-projects scenario sends every route such settings and never reaches the fallback)', [
    `${R}findProjectById:reached [] (operand 2 of || chain sanitizeProjects(settings?.projects) || [])`,
  ]),
  ...waive('unreachable: fs.promises.rm with force never rejects with ENOENT (a missing path is no error), so a rejection it gives is always rethrown', [
    `${S}removePaths>Array.from(new Set(paths)).map(callback):else if (!error || typeof error !== 'object' || error.code !== 'ENOENT') (no else)`,
  ]),
  ...waive('unreachable: the settings answer persistSettings gives holds the projects it wrote, the project among them', [
    `${R}persistProjectIconImage:reached null (operand 2 of || chain (settings.projects || []).find((entry) => entry.i…~383205ae)`,
    `${R}persistProjectIconImage:reached [] (operand 2 of || chain settings.projects || [])`,
  ]),
  ...waive('unreachable: the settings migrations call migrateProjectId only for a project whose id differs from its non-empty deterministic id (settings-runtime.js), and reconcileProjects always with an array (`|| []`)', [
    `${S}migrateProjectId>runExclusive(callback):then if (!oldId || !newId || oldId === newId)`,
    `${S}migrateProjectId>runExclusive(callback):decides !oldId (operand 1 of || chain !oldId || !newId || oldId === newId)`,
    `${S}migrateProjectId>runExclusive(callback):decides !newId (operand 2 of || chain !oldId || !newId || oldId === newId)`,
    `${S}reconcileProjects>runExclusive(callback):decides !Array.isArray(projects) (operand 2 of || chain manifest.icons.length === 0 || !Array.isArray(pro…~9218b92f)`,
  ]),
  ...waive('unreachable through the routes: every route reads the migrated settings first, and their reconcileProjects drops an entry whose file is missing and moves an entry found by path to the project\'s id, under the same lock and before the route\'s own lookup; nothing the harness does can come between the two', [
    `${S}resolveIcon>runExclusive(callback):then if (!(await pathExists(filePath)))`,
    `${S}entryForProject:decides manifest.icons.find((entry) => entry.projectPath …~6a5d58ae (operand 2 of || chain manifest.icons.find( (entry) => entry.projectId =…~ba4f639f)`,
  ]),
  ...waive(TEMPORARY, [
    `${S}writeManifestUnlocked:catch catch (error)`,
    `${S}writeManifestUnlocked:call fsPromises.rm(temporaryPath, { force: true }).catch(() => {})`,
    `${S}writeManifestUnlocked:throw error`,
    `${S}replaceIcon>runExclusive(callback):else if (manifestInstalled) (no else)`,
    `${S}replaceIcon>runExclusive(callback):else if (finalInstalled) (no else)`,
    `${S}migrateProjectId>runExclusive(callback):catch catch (error)`,
    `${S}migrateProjectId>runExclusive(callback):then if (targetInstalled)`,
    `${S}migrateProjectId>runExclusive(callback):else if (targetInstalled) (no else)`,
    `${S}migrateProjectId>runExclusive(callback):call fsPromises.rm(nextPath, { force: true }).catch(() => {})`,
    `${S}migrateProjectId>runExclusive(callback):then if (hadPreviousTarget)#2`,
    `${S}migrateProjectId>runExclusive(callback):else if (hadPreviousTarget) (no else)#2`,
    `${S}migrateProjectId>runExclusive(callback):call fsPromises.rename(backupPath, nextPath).catch(() => {})`,
    `${S}migrateProjectId>runExclusive(callback):call fsPromises.rm(temporaryPath, { force: true }).catch(() => {})`,
    `${S}migrateProjectId>runExclusive(callback):throw error`,
    `${S}reconcileProjects>runExclusive(callback):catch catch (error)`,
    `${S}reconcileProjects>runExclusive(callback):call fsPromises.rm?.(temporaryPath, { force: true })`,
    `${S}reconcileProjects>runExclusive(callback):throw error`,
  ]),
  ...waive('unreachable: the callback of a cleanup\'s .catch runs only when that cleanup itself fails (an rm with force of a file the same call just wrote or renamed, a rename back of the backup it just made, a manifest write after one that succeeded under the same lock); no state the harness can make between exchanges reaches that inside one request', [
    `${S}writeManifestUnlocked>fsPromises.rm(temporaryPath, { force: t…~f5e8eb5b(callback):function fsPromises.rm(temporaryPath, { force: t…~f5e8eb5b(callback)`,
    `${S}replaceIcon>runExclusive(callback)>writeManifestUnlocked(previousManifest)…~a93eb90c(callback):function writeManifestUnlocked(previousManifest)…~a93eb90c(callback)`,
    `${S}replaceIcon>runExclusive(callback)>fsPromises.rm(finalPath, { force: true …~c9defa1a(callback):function fsPromises.rm(finalPath, { force: true …~c9defa1a(callback)`,
    `${S}replaceIcon>runExclusive(callback)>fsPromises.rename(backupPath, finalPath…~555a911d(callback):function fsPromises.rename(backupPath, finalPath…~555a911d(callback)`,
    `${S}replaceIcon>runExclusive(callback)>fsPromises.rm(temporaryPath, { force: t…~f5e8eb5b(callback):function fsPromises.rm(temporaryPath, { force: t…~f5e8eb5b(callback)`,
    `${S}replaceIcon>runExclusive(callback)>fsPromises.rm(backupPath, { force: true…~320893bd(callback):function fsPromises.rm(backupPath, { force: true…~320893bd(callback)`,
    `${S}deleteIcon>runExclusive(callback)>writeManifestUnlocked(previousManifest)…~a93eb90c(callback):function writeManifestUnlocked(previousManifest)…~a93eb90c(callback)`,
    `${S}migrateProjectId>runExclusive(callback)>fsPromises.rm(nextPath, { force: true }…~7d195f23(callback):function fsPromises.rm(nextPath, { force: true }…~7d195f23(callback)`,
    `${S}migrateProjectId>runExclusive(callback)>fsPromises.rename(backupPath, nextPath)…~572da3a4(callback):function fsPromises.rename(backupPath, nextPath)…~572da3a4(callback)`,
    `${S}migrateProjectId>runExclusive(callback)>fsPromises.rm(temporaryPath, { force: t…~f5e8eb5b(callback):function fsPromises.rm(temporaryPath, { force: t…~f5e8eb5b(callback)`,
    `${S}migrateProjectId>runExclusive(callback)>fsPromises.rm(backupPath, { force: true…~320893bd(callback):function fsPromises.rm(backupPath, { force: true…~320893bd(callback)`,
    `${S}migrateProjectId>runExclusive(callback)>fsPromises.rm(oldPath, { force: true })…~4d72f1be(callback):function fsPromises.rm(oldPath, { force: true })…~4d72f1be(callback)`,
    `${S}reconcileProjects>runExclusive(callback)>Promise.resolve(fsPromises.rm?.(tempora…~eb3dcdb2(callback):function Promise.resolve(fsPromises.rm?.(tempora…~eb3dcdb2(callback)`,
  ]),
});

/** The errors a write call can meet (census `error` items). */
export const CENSUS_ERRORS = Object.freeze([]);
