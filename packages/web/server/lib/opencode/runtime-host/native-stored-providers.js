import fs from 'node:fs';
import { resolveSqliteDriver } from '../sqlite-driver.js';

/** The names of the integrations with a stored key or sign-in in OpenCode's own store; never a value.
 * `null` when the store is there but cannot be read: not knowing is not the same as having none. */
export function readStoredProviders({ databasePath, openDatabase = file => resolveSqliteDriver().open(file, { readonly: true }), exists = fs.existsSync }) {
  if (!databasePath || !exists(databasePath)) return [];
  let db;
  try {
    db = openDatabase(databasePath);
    if (!db.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='credential'").get()) return [];
    const columns = new Set(db.prepare('PRAGMA table_info(credential)').all().map(row => row.name));
    const names = ['integration_id', 'connector_id'].filter(name => columns.has(name));
    return [...new Set(names.flatMap(name => db.prepare(`SELECT DISTINCT ${name} AS id FROM credential WHERE ${name} IS NOT NULL`).all().map(row => row.id)))].sort();
  } catch { return null; } finally { try { db?.close(); } catch { /* Read only. */ } }
}
