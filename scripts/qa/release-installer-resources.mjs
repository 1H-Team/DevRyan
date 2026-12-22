// What a source tree under release qualification takes from the installer being
// qualified: the native runtime (`revert-runtime`) and every native program the
// tree's server starts from beside its own modules (devryan-edge,
// devryan-ledger), each with its provenance file. The lane tests the shipped
// bytes, so nothing here builds a program or takes one from a checkout.
//
// What a tree expects is that release's own statement: the native artifacts its
// scripts/packaged-app.config.mjs requires of the packaged app. v2.0.14 and
// older require none.
import { constants, existsSync } from 'node:fs';
import { access, cp, mkdir, readFile } from 'node:fs/promises';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { withMountedDmg } from './mounted-dmg.mjs';
import { runUpgradeCommand } from './upgrade-processes.mjs';
import { requiredNativeArtifacts, verifyNativeProvenance } from './release-final-dmg-smoke.mjs';

const RUNTIME = 'revert-runtime/darwin-arm64';
const UNPACKED_PACKAGES = 'app.asar.unpacked/node_modules/@devryan';
const UNPACKED_FILE = /^app\.asar\.unpacked\/node_modules\/@devryan\/([a-z0-9-]+)\/(.+)$/;
const ASAR_FILE = /^app\.asar\/node_modules\/@devryan\/([a-z0-9-]+)\/(.+)$/;

const programError = message => Object.assign(new Error(message), { code: 'qa_release_upgrade_program', qualificationClass: 'product' });

/** The native runtime inside extracted (or mounted) installer Resources. */
export const installerRuntime = resources => path.join(resources, ...RUNTIME.split('/'));

/**
 * Copies the native runtime and the unpacked first-party packages out of the
 * DMG into `target`, laid out as in the app's Resources, with modes and
 * signatures. An installer without unpacked packages has none to copy; the
 * tree that expects one refuses it (installShippedPrograms).
 */
export async function extractInstallerResources({ dmg, mount, target, withMount = withMountedDmg,
  copy = (from, to) => runUpgradeCommand('/usr/bin/ditto', [from, to]) }) {
  await withMount(dmg, mount, async () => {
    const resources = path.join(mount, 'DevRyan.app/Contents/Resources');
    await copy(path.join(resources, RUNTIME), path.join(target, RUNTIME));
    if (existsSync(path.join(resources, UNPACKED_PACKAGES))) await copy(path.join(resources, UNPACKED_PACKAGES), path.join(target, UNPACKED_PACKAGES));
  });
  return target;
}

/** The native programs the release in `source` requires, as `{ id, path, provenance, executable }`, Resources-relative. */
export async function expectedPrograms(source) {
  const config = path.join(source, 'scripts/packaged-app.config.mjs');
  return existsSync(config) ? requiredNativeArtifacts((await import(pathToFileURL(config).href)).default) : [];
}

async function treeFile(source, [, folder, relative]) {
  const manifest = path.join(source, 'packages', folder, 'package.json');
  const name = await readFile(manifest, 'utf8').then(text => JSON.parse(text).name, () => null);
  if (name !== `@devryan/${folder}`) throw programError(`The release tree has no package @devryan/${folder} for a program it requires`);
  return path.join(source, 'packages', folder, ...relative.split('/'));
}

/**
 * Puts every program the tree expects where its server looks for it, from
 * `resources`. Refuses, naming the program, when the installer lacks one, when
 * its bytes differ from its provenance, or when the tree already holds one: a
 * `git archive` holds none, so such a file was built somewhere else. A required
 * artifact packed inside app.asar is a tracked file and must be in the tree.
 */
export async function installShippedPrograms({ source, resources }) {
  const expected = await expectedPrograms(source), shipped = [];
  for (const artifact of expected) {
    const unpacked = UNPACKED_FILE.exec(artifact.path);
    if (unpacked) { shipped.push({ ...artifact, target: await treeFile(source, unpacked) }); continue; }
    const packed = ASAR_FILE.exec(artifact.path);
    if (!packed || !existsSync(await treeFile(source, packed))) throw programError(`The release tree requires ${artifact.id}, which neither it nor the unpacked part of the installer holds`);
  }
  const installed = [];
  for (const [index, row] of (await verifyNativeProvenance(resources, shipped)).entries()) {
    const { id, path: file, provenance, executable, target } = shipped[index];
    if (!row.ok) throw programError(`The release tree expects ${row.name} (${id}) from the installer: ${row.problem}`);
    if (existsSync(target)) throw programError(`The release tree already holds ${row.name}; only the installer's may run`);
    if (executable) await access(path.join(resources, file), constants.X_OK).catch(() => { throw programError(`The installer's ${row.name} is not executable`); });
    await mkdir(path.dirname(target), { recursive: true });
    await cp(path.join(resources, file), target, { errorOnExist: true, force: false });
    await cp(path.join(resources, provenance), path.join(path.dirname(target), path.basename(provenance)), { errorOnExist: true, force: false });
    installed.push({ name: row.name, sha256: row.sha256, bytes: row.bytes });
  }
  return installed;
}
