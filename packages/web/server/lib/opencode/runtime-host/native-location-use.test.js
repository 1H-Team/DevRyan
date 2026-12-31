import { expect, it } from 'vitest';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { resolveSqliteDriver } from '../sqlite-driver.js';
import { readNativeLocationUse } from './native-location-use.js';

const withDatabase = async (sql, action) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'native-location-use-'));
  try {
    const databasePath = path.join(root, 'native.db');
    await fs.writeFile(databasePath, '');
    if (sql) { const db = resolveSqliteDriver().open(databasePath); db.exec(sql); db.close(); }
    await action(databasePath);
  } finally { await fs.rm(root, { recursive: true, force: true }); }
};

it('reads the last use of each directory, and where a prompt waits or messages are undone', () => withDatabase(`
  CREATE TABLE session_v2(id TEXT,directory TEXT,time_updated INTEGER,time_archived INTEGER,revert TEXT);
  CREATE TABLE session_inbox(id TEXT,session_id TEXT);
  INSERT INTO session_v2 VALUES('a','/one',10,NULL,NULL),('b','/one',30,NULL,NULL),('c','/two',20,NULL,'{}'),('d','/three',5,NULL,NULL),('e','/old',90,91,'{}');
  INSERT INTO session_inbox VALUES('m','d'),('n','e');`, async databasePath => {
  const { used, waiting } = readNativeLocationUse({ databasePath });
  expect(Object.fromEntries(used)).toEqual({ '/one': 30, '/two': 20, '/three': 5 });
  expect([...waiting].sort()).toEqual(['/three', '/two']);
}));

it('gives no order for a new, damaged or missing store', () => withDatabase('', async databasePath => {
  const none = { used: new Map(), waiting: new Set() };
  expect(readNativeLocationUse({ databasePath })).toEqual(none);
  await fs.writeFile(databasePath, 'not a database, but long enough to look like one to a reader'.repeat(20));
  expect(readNativeLocationUse({ databasePath })).toEqual(none);
  expect(readNativeLocationUse({ databasePath: `${databasePath}-missing` })).toEqual(none);
}));
