// The regex engine's per-push contract (package C10, decision CD3), with no
// Rust and no JavaScript engine run: the tracked census of the client
// engine's regular expressions is in step with the TypeScript sources (a new,
// changed or removed product regex fails here, naming it, until
// `node scripts/client-conformance/regex-census.mjs` rewrites the list; the
// crate's cargo test `regex_census.rs` then holds every listed pattern to the
// engine's subset), and the tracked regex vectors' inputs are exactly the
// generators' (the answers are V8's, checked by the cargo tests and by
// `regex.full.test.mjs`).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';
import { CENSUS_FILE, FORMAT, census, compareCensus } from './regex-census.mjs';
import { PROBE_TEMPLATE, VECTOR_COUNTS, VECTOR_FILE, VECTOR_FORMAT, VECTOR_SEED, inputsDigest, readVectors, vectorProbes } from './regex-generators.mjs';
import { REPOSITORY_ROOT } from './record.mjs';

describe('regex engine contract (package C10)', () => {
  test('the tracked regex census is the sources\' (every regex literal and constant new RegExp of the client engine\'s modules)', () => {
    const tracked = JSON.parse(readFileSync(CENSUS_FILE, 'utf8'));
    assert.equal(tracked.format, FORMAT);
    const differences = compareCensus(tracked, census());
    assert.deepEqual(differences, [], `${path.relative(REPOSITORY_ROOT, CENSUS_FILE)} is stale; rewrite it with node scripts/client-conformance/regex-census.mjs:\n${differences.slice(0, 20).join('\n')}`);
    assert.ok(tracked.sites.every((site) => site.unresolved === undefined), 'every new RegExp of the census folds to constant sources');
  });

  test('the tracked regex vectors hold the generators\' probes, made with the probe\'s template, and no path of this machine', () => {
    const { header, rows } = readVectors();
    assert.equal(header.format, VECTOR_FORMAT);
    assert.equal(header.seed, VECTOR_SEED);
    assert.deepEqual(header.counts, { ...VECTOR_COUNTS });
    assert.equal(header.template, PROBE_TEMPLATE);
    assert.match(header.engine, /^V8 \(Electron .*'s Node v|^V8 \(this Node v/, 'the answers are V8\'s');
    assert.equal(header.probes, rows.length);
    assert.equal(inputsDigest(rows), header.inputs, 'a probe\'s inputs were changed by hand');
    assert.equal(inputsDigest(vectorProbes()), header.inputs, 'the generators give other probes than the tracked ones (node scripts/client-conformance/regex-generators.mjs --vectors)');
    assert.ok(rows.every((row) => row.answer && typeof row.answer === 'object' && row.answer.refused === undefined), 'V8 answers every probe');
    const text = readFileSync(VECTOR_FILE, 'utf8');
    for (const local of [REPOSITORY_ROOT, process.env.HOME, process.env.TMPDIR].filter(Boolean)) assert.ok(!text.includes(local), `the vectors hold a path of this machine (${local})`);
  });
});
