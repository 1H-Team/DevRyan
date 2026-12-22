// The scheduler core's tracked WebAssembly module against its sources, with no Rust toolchain: the provenance must
// describe the sources as they are, the module must be the one it names, and its ABI must be the loader's. An edit
// of the module's crates without `node scripts/build-scheduler-core.mjs` fails here; `--check` (CI's native step and
// validate, with Rust) proves the bytes rebuild.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';

import { SCHEDULER_CORE_ABI_VERSION, loadSchedulerCoreModule } from '../packages/orchestration-runtime/scheduler-core.js';
import {
  BUILD_ARGS, BUILD_ENVIRONMENT, MODULE_PATH, PROVENANCE_PATH, PROVENANCE_SCHEMA_VERSION, RUSTFLAG_TEMPLATES, WASM_TARGET,
  moduleAbiVersion, renderProvenance, repositoryRoot, schedulerCoreSources, sourceDigest, workspaceBuildSections,
} from './build-scheduler-core.mjs';

const read = (file) => readFileSync(path.join(repositoryRoot, file));
const provenanceText = read(PROVENANCE_PATH).toString('utf8');
const provenance = JSON.parse(provenanceText);
const moduleBytes = read(MODULE_PATH);

describe('scheduler core contract', () => {
  test('the provenance names the sources as they are (rebuild after any edit of the module\'s crates)', () => {
    const sources = schedulerCoreSources();
    assert.deepEqual(provenance.sources.files, Object.fromEntries(sources.map((source) => [source.path, source.sha256])),
      'the scheduler core\'s sources changed: rebuild with node scripts/build-scheduler-core.mjs');
    assert.equal(provenance.sources.digest, sourceDigest(sources));
  });

  test('the module is the one the provenance names, with the loader\'s ABI', () => {
    assert.equal(provenance.schemaVersion, PROVENANCE_SCHEMA_VERSION);
    assert.equal(provenance.bytes, moduleBytes.length);
    assert.equal(provenance.sha256, createHash('sha256').update(moduleBytes).digest('hex'));
    assert.equal(provenance.abiVersion, SCHEDULER_CORE_ABI_VERSION);
    assert.equal(moduleAbiVersion(moduleBytes), SCHEDULER_CORE_ABI_VERSION);
    assert.ok(loadSchedulerCoreModule() instanceof WebAssembly.Module);
  });

  test('the provenance records the build as the script runs it, in its canonical form', () => {
    assert.equal(provenance.target, WASM_TARGET);
    assert.deepEqual(provenance.build, { command: `cargo ${BUILD_ARGS.join(' ')}`, rustflags: [...RUSTFLAG_TEMPLATES], environment: { ...BUILD_ENVIRONMENT } });
    assert.equal(provenanceText, renderProvenance(provenance));
  });

  test('the module embeds no path of the machine that built it', () => {
    const text = moduleBytes.toString('latin1');
    for (const prefix of ['/Users/', '/home/', '/private/', '/tmp/', 'C:\\']) assert.ok(!text.includes(prefix), `the module contains ${prefix}`);
  });

  test('the workspace sections the digest keeps leave out members and other crates', () => {
    const kept = workspaceBuildSections('[workspace]\nmembers = ["a"]\n[workspace.package]\nedition = "2024"\n[workspace.dependencies]\nx = "1"\n[profile.release]\nlto = true\n');
    assert.equal(kept, '[workspace.package]\nedition = "2024"\n[profile.release]\nlto = true\n');
  });
});
