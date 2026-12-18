#!/usr/bin/env node
// Records the product families of the port map (product/product-port-map.json) from
// the product's own tests and judges the recording (design file 29 §2, §4.4;
// package C0c). Writes only into scratch, never into the repository.
//
//   node scripts/client-conformance/product.mjs [--runs=2] [--families=a,b] [--json=<file>] [--out=<new or empty dir>] [--keep-artifacts] [<test file or directory, relative to packages/ui>...]
//
// It is the family command (family-run.mjs, which the self-test runs on the
// toys) set up for the product: without targets it records every test file
// under packages/ui/src/sync and every other test file of packages/ui/src that
// loads a family module (found by a discover run of those files), less the
// census file's excluded files (product/product-census.json). A
// passed-through caller under packages/ui/src that is no test code by the
// naming rule and that no web entry point reaches (the graph of
// scripts/check-unreached-files.mjs, imported) makes the run inconclusive.
// Exit codes and the rest: family-run.mjs and docs/TESTING.md.
//
// A family client-reference.json pins (package X6b-r) is recorded from its
// pinned commit's checkout, in a run of its own there that keeps only the
// families pinned to that commit; the others are recorded from the working
// tree. The containers of every run go into one directory, whose manifest
// names each pinned family's commit (`references`), and the lines of each run
// are printed under its source. With no pin, one run as before.
import { cpSync, existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { walkBrowserGraph } from '../check-browser-graph.mjs';
import { UNREACHED_ENTRIES } from '../check-unreached-files.mjs';
import { clientPins, pinGroups, placeOf, WORKING_TREE } from './client-reference.mjs';
import { familyCommand, recordFamilies } from './family-run.mjs';
import { MANIFEST_FILE, MANIFEST_FORMAT, MANIFEST_VERSION } from './manifest.mjs';
import { loadPortMap } from './port-map.mjs';
import { HARNESS_DIR, RECORDING_TEST_TIMEOUT_MS, REPOSITORY_ROOT } from './record.mjs';

export const PRODUCT_DIR = path.join(HARNESS_DIR, 'product');
export const PRODUCT_PORT_MAP = path.join(PRODUCT_DIR, 'product-port-map.json');
export const PRODUCT_CENSUS = path.join(PRODUCT_DIR, 'product-census.json');
export const UI_DIR = path.join(REPOSITORY_ROOT, 'packages/ui');

/** The files the product's own entry points reach (the browser graph of the unreached-files check), repository-relative. */
export function productReachable(root = REPOSITORY_ROOT) {
  return walkBrowserGraph({ root, entries: UNREACHED_ENTRIES.filter((file) => existsSync(path.join(root, file))) }).visited;
}

/**
 * The family command's setup for the product at `place` (the working tree, or
 * a client reference checkout, client-reference.mjs): its port map copy, its
 * packages/ui, its browser graph; a checkout records with the working tree's
 * dependencies named as the working tree's (record.mjs runBunTests).
 */
export function productSetup(place = WORKING_TREE) {
  return Object.freeze({
    portMapFile: place.portMapFile, censusFile: PRODUCT_CENSUS, cwd: place.uiDir, root: place.root,
    always: ['src/sync'], search: ['src'], scope: 'packages/ui/src/', reachable: () => productReachable(place.root),
    // Every run, plain and recorded, with the same explicit per-test time limit (record.mjs RECORDING_TEST_TIMEOUT_MS).
    timeoutMs: RECORDING_TEST_TIMEOUT_MS,
    ...(place.commit ? { dependencies: REPOSITORY_ROOT, commit: place.commit } : {}),
  });
}

export const PRODUCT_SETUP = productSetup();

/**
 * The product port map (the working tree's) with what a reader of a product
 * recording plans each family with: `{ portMap, pins, portMapOf, placeOfFamily }`.
 * `portMapOf(family)` is the map a family's containers are planned with (the
 * copy in its client reference checkout when pinned, opened on first use; same
 * digest), null when nothing is pinned, so planContainers runs as before;
 * `placeOfFamily(family)` is where its TypeScript is (client-reference.mjs).
 */
export function productPortMaps({ pins = clientPins() } = {}) {
  const portMap = loadPortMap(PRODUCT_PORT_MAP, { root: REPOSITORY_ROOT });
  pinGroups(portMap.families.map((family) => family.name), { pins });
  const maps = new Map();
  const placeOfFamily = (family) => placeOf(Object.hasOwn(pins, family) ? pins[family] : null);
  const portMapOf = (family) => {
    if (!Object.hasOwn(pins, family)) return portMap;
    const commit = pins[family];
    if (!maps.has(commit)) { const place = placeOf(commit); maps.set(commit, loadPortMap(place.portMapFile, { root: place.root })); }
    return maps.get(commit);
  };
  return { portMap, pins, portMapOf: Object.keys(pins).length ? portMapOf : null, placeOfFamily };
}

const SUMMED = ['files', 'cases', 'steps', 'storedBytes', 'containers', 'values', 'changeSetsChecked'];
const LISTED = ['unstableCases', 'failures', 'incomplete', 'timingsMs', 'rawBytes'];

/** One report of the runs of `groups` (`[{ commit, families, result }]`): counts summed, lists joined, per family merged; each run's own in `groups`. */
export function mergeReports(groups, { scope }) {
  const report = { files: 0, complete: groups.every(({ result }) => result.report.complete), families: {}, scope, runs: groups[0].result.report.runs, cases: 0, outcomes: {}, steps: 0, storedBytes: 0, containers: 0, values: 0, changeSetsChecked: 0, unstableCases: [], failures: [], incomplete: [], timingsMs: [], rawBytes: [] };
  for (const { commit, result } of groups) {
    for (const name of SUMMED) report[name] += result.report[name] ?? 0;
    for (const name of LISTED) report[name].push(...(result.report[name] ?? []).map((item) => (commit && item && typeof item === 'object' && typeof item.detail === 'string' ? { ...item, detail: `reference ${commit}: ${item.detail}` } : item)));
    for (const [outcome, count] of Object.entries(result.report.outcomes ?? {})) report.outcomes[outcome] = (report.outcomes[outcome] ?? 0) + count;
    Object.assign(report.families, result.report.families);
  }
  report.groups = groups.map(({ commit, families, result }) => ({ commit, families, report: result.report }));
  return report;
}

/** One manifest of the runs' manifests (manifest.mjs), for the families asked for, naming each pinned family's commit. */
function mergeManifests(manifests, { families, scope, code, references }) {
  const merged = { format: MANIFEST_FORMAT, version: MANIFEST_VERSION, portMap: manifests[0].portMap, scope, families: {}, containers: {} };
  for (const manifest of manifests) if (manifest.portMap !== merged.portMap) throw new Error(`the runs of one recording used two port maps (${merged.portMap}, ${manifest.portMap})`);
  for (const name of families) merged.families[name] = null;
  for (const manifest of manifests) Object.assign(merged.families, manifest.families);
  const names = manifests.flatMap((manifest) => Object.keys(manifest.containers)).sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  for (const name of names) merged.containers[name] = manifests.find((manifest) => Object.hasOwn(manifest.containers, name)).containers[name];
  merged.verdict = { code, failures: 0, inconclusive: 0, unstable: 0 };
  for (const manifest of manifests) for (const key of ['failures', 'inconclusive', 'unstable']) merged.verdict[key] += manifest.verdict?.[key] ?? 0;
  if (manifests.every((manifest) => manifest.items)) merged.items = Object.assign({}, ...manifests.map((manifest) => manifest.items));
  merged.references = references;
  return merged;
}

/**
 * Records the product families (family-run.mjs recordFamilies, set up for the
 * product): `families` (or every family of the map), each from where
 * client-reference.json says its TypeScript is (`pins`). With no pinned family
 * among them, exactly one recordFamilies run on the working tree. Otherwise
 * one run per source, in order (the working tree's first, then each commit's
 * checkout), each asked for its own families, and their containers written
 * into `out` with one manifest. Resolves `{ code, report, unstable, groups? }`
 * (`groups`: `[{ commit, families, result }]`).
 */
export async function recordProduct({ targets = [], runs = 2, families = null, workDir, out, parallel = PRODUCT_SETUP.parallel, pins = clientPins() }) {
  const all = loadPortMap(PRODUCT_PORT_MAP, { root: REPOSITORY_ROOT }).families.map((family) => family.name);
  const sources = pinGroups(all, { families, pins });
  if (sources.every((source) => source.commit === null)) return recordFamilies({ setup: PRODUCT_SETUP, targets, runs, families, workDir, out, parallel });
  const groups = [];
  for (const [index, source] of sources.entries()) {
    const groupOut = out ? path.join(workDir, `out-${index + 1}`) : undefined;
    const result = await recordFamilies({ setup: productSetup(placeOf(source.commit)), targets, runs, families: source.families, workDir: path.join(workDir, `source-${index + 1}`), out: groupOut, parallel });
    groups.push({ ...source, result, out: groupOut });
  }
  const code = Math.max(...groups.map(({ result }) => result.code));
  const scope = families;
  if (out) {
    mkdirSync(out, { recursive: true });
    const manifests = [];
    for (const group of groups) {
      for (const name of readdirSync(group.out)) if (name !== MANIFEST_FILE) cpSync(path.join(group.out, name), path.join(out, name));
      manifests.push(JSON.parse(readFileSync(path.join(group.out, MANIFEST_FILE), 'utf8')));
    }
    const references = Object.fromEntries(groups.filter((group) => group.commit).flatMap((group) => group.families.map((family) => [family, group.commit])).sort(([a], [b]) => (a < b ? -1 : 1)));
    const manifest = mergeManifests(manifests, { families: families ?? all, scope, code, references });
    writeFileSync(path.join(out, MANIFEST_FILE), `${JSON.stringify(manifest, null, 2)}\n`);
  }
  return { code, report: mergeReports(groups, { scope }), unstable: groups.flatMap(({ result }) => result.unstable), groups: groups.map(({ commit, families: names, result }) => ({ commit, families: names, result })) };
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  process.exitCode = await familyCommand(process.argv.slice(2), { ...PRODUCT_SETUP, record: recordProduct }, { name: 'product.mjs' });
}
