#!/usr/bin/env node
// Assembles the test `DevRyan.app` and its DMG in the shape file 40 §4.1 lists. From spike S5's bundle.mjs.
//
//   node bundle.mjs --binary <e3x-app> --guard <e3x-guard> --version X.Y.Z --case <a name in plan.mjs> --out <absolute folder>
//     (--from-app <a public DevRyan.app> | --from-repository) [--dmg]
//
// The runtime files, the service bridge and the LaunchAgent plists are taken as they are from the public app, so the
// update changes nothing but the program. Ad hoc signature only. Nothing here starts the app.
import fs from 'node:fs/promises';
import { constants } from 'node:fs';
import path from 'node:path';
import { execFile } from 'node:child_process';
import { promisify, parseArgs } from 'node:util';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { SCENARIOS } from './plan.mjs';

const exec = promisify(execFile);
const repository = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const AGENTS = ['dev.devryan.desktop.runtime-service.plist', 'dev.openchamber.desktop.runtime-service.plist'];

export const sourcesFromApp = app => ({
  agents: path.join(app, 'Contents/Library/LaunchAgents'),
  bridge: path.join(app, 'Contents/Resources/native/DevRyanRuntimeServiceControl.node'),
  runtime: path.join(app, 'Contents/Resources/revert-runtime/darwin-arm64'),
});
export const sourcesFromRepository = () => ({
  agents: path.join(repository, 'packages/electron/resources/runtime-service'),
  bridge: path.join(repository, 'packages/electron/resources/native/DevRyanRuntimeServiceControl.node'),
  runtime: path.join(repository, 'packages/web/runtime/darwin-arm64'),
});

const infoPlist = version => `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
${Object.entries({ CFBundleDevelopmentRegion: 'en', CFBundleDisplayName: 'DevRyan', CFBundleExecutable: 'DevRyan',
    CFBundleIdentifier: 'dev.devryan.desktop', CFBundleInfoDictionaryVersion: '6.0', CFBundleName: 'DevRyan', CFBundlePackageType: 'APPL',
    CFBundleShortVersionString: version, CFBundleVersion: version, LSApplicationCategoryType: 'public.app-category.developer-tools',
    LSMinimumSystemVersion: '13.0', NSPrincipalClass: 'NSApplication' }).map(([key, value]) => `  <key>${key}</key><string>${value}</string>`).join('\n')}
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
`;

const clone = (from, to) => fs.copyFile(from, to, constants.COPYFILE_FICLONE);
export const duBytes = async target => Number.parseInt((await exec('/usr/bin/du', ['-sk', target])).stdout, 10) * 1024;

export async function buildBundle({ binary, guard, version, scenario, out, sources }) {
  const seal = SCENARIOS[scenario];
  if (!/^\d+\.\d+\.\d+$/.test(version ?? '') || !seal || !path.isAbsolute(out ?? '')) throw new Error('A version, a known case and an absolute folder are needed');
  const app = path.join(out, 'DevRyan.app'), contents = path.join(app, 'Contents');
  await fs.mkdir(out, { recursive: true });
  await fs.mkdir(app);
  for (const directory of ['MacOS', 'Library/LaunchAgents', 'Resources/native', 'Resources/revert-runtime/darwin-arm64']) await fs.mkdir(path.join(contents, directory), { recursive: true });
  await fs.writeFile(path.join(contents, 'Info.plist'), infoPlist(version));
  await fs.writeFile(path.join(contents, 'PkgInfo'), 'APPL????');
  await fs.writeFile(path.join(contents, 'Resources/e3x.json'), `${JSON.stringify({ version, case: seal.case, guardian: seal.guardian, ...(seal.kill ? { kill: seal.kill } : {}) })}\n`);
  // With the guardian, the main executable is the small program and the app lies beside it; the control has the app alone.
  const programs = seal.guardian ? { DevRyan: guard, 'DevRyan-app': binary } : { DevRyan: binary };
  for (const [name, from] of Object.entries(programs)) {
    await clone(from, path.join(contents, 'MacOS', name));
    await fs.chmod(path.join(contents, 'MacOS', name), 0o755);
  }
  for (const name of AGENTS) await clone(path.join(sources.agents, name), path.join(contents, 'Library/LaunchAgents', name));
  const bridge = path.join(contents, 'Resources/native/DevRyanRuntimeServiceControl.node');
  await clone(sources.bridge, bridge);
  // The filter of packages/electron/package.json (mac.extraResources, revert-runtime).
  for (const name of await fs.readdir(sources.runtime)) {
    if (name !== 'native-bundle.json' && (!name.startsWith('DevRyan-') || name.startsWith('DevRyan-opencode'))) continue;
    const from = path.join(sources.runtime, name), to = path.join(contents, 'Resources/revert-runtime/darwin-arm64', name);
    await clone(from, to);
    await fs.chmod(to, (await fs.stat(from)).mode & 0o777); // modes are part of the manifest
  }
  // The bridge, then the bundle; never --deep, so the runtime keeps the signatures its manifest records.
  await exec('/usr/bin/codesign', ['--force', '--sign', '-', bridge]);
  if (seal.guardian) await exec('/usr/bin/codesign', ['--force', '--sign', '-', '--identifier', 'dev.devryan.desktop', path.join(contents, 'MacOS/DevRyan-app')], { maxBuffer: 1024 * 1024 });
  await exec('/usr/bin/codesign', ['--force', '--sign', '-', app], { maxBuffer: 1024 * 1024 });
  await exec('/usr/bin/codesign', ['--verify', '--deep', '--strict', app], { maxBuffer: 1024 * 1024 });
  return app;
}

export async function buildDmg({ app, version, out }) {
  const dmg = path.join(out, `DevRyan-${version}-arm64.dmg`);
  const scratch = await fs.mkdtemp(path.join(out, 'dmg-'));
  const image = path.join(scratch, 'rw.dmg'), mount = path.join(scratch, 'mount');
  await fs.mkdir(mount);
  let attached = false;
  try {
    const megabytes = Math.ceil(await duBytes(app) * 1.15 / 1024 / 1024) + 32;
    await exec('/usr/bin/hdiutil', ['create', '-quiet', '-size', `${megabytes}m`, '-fs', 'HFS+', '-volname', `DevRyan ${version}`, '-type', 'UDIF', '-layout', 'NONE', image], { timeout: 300_000 });
    await exec('/usr/bin/hdiutil', ['attach', '-quiet', '-nobrowse', '-noautoopen', '-noverify', '-mountpoint', mount, image], { timeout: 120_000 });
    attached = true;
    await fs.writeFile(path.join(mount, '.metadata_never_index'), '');
    await exec('/usr/bin/ditto', [app, path.join(mount, 'DevRyan.app')], { timeout: 300_000 });
    await exec('/usr/bin/hdiutil', ['detach', '-quiet', mount], { timeout: 120_000 });
    attached = false;
    await exec('/usr/bin/hdiutil', ['convert', '-quiet', image, '-format', 'UDZO', '-o', dmg], { timeout: 600_000 });
  } finally {
    if (attached) await exec('/usr/bin/hdiutil', ['detach', '-force', '-quiet', mount]).catch(() => {});
    await fs.rm(scratch, { recursive: true, force: true });
  }
  const bytes = await fs.readFile(dmg);
  return { dmg, size: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex') };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const { values } = parseArgs({ options: { binary: { type: 'string' }, guard: { type: 'string' }, version: { type: 'string' }, case: { type: 'string' }, out: { type: 'string' },
    'from-app': { type: 'string' }, 'from-repository': { type: 'boolean' }, dmg: { type: 'boolean' } } });
  if (!values.binary || Boolean(values['from-app']) === Boolean(values['from-repository'])) throw new Error('--binary and one of --from-app, --from-repository are needed');
  const app = await buildBundle({ binary: values.binary, guard: values.guard, version: values.version, scenario: values.case, out: values.out,
    sources: values['from-app'] ? sourcesFromApp(values['from-app']) : sourcesFromRepository() });
  console.log(JSON.stringify({ app, bytes: await duBytes(app), ...(values.dmg ? await buildDmg({ app, version: values.version, out: values.out }) : {}) }));
}
