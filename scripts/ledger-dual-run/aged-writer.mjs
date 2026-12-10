// Writes the aged-profile corpus (scripts/opencode-v2-native/aged-profile-fixture.mjs)
// into a fixture folder, in a child process whose HOME, XDG folders and Git
// configuration are the stage's (dual-run-runner.mjs armEnvironment).
//
//   node aged-writer.mjs <fixture folder> [--change-store=<folder>]
//
// `--change-store` also writes the corpus's V1 session change store for the
// project there (writeAgedChangeStore; the change mode's S15, plan package
// X2d-3a).
import fs from 'node:fs/promises';
import path from 'node:path';
import { writeAgedChangeStore, writeAgedProfile } from '../opencode-v2-native/aged-profile-fixture.mjs';
import { writeProject } from './dual-run-fixture.mjs';

const root = path.resolve(process.argv[2]);
const directory = path.join(root, 'project');
await writeProject(directory, { size: 'small' });
const profile = await writeAgedProfile({ webDataDirectory: path.join(root, 'webdata'), directory, files: 20 });
const changeStore = process.argv.slice(3).find((arg) => arg.startsWith('--change-store='))?.slice('--change-store='.length);
if (changeStore) await writeAgedChangeStore({ changeStore: path.resolve(changeStore), directory });
await fs.writeFile(path.join(root, 'aged-profile.json'), `${JSON.stringify({ scenarios: profile.scenarios, sessions: profile.native.sessions.map((row) => row.id) })}\n`);
