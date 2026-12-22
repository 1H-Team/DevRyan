// The scenarios of the themes group (BH14): `GET /api/config/themes`, registered by registerSettingsUtilityRoutes
// (lib/opencode/core-routes.js) over the theme runtime (lib/opencode/theme-runtime.js), composed by
// themes-composition.mjs. The route answers `{ themes }`: every entry of <config root>/themes, in the order
// Node's readdir gives (libuv sorts names by their bytes), that is a regular file (by its directory entry, so a
// link is skipped) named `*.json` in any letter case, of 512 KiB or less, whose text (UTF-8, replacement
// characters for bytes that are not UTF-8, a byte-order mark kept) JSON.parse reads as a theme: metadata with a
// non-blank string id and name and a variant `light` or `dark`, and colors with the 43 fields the client needs,
// each a non-blank string. A theme is answered as parsed (every other key kept where it was) with its metadata
// rewritten: id and name trimmed, description '' unless a string, version '1.0.0' unless a non-blank string,
// tags the non-blank strings of an array (else []). A later file with an id seen before is skipped. A folder
// that is missing, unreadable or not a folder answers no themes.
//
// The config root is <HOME>/.config/devryan (the arm's HOME, `home:` paths), or <HOME>/.config/openchamber while
// that legacy folder holds the data; it is decided once, when the server composes (scenario `legacy-root`).
// Principal classes: as for the other groups (scenarios/magic-prompts.mjs).
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { PRINCIPALS, defineScenario, jsonBody, rawBody, step } from '../scenario.mjs';

const principals = Object.fromEntries(['local-admin', 'managed-admin', 'managed-developer', 'remote-unauthenticated'].map((name) => [name, PRINCIPALS[name]]));
const BASE = '/api/config/themes';
const ROOT = 'home:.config/devryan';
const THEMES = `${ROOT}/themes`;
const LEGACY = 'home:.config/openchamber';
const KIB = 1024;
const MANAGED_WAIVER = { outcome: 'inconclusive', checks: ['principal-unavailable'], reason: 'managed principals need the Supabase-backed runtime, which the reference group host does not run (design §6, pilot scope; inventory B12); for them the multi-user runtime answers this path' };
const EDGE_WAIVER = { outcome: 'inconclusive', checks: ['edge-exchange'], reason: 'an edge exchange: the edge answers it before the group (design §2.1); it is compared reference against reference only, and no candidate is sent it' };
const TAIL_WAIVER = { outcome: 'inconclusive', checks: ['tail-exchange'], reason: 'a tail exchange: a method or spelling no route of the group takes, answered by what the server composes after the group (the group host\'s stand-in); compared reference against reference only, and no candidate is sent it' };

const get = (principal = 'local-admin', extra = {}) => ({ method: 'GET', target: BASE, principal, ...extra });

// ------------------------------------------------------------------ themes
/** The 43 color fields normalizeThemeJson requires, by group. */
const REQUIRED = Object.freeze({
  primary: ['base', 'foreground'],
  surface: ['background', 'foreground', 'muted', 'mutedForeground', 'elevated', 'elevatedForeground', 'subtle'],
  interactive: ['border', 'selection', 'selectionForeground', 'focusRing', 'hover'],
  status: ['error', 'errorForeground', 'errorBackground', 'errorBorder', 'warning', 'warningForeground', 'warningBackground', 'warningBorder', 'success', 'successForeground', 'successBackground', 'successBorder', 'info', 'infoForeground', 'infoBackground', 'infoBorder'],
  base: ['background', 'foreground', 'keyword', 'string', 'number', 'function', 'variable', 'type', 'comment', 'operator'],
  highlights: ['diffAdded', 'diffRemoved', 'lineNumber'],
});
const fill = (keys, seed) => Object.fromEntries(keys.map((key, index) => [key, `#${crypto.createHash('sha1').update(`${seed}:${key}:${index}`).digest('hex').slice(0, 6)}`]));
/** A complete set of colors (each a distinct hex text from `seed`). */
const colors = (seed) => ({
  primary: fill(REQUIRED.primary, seed),
  surface: fill(REQUIRED.surface, seed),
  interactive: fill(REQUIRED.interactive, seed),
  status: fill(REQUIRED.status, seed),
  syntax: { base: fill(REQUIRED.base, seed), highlights: fill(REQUIRED.highlights, seed) },
});
/** A valid theme: metadata (`id`, `name`, `variant`, then `extra`) and colors. */
const theme = (id, name, variant = 'dark', extra = {}) => ({ metadata: { id, name, variant, ...extra }, colors: colors(id) });
const text = (value) => Buffer.from(`${JSON.stringify(value, null, 2)}\n`);
const write = (file, data) => ({ op: 'write', path: `${THEMES}/${file}`, data: Buffer.isBuffer(data) ? data : typeof data === 'string' ? Buffer.from(data) : text(data) });
/** Writes `files` (name → bytes, text or value) under `<home>/<relative>`. */
const seed = (home, relative, files) => {
  const folder = path.join(home, ...relative.split('/'));
  fs.mkdirSync(folder, { recursive: true });
  for (const [name, data] of Object.entries(files)) fs.writeFileSync(path.join(folder, name), Buffer.isBuffer(data) ? data : typeof data === 'string' ? Buffer.from(data) : text(data));
};
/** A theme with one field changed by `edit(value)` (a deep copy). */
const edited = (id, edit) => { const value = theme(id, `Theme ${id}`); edit(value); return value; };

/** Both principals' answers, a theme's defaults, the folder's entries and their order, the folder's states. */
export const READS = defineScenario({
  id: 'themes.reads', group: 'themes',
  description: 'the answer for each principal class, a theme\'s defaults, which entries count and in what order, duplicates, and the folder missing, empty or not a folder',
  principals,
  fixture: () => {},
  steps: (v) => [
    step.exchange('get-no-folder', get()),
    step.external('make-config', { op: 'mkdir', path: 'home:.config' }),
    step.external('make-root', { op: 'mkdir', path: ROOT }),
    step.external('make-themes', { op: 'mkdir', path: THEMES }),
    step.exchange('get-empty-folder', get()),
    step.external('first', write('ocean.json', theme(v.text('text.ocean-id', 'ocean'), v.text('text.ocean-name', 'Ocean')))),
    step.exchange('get-one', get()),
    step.exchange('get-remote', { ...get('remote-unauthenticated'), edge: true }),
    step.exchange('get-managed-admin', get('managed-admin')),
    step.exchange('get-managed-developer', get('managed-developer')),
    // Order: libuv sorts by bytes (upper case before lower case, digits before letters, '10' before '9').
    step.external('upper', write('Zed.json', theme('zed', 'Zed', 'light'))),
    step.external('ten', write('10.json', theme('ten', 'Ten'))),
    step.external('nine', write('9.json', theme('nine', 'Nine', 'light'))),
    step.external('accented', write('été.json', theme('ete', 'Été'))),
    step.external('hidden', write('.json', theme('hidden', 'Hidden'))),
    step.external('upper-extension', write('loud.JSON', theme('loud', 'Loud'))),
    step.external('mixed-extension', write('mixed.Json', theme('mixed', 'Mixed'))),
    step.external('other-extension', write('ocean.json.bak', theme('backup', 'Backup'))),
    step.external('jsonl', write('lines.jsonl', theme('lines', 'Lines'))),
    step.external('text-file', write('notes.txt', 'not a theme\n')),
    step.external('no-extension', write('json', theme('bare', 'Bare'))),
    step.external('folder-named-json', { op: 'mkdir', path: `${THEMES}/folder.json` }),
    step.external('in-folder', write('folder.json/inner.json', theme('inner', 'Inner'))),
    step.exchange('get-ordered', get()),
    // A later file with an id seen before (after trimming) is skipped; the first one stays.
    step.external('duplicate', write('pacific.json', theme('  ocean\t', 'Pacific'))),
    step.external('duplicate-earlier', write('aaa.json', theme('ocean ', 'Atlantic'))),
    step.exchange('get-duplicates', get()),
    step.exchange('get-again', get()),
    step.concurrent('two-gets', [['a', get()], ['b', get()]]),
    step.external('delete-themes', { op: 'delete', path: THEMES }),
    step.exchange('get-deleted', get()),
    step.external('file-at-themes', { op: 'write', path: THEMES, data: Buffer.from('not a folder\n') }),
    step.exchange('get-file-at-themes', get()),
    step.external('delete-file-at-themes', { op: 'delete', path: THEMES }),
    step.external('themes-link', { op: 'symlink', path: THEMES, target: 'elsewhere' }),
    step.exchange('get-dangling-folder-link', get()),
    step.external('link-target', { op: 'write', path: `${ROOT}/elsewhere/linked.json`, data: text(theme('linked', 'Linked')) }),
    step.exchange('get-folder-link', get()),
  ],
  waivers: Object.fromEntries([
    ...['get-managed-admin', 'get-managed-developer'].map((id) => [id, MANAGED_WAIVER]),
    ['get-remote', EDGE_WAIVER],
  ]),
});

/** Every check of normalizeThemeJson, each failing alone, and what a passing theme keeps or rewrites. */
export const VALIDATION = defineScenario({
  id: 'themes.validation', group: 'themes',
  description: 'each check a theme can fail, alone; the metadata rewrites (trim, description, version, tags)',
  principals,
  fixture: (_root, _v, { home }) => {
    const bad = {
      'null.json': 'null\n',
      'false.json': 'false\n',
      'zero.json': '0\n',
      'number.json': '5\n',
      'string.json': '"a theme"\n',
      'array.json': text([theme('in-array', 'In array')]),
      'empty-object.json': '{}\n',
      'no-metadata.json': edited('no-metadata', (value) => { delete value.metadata; }),
      'metadata-null.json': edited('metadata-null', (value) => { value.metadata = null; }),
      'metadata-string.json': edited('metadata-string', (value) => { value.metadata = 'metadata'; }),
      'metadata-array.json': edited('metadata-array', (value) => { value.metadata = ['metadata-array', 'Theme', 'dark']; }),
      'no-colors.json': edited('no-colors', (value) => { delete value.colors; }),
      'colors-number.json': edited('colors-number', (value) => { value.colors = 1; }),
      'colors-array.json': edited('colors-array', (value) => { value.colors = [value.colors]; }),
      'id-missing.json': edited('id-missing', (value) => { delete value.metadata.id; }),
      'id-number.json': edited('id-number', (value) => { value.metadata.id = 7; }),
      'id-blank.json': edited('id-blank', (value) => { value.metadata.id = ' \t\n'; }),
      'id-unicode-blank.json': edited('id-unicode-blank', (value) => { value.metadata.id = '　﻿  '; }),
      'name-missing.json': edited('name-missing', (value) => { delete value.metadata.name; }),
      'name-blank.json': edited('name-blank', (value) => { value.metadata.name = ''; }),
      'variant-missing.json': edited('variant-missing', (value) => { delete value.metadata.variant; }),
      'variant-case.json': edited('variant-case', (value) => { value.metadata.variant = 'Dark'; }),
      'variant-spaced.json': edited('variant-spaced', (value) => { value.metadata.variant = 'light '; }),
      'variant-other.json': edited('variant-other', (value) => { value.metadata.variant = 'dim'; }),
      ...Object.fromEntries(['primary', 'surface', 'interactive', 'status'].map((group) => [`no-${group}.json`, edited(`no-${group}`, (value) => { delete value.colors[group]; })])),
      'primary-string.json': edited('primary-string', (value) => { value.colors.primary = '#ffffff'; }),
      'primary-zero.json': edited('primary-zero', (value) => { value.colors.primary = 0; }),
      'no-syntax.json': edited('no-syntax', (value) => { delete value.colors.syntax; }),
      'syntax-string.json': edited('syntax-string', (value) => { value.colors.syntax = 'syntax'; }),
      'syntax-true.json': edited('syntax-true', (value) => { value.colors.syntax = true; }),
      'no-syntax-base.json': edited('no-syntax-base', (value) => { delete value.colors.syntax.base; }),
      'syntax-base-null.json': edited('syntax-base-null', (value) => { value.colors.syntax.base = null; }),
      'no-syntax-highlights.json': edited('no-syntax-highlights', (value) => { delete value.colors.syntax.highlights; }),
      // Each required field missing, blank, or not a string, one theme each.
      ...Object.fromEntries(Object.entries(REQUIRED).flatMap(([group, keys]) => keys.map((key) => {
        const id = `missing-${group}-${key}`;
        return [`${id}.json`, edited(id, (value) => { const owner = group === 'base' || group === 'highlights' ? value.colors.syntax[group] : value.colors[group]; delete owner[key]; })];
      }))),
      'color-blank.json': edited('color-blank', (value) => { value.colors.status.info = '   '; }),
      'color-unicode-blank.json': edited('color-unicode-blank', (value) => { value.colors.surface.subtle = '  '; }),
      'color-number.json': edited('color-number', (value) => { value.colors.primary.base = 255; }),
      'color-object.json': edited('color-object', (value) => { value.colors.primary.foreground = { r: 1 }; }),
      'color-null.json': edited('color-null', (value) => { value.colors.syntax.highlights.lineNumber = null; }),
    };
    const good = {
      'good-trimmed.json': theme('  trimmed-id\n', '　Trimmed name﻿', 'light', { description: 'kept as is ', version: ' 2.0 ', tags: ['  a ', '', ' ', 'b', 3, null, { tag: 'c' }, ['d'], ' ', 'e '] }),
      'good-defaults.json': theme('defaults', 'Defaults', 'dark', { description: 12, version: '   ', tags: 'not an array' }),
      'good-version-number.json': theme('version-number', 'Version number', 'dark', { version: 2, tags: { 0: 'x' }, description: null }),
      'good-order.json': { colors: colors('order'), extra: [1, 2], metadata: { tags: ['t'], version: '3', variant: 'light', custom: true, name: 'Order', id: 'order', description: 'Keys after' } },
    };
    seed(home, '.config/devryan/themes', { ...bad, ...good });
  },
  steps: () => [
    step.exchange('get-validated', get()),
  ],
});

/** JSON as V8 parses and writes it: key order, repeated keys, __proto__, numbers, strings, escapes, depth. */
export const VALUES = defineScenario({
  id: 'themes.values', group: 'themes',
  description: 'what JSON.parse and JSON.stringify do to the rest of a theme: key order, repeated keys, numbers, strings and escapes, a deep value',
  principals,
  fixture: () => {},
  steps: () => {
    const base = theme('values', 'Values');
    const body = JSON.stringify(base);
    const inner = body.slice(1, -1);
    const deep = (depth) => `${'['.repeat(depth)}0${']'.repeat(depth)}`;
    return [
      // Index-like keys first, ascending (below 2^32 - 1, canonical); the rest where first defined; a repeated key keeps its first place and last value.
      step.external('keys', write('keys.json', `{"z":1,"10":2,"2":3,"01":4,"4294967294":5,"4294967295":6,"-1":7,"1.5":8,"a":9,"z":10,"__proto__":{"x":1},"constructor":11,${inner},"metadata":{"9":"nine","id":"keys","name":"Keys","variant":"dark","id":"keys-last","1":"one"}}`)),
      step.exchange('get-keys', get()),
      step.external('delete-keys', { op: 'delete', path: `${THEMES}/keys.json` }),
      step.external('numbers', write('numbers.json', `{${inner},"n":[0,-0,0.0,1.0,1e21,1e-7,123456789012345678901234567890,0.1,100,1E2,-1.5e-10,5e-324,1e400,-1e400,9007199254740993,1.7976931348623157e308,0.000001,1e-6,2e-7,123e-20]}`)),
      step.exchange('get-numbers', get()),
      step.external('delete-numbers', { op: 'delete', path: `${THEMES}/numbers.json` }),
      step.external('strings', write('strings.json', Buffer.concat([
        Buffer.from(`{${inner},"s":["\\u0000\\u001f\\u007f\\b\\f\\n\\r\\t\\"\\\\\\/","\\u2028\\u2029","\\ud83d\\ude00","\\ud800","\\udc00x","\\ud800\\ud800","é中😀","  raw","`),
        Buffer.from([0xff, 0xc3, 0x28, 0xe2, 0x82, 0xf0, 0x9f, 0x98, 0xed, 0xa0, 0x80]),
        Buffer.from('","\\u00e9\\uFFFD\\uffff"],"metadata":{"id":"\\ud800","name":"\\ud83d\\ude00 Smile","variant":"light","tags":["\\udfff","x\\u0000"]}}'),
      ]))),
      step.exchange('get-strings', get()),
      step.external('delete-strings', { op: 'delete', path: `${THEMES}/strings.json` }),
      step.external('whitespace', write('whitespace.json', `\t\r\n {${inner.replace(/,/g, ' ,\n\t')}} \n\r\t`)),
      step.exchange('get-whitespace', get()),
      step.external('delete-whitespace', { op: 'delete', path: `${THEMES}/whitespace.json` }),
      step.external('deep', write('deep.json', `{${inner},"deep":${deep(100000)},"wide":[${Array.from({ length: 2000 }, (_, index) => `{"k${index}":${index}}`).join(',')}]}`)),
      step.exchange('get-deep', get()),
      step.external('delete-deep', { op: 'delete', path: `${THEMES}/deep.json` }),
      // What JSON.parse refuses: the file is skipped.
      step.external('refused', write('trailing-comma.json', `{${inner},}`)),
      step.external('refused-garbage', write('garbage.json', `${body} x`)),
      step.external('refused-comment', write('comment.json', `// theme\n${body}`)),
      step.external('refused-single-quotes', write('single.json', body.replace('"metadata"', "'metadata'"))),
      step.external('refused-raw-tab', write('raw-tab.json', body.replace('"Values"', '"Val\tues"'))),
      step.external('refused-bad-escape', write('bad-escape.json', body.replace('"Values"', '"\\x41"'))),
      step.external('refused-lone-escape', write('lone-escape.json', body.replace('"Values"', '"\\ud8"'))),
      step.external('refused-nan', write('nan.json', `{${inner},"n":NaN}`)),
      step.external('refused-plus', write('plus.json', `{${inner},"n":+1}`)),
      step.external('refused-leading-zero', write('leading-zero.json', `{${inner},"n":01}`)),
      step.external('refused-empty', write('empty.json', '')),
      // Its own id, so a theme read without the mark would be answered (not skipped as a duplicate of values.json).
      step.external('refused-bom', write('bom.json', Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), Buffer.from(JSON.stringify(theme('bom', 'Bom')))]))),
      step.external('refused-non-utf8-outside', write('non-utf8.json', Buffer.concat([Buffer.from(body.slice(0, -1)), Buffer.from([0x2c, 0xff, 0x3a, 0x31, 0x7d])]))),
      step.external('refused-utf16', write('utf16.json', Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(body, 'utf16le')]))),
      step.external('valid-beside', write('values.json', body)),
      step.exchange('get-refused', get()),
    ];
  },
});

/** The files' and the folder's states: unreadable, links, the size limit. */
export const FILE_STATES = defineScenario({
  id: 'themes.file-states', group: 'themes',
  description: 'an unreadable file, a read-only file, a link to a theme, a dangling link, a theme at the 512 KiB limit and one byte over',
  principals,
  fixture: (_root, _v, { home }) => { seed(home, '.config/devryan/themes', { 'plain.json': theme('plain', 'Plain') }); },
  steps: () => {
    const limited = (id, size) => {
      const value = theme(id, `Limit ${id}`);
      const bare = Buffer.from(JSON.stringify({ ...value, pad: '' }));
      const pad = size - bare.length;
      if (pad < 0) throw new Error('themes scenario: the padded theme is already over its size');
      return Buffer.from(JSON.stringify({ ...value, pad: 'p'.repeat(pad) }));
    };
    return [
      // Modes set by rewriting the file (a chmod alone changes no mtime, and the comparer checks a changed file's mtime).
      step.external('unreadable-mode', { op: 'write', path: `${THEMES}/unreadable.json`, data: text(theme('unreadable', 'Unreadable')), mode: 0o000 }),
      step.exchange('get-unreadable-file', get()),
      // A file of mode 0000 cannot be written over: it is removed first. A folder that cannot be listed is not
      // staged: the driver's own walk of the tracked roots cannot read it either; its readdir error takes the
      // same `catch` as the missing folder and the file at the folder's path (themes.reads), which answers [].
      step.external('unreadable-removed', { op: 'delete', path: `${THEMES}/unreadable.json` }),
      step.external('read-only-file', { op: 'write', path: `${THEMES}/unreadable.json`, data: text(theme('read-only', 'Read only')), mode: 0o444 }),
      step.exchange('get-read-only-file', get()),
      step.external('link-target', { op: 'write', path: `${ROOT}/target.json`, data: text(theme('link-target', 'Link target')) }),
      step.external('link', { op: 'symlink', path: `${THEMES}/link.json`, target: '../target.json' }),
      step.external('dangling', { op: 'symlink', path: `${THEMES}/dangling.json`, target: '../missing.json' }),
      step.exchange('get-links', get()),
      step.external('at-limit', write('at-limit.json', limited('at-limit', 512 * KIB))),
      step.external('over-limit', write('over-limit.json', limited('over-limit', 512 * KIB + 1))),
      step.exchange('get-limit', get()),
      step.external('large-unicode', write('large-unicode.json', theme('large', 'Large', 'dark', { description: 'é中😀 "\\'.repeat(20000) }))),
      step.exchange('get-large', get()),
    ];
  },
});

/** The config root, decided once when the server composes: the legacy folder while it holds the data. */
export const LEGACY_ROOT = defineScenario({
  id: 'themes.legacy-root', group: 'themes',
  description: 'the themes of <HOME>/.config/openchamber while that folder holds the data (a real folder, or a link elsewhere), else of <HOME>/.config/devryan; read again after each restart',
  principals,
  fixture: (_root, _v, { home }) => {
    seed(home, '.config/openchamber/themes', { 'old.json': theme('legacy', 'Legacy') });
    seed(home, '.config/devryan/themes', { 'new.json': theme('current', 'Current') });
  },
  steps: () => [
    step.exchange('get-legacy-folder', get()),
    step.external('remove-legacy', { op: 'delete', path: LEGACY }),
    step.exchange('get-still-legacy', get()),
    step.restart('restart-without-legacy'),
    step.exchange('get-current', get()),
    step.external('legacy-link-to-root', { op: 'symlink', path: LEGACY, target: 'devryan' }),
    step.restart('restart-link-to-root'),
    step.exchange('get-link-to-root', get()),
    step.external('remove-link', { op: 'delete', path: LEGACY }),
    step.external('elsewhere', { op: 'write', path: 'home:elsewhere/themes/far.json', data: text(theme('far', 'Far')) }),
    step.external('legacy-link-elsewhere', { op: 'symlink', path: LEGACY, target: '../elsewhere' }),
    step.restart('restart-link-elsewhere'),
    step.exchange('get-link-elsewhere', get()),
    step.external('remove-link-again', { op: 'delete', path: LEGACY }),
    step.external('legacy-dangling', { op: 'symlink', path: LEGACY, target: '../nowhere' }),
    step.restart('restart-dangling'),
    step.exchange('get-dangling-legacy', get()),
    step.external('remove-dangling', { op: 'delete', path: LEGACY }),
    step.external('legacy-file', { op: 'write', path: LEGACY, data: Buffer.from('not a folder\n') }),
    step.restart('restart-legacy-file'),
    step.exchange('get-legacy-file', get()),
    step.external('remove-legacy-file', { op: 'delete', path: LEGACY }),
    step.external('remove-root', { op: 'delete', path: ROOT }),
    step.external('legacy-again', { op: 'write', path: `${LEGACY}/themes/back.json`, data: text(theme('back', 'Back')) }),
    step.restart('restart-legacy-only'),
    step.exchange('get-legacy-only', get()),
  ],
});

/**
 * What Express gives the route: conditional forms, HEAD, routing forms, bodies the route never reads (no shared
 * parser takes this path), and the methods and spellings the tail answers.
 */
export const REQUEST_FORMS = defineScenario({
  id: 'themes.request-forms', group: 'themes',
  description: 'routing, conditional and body forms of the route, and what the tail answers',
  principals,
  fixture: (_root, v, { home }) => { seed(home, '.config/devryan/themes', { 'seeded.json': theme(v.text('text.seeded-id', 'seeded'), v.text('text.seeded-name', 'Seeded')) }); },
  steps: (v) => {
    const answer = JSON.stringify({ themes: [{ ...theme('seeded', 'Seeded'), metadata: { id: 'seeded', name: 'Seeded', variant: 'dark', description: '', version: '1.0.0', tags: [] } }] });
    const etag = v.token('etag.seeded', `W/"${Buffer.byteLength(answer).toString(16)}-${crypto.createHash('sha1').update(answer, 'utf8').digest('base64').slice(0, 27)}"`);
    return [
      step.exchange('get-etag', get()),
      step.exchange('get-if-none-match', get('local-admin', { headers: [['If-None-Match', etag]] })),
      step.exchange('get-if-none-match-list', get('local-admin', { headers: [['If-None-Match', `W/"0-x", ${etag}`]] })),
      step.exchange('get-if-none-match-other', get('local-admin', { headers: [['If-None-Match', v.token('etag.other', 'W/"1c-0000000000000000000000000000"')]] })),
      step.exchange('get-if-none-match-star', get('local-admin', { headers: [['If-None-Match', '*']] })),
      step.exchange('get-if-none-match-no-cache', get('local-admin', { headers: [['If-None-Match', etag], ['Cache-Control', 'no-cache']] })),
      step.exchange('get-if-modified-since', get('local-admin', { headers: [['If-Modified-Since', v.token('date.modified-since', 'Tue, 01 Jan 2030 00:00:00 GMT')]] })),
      step.exchange('get-accept-gzip', get('local-admin', { headers: [['Accept-Encoding', 'gzip']] })),
      step.exchange('get-accept-br', get('local-admin', { headers: [['Accept-Encoding', 'br, gzip;q=0.5']] })),
      step.exchange('head', { ...get(), method: 'HEAD' }),
      step.exchange('get-trailing-slash', { ...get(), target: `${BASE}/` }),
      step.exchange('get-other-case', { ...get(), target: '/API/Config/Themes' }),
      step.exchange('get-query', { ...get(), target: `${BASE}?x=1&themes=none` }),
      step.exchange('get-json-body', { ...get(), headers: [['Content-Type', 'application/json']], body: jsonBody({ themes: [] }) }),
      step.exchange('get-malformed-json-body', { ...get(), headers: [['Content-Type', 'application/json']], body: rawBody('{"themes":') }),
      step.exchange('get-form-body', { ...get(), headers: [['Content-Type', 'application/x-www-form-urlencoded']], body: rawBody('themes=none') }),
      step.exchange('get-text-body', { ...get(), headers: [['Content-Type', 'text/plain']], body: rawBody('ignored') }),
      // What the tail answers.
      step.exchange('post-path', { method: 'POST', target: BASE, headers: [['Content-Type', 'application/json']], body: jsonBody({ themes: [] }), principal: 'local-admin', tail: true }),
      step.exchange('put-path', { method: 'PUT', target: BASE, headers: [['Content-Type', 'application/json']], body: jsonBody({ themes: [] }), principal: 'local-admin', tail: true }),
      step.exchange('delete-path', { method: 'DELETE', target: BASE, principal: 'local-admin', tail: true }),
      step.exchange('options-path', { method: 'OPTIONS', target: BASE, principal: 'local-admin', tail: true }),
      step.exchange('patch-path', { method: 'PATCH', target: BASE, principal: 'local-admin', tail: true }),
      step.exchange('get-literal-encoded', { ...get(), target: '/api/config/them%65s', tail: true }),
      step.exchange('get-empty-segment', { ...get(), target: '//api/config/themes', tail: true }),
      step.exchange('get-double-slash', { ...get(), target: `${BASE}//`, tail: true }),
      step.exchange('get-sub-path', { ...get(), target: `${BASE}/x`, tail: true }),
      step.exchange('get-after', get()),
    ];
  },
  waivers: Object.fromEntries(['post-path', 'put-path', 'delete-path', 'options-path', 'patch-path', 'get-literal-encoded', 'get-empty-segment', 'get-double-slash', 'get-sub-path'].map((id) => [id, TAIL_WAIVER])),
});

export const SCENARIOS = Object.freeze([READS, VALIDATION, VALUES, FILE_STATES, LEGACY_ROOT, REQUEST_FORMS]);

/** The census waivers (coverage-census.mjs): items of the group no scenario can exercise, each with why. */
const waive = (reason, ids) => Object.fromEntries(ids.map((id) => [id, { reason }]));
const ROUTES = 'core-routes.js';
const RUNTIME = 'theme-runtime.js';
export const CENSUS_WAIVERS = Object.freeze({
  ...Object.fromEntries(['managed-admin', 'managed-developer'].map((principalClass) => [`principal ${principalClass} GET /api/config/themes`, { reason: MANAGED_WAIVER.reason }])),
  ...waive('unreachable: readCustomThemesFromDisk never rejects (its whole body is inside a try whose catch answers []), so the route handler\'s catch and its 500 answer are never taken', [
    `${ROUTES}:registerSettingsUtilityRoutes>GET /api/config/themes handler:catch catch (error)`,
    `${ROUTES}:registerSettingsUtilityRoutes>GET /api/config/themes handler:answer res.status(500).json({ error: error instanceof Error ? error.message : 'Failed to load cu…~1a70b174`,
    `${ROUTES}:registerSettingsUtilityRoutes>GET /api/config/themes handler:true error instanceof Error ? error.message`,
    `${ROUTES}:registerSettingsUtilityRoutes>GET /api/config/themes handler:false error instanceof Error : 'Failed to load custom themes'`,
  ]),
  ...waive('unreachable without a race: a directory entry readdir gives as a regular file is stat\'d as one unless another process replaces it between the two calls, which no step can time', [
    `${RUNTIME}:createThemeRuntime>readCustomThemesFromDisk:then if (!stat.isFile())`,
  ]),
  ...waive('unreachable: every rejection of fs.promises.readdir is a non-null Error object, so the first two operands of the ENOENT test are always true (the third is decided both ways: the missing folder and the file at the folder\'s path)', [
    `${RUNTIME}:createThemeRuntime>readCustomThemesFromDisk:decides error (operand 1 of && chain error && typeof error === 'object' && error.code …~81461a19)`,
    `${RUNTIME}:createThemeRuntime>readCustomThemesFromDisk:decides typeof error === 'object' (operand 2 of && chain error && typeof error === 'object' && error.code …~81461a19)`,
  ]),
});

/** The errors a write call can meet (census `error` items): the group writes nothing. */
export const CENSUS_ERRORS = Object.freeze([]);
