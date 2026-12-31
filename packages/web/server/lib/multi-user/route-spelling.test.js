// The access gate decides on the text of a path, and Express picks the handler
// by matching it. This test sends every registered route in other spellings to
// the real gate in front of a real Express app and holds both to one rule: a
// request that reaches a handler reaches one whose own, plainly written route
// the same person may use.
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import express from 'express';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

import { ROUTE_FAMILIES, routeFormRefusal, TWO_WORD_FAMILIES } from './route-form.js';
import { createMultiUserRuntime } from './runtime.js';
import { concretePath, createManagedPolicyHarness, enumerateServerRoutes } from './test-route-registry.js';

const SERVER_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const source = (file) => fs.readFileSync(path.join(SERVER_ROOT, file), 'utf8');

// How the product matches, read from the product: constructWebHost cannot run here.
const appSettings = () => {
  const text = source('application.js');
  const start = text.indexOf('const app = express();');
  const beforeFirstRoute = text.slice(start, text.indexOf('app.use(', start));
  return [...beforeFirstRoute.matchAll(/app\.enable\('([^']+)'\)/g)].map((match) => match[1]);
};
const facadeOptions = () => {
  const literal = source('lib/opencode/v2/facade-routes.js').match(/express\.Router\(\{([^}]*)\}\)/)?.[1] ?? '';
  return { caseSensitive: /caseSensitive: true/.test(literal), strict: /strict: true/.test(literal) };
};

// Path mounts that answer themselves; every other mount hands the request on.
const ANSWERING_MOUNTS = new Set([
  '/api/opencode-v2', '/api/devryan/interviews', '/api/preview/proxy', '/api/provider/openai/oauth',
  '/api/devryan/session/:sessionID/changes',
]);
const NOBODY = { cookie: '', principal: null };

describe('one route, one spelling', () => {
  let harness;
  let entries;
  let gate;
  let server;
  let bare;
  let people;
  const agent = new http.Agent({ keepAlive: true, maxSockets: 24 });

  const listen = (app) => new Promise((resolve) => {
    const created = http.createServer(app);
    created.listen(0, '127.0.0.1', () => resolve(created));
  });

  /** The registered routes in their order, each answering with its own name. */
  const compose = (withGate) => {
    const app = express();
    for (const setting of appSettings()) app.enable(setting);
    const facade = express.Router(facadeOptions());
    let facadeMounted = false;
    for (const entry of [...entries, ...(withGate ? [gate] : [])].sort((left, right) => left.order - right.order)) {
      if (entry === gate) { app.use('/api', gate.handlers[0]); continue; }
      if (entry.method === 'USE' && !ANSWERING_MOUNTS.has(entry.path)) continue;
      const answer = (_req, res) => { res.set('x-route', encodeURIComponent(`${entry.method} ${entry.path}`)); res.json({}); };
      const pattern = entry.path.startsWith('regex:') ? new RegExp(entry.path.slice('regex:'.length)) : entry.path;
      if (!entry.viaRouter) { app[entry.method.toLowerCase()](pattern, answer); continue; }
      if (!facadeMounted) { app.use('/api', facade); facadeMounted = true; }
      facade[entry.method.toLowerCase()](pattern.slice('/api'.length), answer);
    }
    app.use((error, _req, res, _next) => res.status(error.statusCode ?? error.status ?? 500).json({ error: error.message }));
    return app;
  };

  /** The path goes out exactly as written; `fetch` would tidy it. */
  const send = (target, { method, sentPath, person = NOBODY }) => new Promise((resolve, reject) => {
    const request = http.request({
      agent, method, host: '127.0.0.1', port: target.address().port, path: sentPath,
      headers: { ...(person.cookie ? { cookie: person.cookie } : {}), 'x-devryan-csrf': '1' },
    }, (response) => {
      response.resume();
      response.once('end', () => resolve({
        status: response.statusCode,
        route: response.headers['x-route'] ? decodeURIComponent(response.headers['x-route']) : null,
      }));
    });
    request.once('error', reject);
    request.end();
  });

  const inBatches = async (items, run) => {
    for (let at = 0; at < items.length; at += 200) await Promise.all(items.slice(at, at + 200).map(run));
  };
  const methodOf = (entry) => (['ALL', 'USE'].includes(entry.method) ? 'POST' : entry.method);
  const plainPath = (entry, person) => concretePath(entry.path, person);

  const spellings = (plain) => {
    const words = plain.split('/').slice(1);
    const withWord = (index, word) => `/${words.map((own, at) => (at === index ? word : own)).join('/')}`;
    const encoded = (character) => `%${character.charCodeAt(0).toString(16)}`;
    const found = [`${plain}/`, `${plain}//`, `/${plain}`, `/api/.${plain.slice('/api'.length)}`];
    words.forEach((word, index) => {
      found.push(withWord(index, word.toUpperCase()), withWord(index, `${word[0].toUpperCase()}${word.slice(1)}`));
      found.push(withWord(index, `${encoded(word[0])}${word.slice(1)}`), withWord(index, `${word.slice(0, -1)}${encoded(word.at(-1))}`));
      found.push(withWord(index, `${word.slice(0, -1)}${word.at(-1) === 'x' ? 'y' : 'x'}`));
      if (index > 0) {
        found.push(withWord(index, `/${word}`));
        found.push(`/${words.slice(0, index).join('/')}%2F${words.slice(index).join('/')}`);
        found.push(`/${words.slice(0, index).join('/')}\\${words.slice(index).join('/')}`);
      }
    });
    return [...new Set(found)].filter((spelling) => spelling !== plain);
  };

  beforeAll(async () => {
    harness = await createManagedPolicyHarness({ createMultiUserRuntime });
    const enumerated = await enumerateServerRoutes({ multiUserRuntime: harness.runtime, dataDirectory: harness.repositoryPath });
    gate = enumerated.mounts.find((mount) => mount.path === '/api' && mount.file === 'lib/opencode/core-routes.js');
    entries = [
      ...enumerated.routes,
      ...enumerated.mounts.filter((mount) => ANSWERING_MOUNTS.has(mount.path)).map((mount) => ({ ...mount, method: 'USE' })),
    ];
    server = await listen(compose(true));
    bare = await listen(compose(false));
    people = { nobody: NOBODY, no_rights: harness.principals.no_rights, developer: harness.principals.developer, senior_developer: harness.principals.senior_developer };
  }, 30_000);

  afterAll(async () => {
    agent.destroy();
    await Promise.all([server, bare].map((open) => open && new Promise((resolve) => open.close(resolve))));
    await harness?.dispose();
  });

  it('matches letter case and slashes exactly in every app and router of the server', () => {
    expect(appSettings()).toEqual(expect.arrayContaining(['case sensitive routing', 'strict routing']));
    expect(facadeOptions()).toEqual({ caseSensitive: true, strict: true });
    const recovery = source('lib/opencode/runtime-host/runtime-bundle-recovery.js');
    for (const setting of ['case sensitive routing', 'strict routing']) expect(recovery).toContain(`app.enable('${setting}')`);
    const makers = fs.readdirSync(SERVER_ROOT, { recursive: true }).map(String)
      .filter((file) => file.endsWith('.js') && !/node_modules|\.test\.js$|(?:^|\/)test-/.test(file))
      .filter((file) => /\bexpress\(\)|\bRouter\(/.test(source(file))).sort();
    // Another app or router needs the same settings; then name it here.
    expect(makers).toEqual([
      'application.js', 'lib/opencode/runtime-host/runtime-bundle-recovery.js', 'lib/opencode/v2/facade-routes.js',
    ]);
  });

  it('never lets another spelling reach more than the route as written', async () => {
    const mayUse = new Map();
    const allowed = async (name, method, pattern) => {
      const key = `${name} ${method} ${pattern}`;
      if (!mayUse.has(key)) {
        mayUse.set(key, send(server, { method, person: people[name], sentPath: concretePath(pattern, people[name]) })
          .then((answer) => answer.route !== null));
      }
      return mayUse.get(key);
    };
    const failures = [];
    let sent = 0;
    for (const [name, person] of Object.entries(people)) {
      const probes = entries.filter((entry) => !entry.path.startsWith('regex:')).flatMap((entry) => {
        const method = methodOf(entry);
        return spellings(plainPath(entry, person)).map((sentPath) => ({ method, sentPath }))
          .concat(method === 'GET' ? [{ method: 'HEAD', sentPath: plainPath(entry, person) }] : []);
      });
      await inBatches(probes, async (probe) => {
        // Without a gate no handler answers: nothing the gate says can matter.
        if ((await send(bare, probe)).route === null) return;
        sent += 1;
        const answer = await send(server, { ...probe, person });
        if (answer.route === null) {
          if (![400, 401, 403, 404, 503].includes(answer.status)) failures.push(`${name} ${probe.method} ${probe.sentPath}: ${answer.status}`);
          return;
        }
        const pattern = answer.route.slice(answer.route.indexOf(' ') + 1);
        if (pattern.startsWith('regex:')) return;
        const method = probe.method === 'HEAD' ? 'GET' : probe.method;
        if (!await allowed(name, method, pattern)) failures.push(`${name} ${probe.method} ${probe.sentPath} reaches ${answer.route}`);
      });
    }
    expect(sent).toBeGreaterThan(1000);
    expect(failures, `${failures.length} spellings reach too much:\n${failures.slice(0, 60).join('\n')}`).toEqual([]);
  }, 180_000);

  it('answers nobody without a login behind the gate, whatever the method or the spelling', async () => {
    const behind = entries.filter((entry) => entry.order > gate.order && entry.path.startsWith('/api'));
    expect(behind.length).toBeGreaterThan(400);
    const failures = [];
    await inBatches(behind.flatMap((entry) => {
      const plain = plainPath(entry, NOBODY);
      return [
        { method: methodOf(entry), sentPath: plain }, { method: 'OPTIONS', sentPath: plain },
        ...spellings(plain).map((sentPath) => ({ method: methodOf(entry), sentPath })),
      ];
    }), async (probe) => {
      const answer = await send(server, probe);
      const page = answer.route?.startsWith('GET regex:');
      if (!page && ![401, 403, 404].includes(answer.status)) failures.push(`${probe.method} ${probe.sentPath}: ${answer.status} ${answer.route}`);
    });
    expect(failures.slice(0, 40)).toEqual([]);
  }, 180_000);

  it('never lets a rewritten folder in the query change the route', async () => {
    const folder = encodeURIComponent(harness.repositoryPath);
    const detours = ['git/../fs', 'git/%2e%2e/fs', 'git/./../fs', 'git\\..\\fs', 'git/..\\fs'];
    for (const person of [harness.principals.no_rights, harness.principals.developer, harness.principals.senior_developer]) {
      for (const detour of detours) {
        for (const [method, route] of [['POST', 'exec'], ['GET', 'read']]) {
          const answer = await send(server, { method, person, sentPath: `/api/${detour}/${route}?directory=${folder}` });
          expect([answer.route, [403, 404].includes(answer.status)], `${method} ${detour}/${route}`).toEqual([null, true]);
        }
      }
    }
  });

  it('knows the family of every registered route, and no other', () => {
    const families = new Set();
    for (const entry of entries) {
      if (entry.order < gate.order || !entry.path.startsWith('/api/')) continue;
      const words = entry.path.split('/').slice(2);
      families.add(words[0]);
      if (TWO_WORD_FAMILIES.has(words[0]) && words.length > 1) {
        expect(words[1], `${entry.path}: the second word of this family must be fixed`).toMatch(/^[a-z][a-z0-9-]*$/);
      }
    }
    expect([...ROUTE_FAMILIES].sort()).toEqual([...families].sort());
  });

  it('reads the path as it was sent', () => {
    const refusal = (sent, extra = {}) => routeFormRefusal({ originalUrl: sent, ...extra });
    for (const plain of [
      '/api/git/status?directory=/a//b/', '/api/config/agents/My%20Agent', '/api/config/skills/a/files/docs%2FREADME.md',
      '/api/preview/proxy/0123456789abcdef/@fs//Src/%61/', '/api/session/ses_ABC/message', '/auth/session/', '/',
    ]) expect(refusal(plain), plain).toBeNull();
    for (const other of [
      '/API/git/status', '/api/Git/status', '/api/git/Status', '/api/git/status/', '/api//git/status', '/api/git//status',
      '/api/git/../fs/read', '/api/git/%2e%2E/fs/read', '/api/fs%2Fexec', '/api/fs/%65xec', '/api/fs\\exec', '/api', '/api/',
      '/api/git/status#x', 'http://127.0.0.1/api/git/status', '/api/preview/proxy/0123456789abcdef/../../../fs/exec',
    ]) expect(refusal(other), other).toBe('spelling');
    expect(refusal('/api/unheard-of/x')).toBe('family');
    // An upgrade never passes Express, so only its raw target is there.
    expect(routeFormRefusal({ url: '/api/terminal/ws?x=1' })).toBeNull();
    expect(routeFormRefusal({ url: '/api/Terminal/ws' })).toBe('spelling');
  });
});
