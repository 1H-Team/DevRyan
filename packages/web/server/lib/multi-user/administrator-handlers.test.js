// These handlers act on the host as its owner. They check the right of a limited
// person themselves, so that they stay closed if the access gate in front ever errs.
import path from 'node:path';

import express from 'express';
import request from 'supertest';
import { describe, expect, it, vi } from 'vitest';

import { registerDiagnosticsRoutes } from '../diagnostics/routes.js';
import { registerFsRoutes } from '../fs/routes.js';
import { createTunnelRoutesRuntime } from '../tunnels/routes.js';
import { normalizeRolePolicy } from './policy.js';
import { runWithRequestPrincipal } from './request-context.js';

// The settings page whose edit access also opens the route; null: administrators only.
const ROUTES = [
  ['post', '/api/fs/exec', null], ['get', '/api/fs/exec/job', null], ['post', '/api/fs/clone', null],
  ['delete', '/api/diagnostics', 'about'],
  ['post', '/api/devryan/tunnel/start', 'tunnel'], ['post', '/api/devryan/tunnel/stop', 'tunnel'],
  ['post', '/api/devryan/tunnel/links', 'tunnel'], ['delete', '/api/devryan/tunnel/grants/grant', 'tunnel'],
  ['put', '/api/devryan/tunnel/managed-remote-token', 'tunnel'],
];
const EVERY_PAGE = ['about', 'tunnel'];
const withPages = (role, pages) => ({
  scope: 'managed', role,
  policy: normalizeRolePolicy(role, null, { settings_permission_overrides: pages }),
});

const createApp = (principal, { onRequest = true } = {}) => {
  const touched = vi.fn();
  // Whatever a handler reaches for first counts as having got in.
  const anything = () => new Proxy(function reached() {}, {
    get: (_target, key) => (key === 'then' ? undefined : anything()),
    apply: () => { touched(); throw Object.assign(new Error('reached'), { statusCode: 418 }); },
  });
  const app = express();
  app.use(express.json());
  app.use((req, _res, next) => {
    if (onRequest) req.principal = principal;
    runWithRequestPrincipal(principal, next);
  });
  registerFsRoutes(app, {
    os: anything(), path, fsPromises: anything(), spawn: anything(), crypto: anything(), normalizeDirectoryPath: anything(),
    resolveProjectDirectory: anything(), buildAugmentedPath: anything(), resolveGitBinaryForSpawn: anything(),
    devryanUserConfigRoot: '/none', authorizeImageAssetGrant: anything(),
  });
  registerDiagnosticsRoutes(app, { runtime: anything(), eventLoopSampler: null });
  createTunnelRoutesRuntime(new Proxy({}, { get: () => anything() })).registerRoutes(app);
  return { app, touched };
};

describe('handlers that act on the host as its owner', () => {
  it.each(ROUTES)('%s %s checks the right of a limited person on its own', async (method, route, page) => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    vi.spyOn(console, 'log').mockImplementation(() => {});
    const refusal = page ? `Edit access to ${page} settings is disabled by policy` : 'Administrator access required';
    const edit = { read: true, edit: true }, read = { read: true, edit: false };
    for (const role of ['developer', 'senior_developer']) {
      const refused = {
        'no policy': { scope: 'managed', role },
        'no page': withPages(role, {}),
        'read access': withPages(role, Object.fromEntries(EVERY_PAGE.map((name) => [name, read]))),
        'edit access to the other pages': withPages(role, Object.fromEntries(EVERY_PAGE.map((name) => [name, name === page ? read : edit]))),
      };
      for (const [name, principal] of Object.entries(refused)) {
        for (const onRequest of [true, false]) {
          const { app, touched } = createApp(principal, { onRequest });
          const answer = await request(app)[method](route);
          expect([answer.status, answer.body.error, touched.mock.calls.length], `${role}, ${name}`).toEqual([403, refusal, 0]);
        }
      }
    }
    const allowed = [{ scope: 'managed', role: 'admin' }, { scope: 'local-admin', role: 'admin' }, null];
    if (page) allowed.push(withPages('developer', { [page]: edit }), withPages('senior_developer', { [page]: edit }));
    for (const principal of allowed) {
      const answer = await request(createApp(principal).app)[method](route);
      expect(answer.body.error).not.toBe(refusal);
      expect(answer.status).not.toBe(403);
    }
  });
});
