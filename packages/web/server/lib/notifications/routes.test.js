import crypto from 'node:crypto';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import express from 'express';
import { afterEach, describe, expect, it, vi } from 'vitest';
import webPush from 'web-push';

import request from '../../test-supertest.js';
import { createRequestSecurityRuntime } from '../security/request-security.js';
import { createPushRuntime } from './push-runtime.js';
import { registerNotificationRoutes } from './routes.js';

const temporaryDirectories = [];
afterEach(async () => {
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
  await Promise.all(temporaryDirectories.splice(0).map((directory) => fs.rm(directory, { recursive: true, force: true })));
});

const ORIGIN = 'https://elsewhere.example.test';

/** The real push routes, push storage, Web Push signing and origin check over settings in memory; nothing is sent. */
const createPushHarness = async (principal) => {
  vi.stubEnv('DEVRYAN_VAPID_SUBJECT', '');
  vi.stubEnv('DEVRYAN_PUBLIC_ORIGIN', '');
  vi.spyOn(console, 'warn').mockImplementation(() => {});
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-push-routes-'));
  temporaryDirectories.push(directory);
  let settings = {};
  const readSettingsFromDiskMigrated = async () => settings;
  const writeSettingsToDisk = async (next) => { settings = next; };
  const signed = [];
  const push = createPushRuntime({
    fsPromises: fs, path, readSettingsFromDiskMigrated, writeSettingsToDisk,
    PUSH_SUBSCRIPTIONS_FILE_PATH: path.join(directory, 'push-subscriptions.json'),
    webPush: {
      generateVAPIDKeys: webPush.generateVAPIDKeys, setVapidDetails: webPush.setVapidDetails,
      sendNotification: async (...args) => { signed.push(webPush.generateRequestDetails(...args)); },
    },
  });
  const app = express();
  app.use(express.json());
  app.use((req, _res, next) => { if (principal) req.principal = principal; next(); });
  registerNotificationRoutes(app, { ...push, readSettingsFromDiskMigrated, writeSettingsToDisk, getUiSessionTokenFromRequest: () => 'made-up-token' });
  const receiver = crypto.createECDH('prime256v1');
  const body = {
    endpoint: 'https://push.example.test/one', origin: ORIGIN,
    keys: { p256dh: receiver.generateKeys('base64url'), auth: crypto.randomBytes(16).toString('base64url') },
  };
  const { isRequestOriginAllowed } = createRequestSecurityRuntime({ readSettingsFromDiskMigrated });
  return {
    push, signed,
    subscribe: (values = {}) => request(app).post('/api/push/subscribe').send({ ...body, ...values }),
    publicOrigin: () => settings.publicOrigin,
    accepts: (origin) => isRequestOriginAllowed({ headers: { host: 'devryan.example.test', origin } }),
  };
};

describe('push subscription and the public origin of the host', () => {
  it.each(['developer', 'senior_developer'])('stores and serves the subscription of a %s, and leaves the public origin alone', async (role) => {
    const harness = await createPushHarness({ id: 'limited', scope: 'managed', role });
    expect(await harness.subscribe()).toMatchObject({ status: 200, body: { ok: true } });
    expect(harness.publicOrigin()).toBeUndefined();
    expect(await harness.accepts(ORIGIN)).toBe(false);
    await harness.push.sendPushToAllUiSessions({ title: 'Ready' });
    expect(harness.signed).toHaveLength(1);
    expect(harness.signed[0]).toMatchObject({ endpoint: 'https://push.example.test/one', headers: { Authorization: expect.stringMatching(/^vapid t=/) } });
  });

  it.each([
    ['an administrator', { id: 'admin', scope: 'managed', role: 'admin' }], ['local access', { id: 'local', scope: 'local-admin' }], ['accounts switched off', null],
  ])('stores the first public origin for %s, once', async (_name, principal) => {
    const harness = await createPushHarness(principal);
    expect((await harness.subscribe()).status).toBe(200);
    expect(harness.publicOrigin()).toBe(ORIGIN);
    expect(await harness.accepts(ORIGIN)).toBe(true);
    expect((await harness.subscribe({ origin: 'https://second.example.test' })).status).toBe(200);
    expect(harness.publicOrigin()).toBe(ORIGIN);
  });
});
