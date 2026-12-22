import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import express from 'express';
import crypto from 'node:crypto';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';

import request from '../../test-supertest.js';
import { registerCommonRequestMiddleware } from '../opencode/core-routes.js';
import { registerPageStateRoutes } from './routes.js';
import { createPageStateStore } from './store.js';

const P1 = '11111111-1111-4111-8111-111111111111';
const P2 = '22222222-2222-4222-8222-222222222222';
const digest = (value) => crypto.createHash('sha256').update(value).digest('hex');

let root;
beforeEach(async () => { root = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-page-state-')); });
afterEach(() => fs.rm(root, { recursive: true, force: true }));
const files = async () => (await fs.readdir(root, { recursive: true })).sort();
const itemFiles = async () => (await files()).filter((name) => name.endsWith('.item'));

describe('page state store', () => {
  const open = (options = {}) => createPageStateStore({ root, ...options });

  it('returns what was stored, exactly, and lists it by digest without its value', async () => {
    const store = open();
    const value = '{"text":"höhe\\n\\u0000 🙂"}\nsecond line';
    expect(await store.write('a', P1, 'drafts', value)).toBe('saved');
    expect(await store.list('a', P1)).toEqual([{ key: 'drafts', digest: digest(value), bytes: Buffer.byteLength(value), savedAt: expect.any(Number) }]);
    expect(await store.read('a', P1, 'drafts')).toBe(value);
    await store.write('a', P1, 'drafts', 'new');
    expect(await store.read('a', P1, 'drafts')).toBe('new');
    expect(await itemFiles()).toHaveLength(1);
    await store.write('a', P1, 'drafts', null);
    expect(await store.list('a', P1)).toEqual([]);
    expect(await itemFiles()).toEqual([]);
  });

  it('keeps users and profiles apart, whatever their names are', async () => {
    const store = open();
    await store.write('a', P1, 'k', 'of a');
    await store.write('../a', P1, 'k', 'of dots');
    await store.write('a', P2, 'k', 'of a second profile');
    await store.write('b', P1, 'k', null);
    expect(await store.read('a', P1, 'k')).toBe('of a');
    expect(await store.read('a', P2, 'k')).toBe('of a second profile');
    expect(await store.read('b', P1, 'k')).toBeNull();
    expect(await store.profiles('b')).toEqual([]);
    expect((await files()).every((name) => !name.includes('..'))).toBe(true);
  });

  it('lists profiles by their last change, a removal included', async () => {
    let now = 1000;
    const store = open({ now: () => now });
    await store.write('a', P1, 'k', 'x');
    now = 2000;
    await store.write('a', P2, 'k', 'x');
    expect((await store.profiles('a')).map((profile) => [profile.id, profile.changedAt])).toEqual([[P2, 2000], [P1, 1000]]);
    now = 3000;
    await store.write('a', P1, 'k', null);
    expect(await store.profiles('a')).toEqual([{ id: P1, changedAt: 3000 }, { id: P2, changedAt: 2000 }]);
    now = 4000;
    expect(await store.write('a', P2, 'k', 'x')).toBe('saved');
    expect((await store.profiles('a'))[0]).toEqual({ id: P1, changedAt: 3000 });
  });

  it('loses only the damaged file', async () => {
    const store = open();
    for (const key of ['cut', 'altered', 'empty', 'good']) await store.write('a', P1, key, `value of ${key}`);
    const directory = path.dirname(path.join(root, (await itemFiles())[0]));
    const of = (key) => path.join(directory, `${digest(key)}.item`);
    await fs.truncate(of('cut'), (await fs.stat(of('cut'))).size - 3);
    await fs.writeFile(of('altered'), (await fs.readFile(of('altered'), 'utf8')).replace('value of', 'VALUE OF'));
    await fs.writeFile(of('empty'), '');
    await fs.writeFile(path.join(directory, 'profile.json'), '{');
    expect((await store.list('a', P1)).map((item) => item.key).sort()).toEqual(['altered', 'good']);
    expect(await store.read('a', P1, 'altered')).toBeNull();
    expect(await store.read('a', P1, 'cut')).toBeNull();
    expect(await store.read('a', P1, 'good')).toBe('value of good');
    expect(await store.profiles('a')).toEqual([{ id: P1, changedAt: expect.any(Number) }]);
    await store.write('a', P1, 'cut', 'again');
    expect(await store.read('a', P1, 'cut')).toBe('again');
  });

  it('keeps the old value when a write fails, and goes on', async () => {
    let fail = false;
    const { writeFileAtomic } = await import('@devryan/harness-runtime');
    const store = open({ writeFile: (...args) => (fail ? Promise.reject(Object.assign(new Error('full'), { code: 'ENOSPC' })) : writeFileAtomic(...args)) });
    await store.write('a', P1, 'k', 'old');
    fail = true;
    await expect(store.write('a', P1, 'k', 'new')).rejects.toThrow('full');
    fail = false;
    expect(await store.read('a', P1, 'k')).toBe('old');
    expect(await store.write('a', P1, 'k', 'new')).toBe('saved');
  });

  it('refuses what is too large or too much, and still takes removals', async () => {
    const store = open({ limits: { itemBytes: 1000, profileBytes: 2000, profileItems: 2 } });
    expect(await store.write('a', P1, 'k', 'x'.repeat(1001))).toBe('too-large');
    expect(await store.write('a', P1, 'k', 'x'.repeat(1000))).toBe('saved');
    expect(await store.write('a', P1, 'l', 'x'.repeat(1000))).toBe('full');
    expect(await store.write('a', P1, 'l', 'x')).toBe('saved');
    expect(await store.write('a', P1, 'm', 'x')).toBe('full');
    expect(await store.write('a', P1, 'k', 'y'.repeat(1000))).toBe('saved');
    expect(await store.write('a', P1, 'k', null)).toBe('saved');
    expect(await store.write('a', P1, 'm', 'x')).toBe('saved');
    for (const [profile, key] of [['../x', 'k'], [P1, ''], [P1, 'k'.repeat(1025)], [P1, 7]]) {
      expect(await store.write('a', profile, key, 'x')).toBe('invalid');
    }
  });

  it('gives way to a new profile by dropping the one unchanged for longest', async () => {
    let now = 0;
    const store = open({ now: () => (now += 1), limits: { profiles: 2 } });
    const P3 = '33333333-3333-4333-8333-333333333333';
    await store.write('a', P1, 'k', 'x');
    await store.write('a', P2, 'k', 'x');
    await store.write('a', P1, 'k', 'y');
    await store.write('a', P3, 'k', 'x');
    expect((await store.profiles('a')).map((profile) => profile.id)).toEqual([P3, P1]);
  });

  it('applies writes to one item in the order they came, and keeps the files private', async () => {
    const store = open();
    await Promise.all(Array.from({ length: 10 }, (_, index) => store.write('a', P1, 'k', `v${index}`)));
    expect(await store.read('a', P1, 'k')).toBe('v9');
    for (const name of await files()) {
      const stat = await fs.stat(path.join(root, name));
      expect(stat.mode & 0o777).toBe(stat.isDirectory() ? 0o700 : 0o600);
    }
  });
});

describe('page state routes', () => {
  const createApp = () => {
    const app = express();
    registerCommonRequestMiddleware(app, { express });
    // Stands in for the authentication middleware, the only source of a principal.
    app.use((req, _res, next) => {
      const id = req.get('x-test-principal');
      if (id) req.principal = { id, scope: 'managed', role: 'developer' };
      next();
    });
    registerPageStateRoutes(app, { path, devryanDataDir: root });
    return app;
  };
  const as = (app, principal, owner = principal) => {
    const signed = (pending) => pending.set('x-test-principal', principal).set('X-DevRyan-State-Owner', encodeURIComponent(owner));
    return {
      get: (route = '') => signed(request(app).get(`/api/page-state${route}`)),
      post: (body, profile = P1) => signed(request(app).post(`/api/page-state/${profile}`)).send(body),
    };
  };

  it('stores for the signed-in user only, whatever the request names', async () => {
    const app = createApp();
    expect((await as(app, 'a').post({ key: 'k', value: 'private' })).status).toBe(204);
    expect((await as(app, 'b').post({ key: 'k', value: null, userId: 'a', principal: { id: 'a' } })).status).toBe(204);
    expect((await as(app, 'b').get('?userId=a&principal=a')).body).toEqual({ profiles: [] });
    expect((await as(app, 'b').get(`/${P1}?userId=a`)).body).toEqual({ items: [] });
    expect((await as(app, 'b').get(`/${P1}/item?key=k&userId=a`)).status).toBe(404);
    const item = await as(app, 'a').get(`/${P1}/item?key=k`);
    expect(item.body).toEqual({ key: 'k', value: 'private' });
    expect(item.headers['cache-control']).toBe('no-store');
    expect((await as(app, 'a').get()).body.profiles.map((profile) => profile.id)).toEqual([P1]);
  });

  it('refuses a request without a user, and a page that belongs to another one', async () => {
    const app = createApp();
    expect((await request(app).get('/api/page-state')).status).toBe(401);
    expect((await request(app).post(`/api/page-state/${P1}`).send({ key: 'k', value: 'x' })).status).toBe(401);
    expect((await as(app, 'b', 'a').post({ key: 'k', value: 'x' })).status).toBe(409);
    expect(await files()).toEqual([]);
  });

  it('takes an attachment of many megabytes and answers bad input without storing it', async () => {
    const app = createApp();
    expect((await as(app, 'a').post({ key: 'big', value: 'x'.repeat(20 * 1024 * 1024) })).status).toBe(204);
    expect((await as(app, 'a').post({ key: 'huge', value: 'x'.repeat(46 * 1024 * 1024) })).status).toBe(413);
    expect((await as(app, 'a').post({ key: 'k', value: { a: 1 } })).status).toBe(400);
    expect((await as(app, 'a').post({ key: 'k' })).status).toBe(400);
    expect((await as(app, 'a').post({ key: 'k', value: 'x' }, '..%2Fx')).status).toBe(400);
    expect((await as(app, 'a').get(`/${P1}`)).body.items.map((item) => item.key)).toEqual(['big']);
  });

  it('names neither a path nor content when the disk fails', async () => {
    const app = createApp();
    await fs.writeFile(path.join(root, 'page-state'), 'not a directory');
    const failed = await as(app, 'a').post({ key: 'k', value: 'private' });
    expect(failed.status).toBe(500);
    expect(failed.text).not.toContain(root);
    expect(failed.text).not.toContain('private');
  });
});
