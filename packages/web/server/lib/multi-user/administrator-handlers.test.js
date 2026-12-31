// These handlers act on the host as its owner. They refuse a limited person
// themselves, so that they stay closed if the access gate in front ever errs.
import path from 'node:path';

import express from 'express';
import request from 'supertest';
import { describe, expect, it, vi } from 'vitest';

import { registerDiagnosticsRoutes } from '../diagnostics/routes.js';
import { registerFsRoutes } from '../fs/routes.js';
import { createTunnelRoutesRuntime } from '../tunnels/routes.js';
import { runWithRequestPrincipal } from './request-context.js';

const ROUTES = [
  ['post', '/api/fs/exec'], ['get', '/api/fs/exec/job'], ['post', '/api/fs/clone'],
  ['delete', '/api/diagnostics'],
  ['post', '/api/devryan/tunnel/start'], ['post', '/api/devryan/tunnel/stop'], ['post', '/api/devryan/tunnel/links'],
  ['delete', '/api/devryan/tunnel/grants/grant'], ['put', '/api/devryan/tunnel/managed-remote-token'],
];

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

describe('handlers that only an administrator may use', () => {
  it.each(ROUTES)('%s %s refuses a limited person on its own', async (method, route) => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    vi.spyOn(console, 'log').mockImplementation(() => {});
    for (const role of ['developer', 'senior_developer']) {
      for (const onRequest of [true, false]) {
        const { app, touched } = createApp({ scope: 'managed', role }, { onRequest });
        const answer = await request(app)[method](route);
        expect([answer.status, answer.body.error, touched.mock.calls.length]).toEqual([403, 'Administrator access required', 0]);
      }
    }
    for (const principal of [{ scope: 'managed', role: 'admin' }, { scope: 'local-admin', role: 'admin' }, null]) {
      const answer = await request(createApp(principal).app)[method](route);
      expect(answer.body.error).not.toBe('Administrator access required');
    }
  });
});
