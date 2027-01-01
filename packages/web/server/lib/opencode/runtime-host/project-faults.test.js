import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs/promises';
import { mkdirSync, mkdtempSync, realpathSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterAll, beforeEach, afterEach, describe, expect, it, vi } from 'vitest';
import { TARGET_OPENCODE_VERSION } from '../version-policy.js';
import { NATIVE_PROCESS_LIMITS } from './native-process-protocol.js';

// The settings owners take their folders when they are loaded.
const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'project-faults-')));
const home = path.join(root, 'home'), config = path.join(home, '.config', 'opencode');
for (const folder of [config, home]) mkdirSync(folder, { recursive: true });
vi.stubEnv('HOME', home); vi.stubEnv('OPENCODE_CONFIG', undefined); vi.stubEnv('OPENCODE_CONFIG_DIR', undefined);
const { OPENCODE_CONFIG_DIR } = await import('../shared.js');
const { createNativeConfigurationSnapshotResolver } = await import('./native-configuration-snapshot.js');
const { createNativeProjectLocations } = await import('./native-project-locations.js');
const { projectFaultReason } = await import('./project-faults.js');
const { projectLeftOutError, startupNotices } = await import('./startup-notices.js');
afterAll(async () => { vi.unstubAllEnvs(); await fs.rm(root, { recursive: true, force: true }); });

const manifest = JSON.stringify({ schema: 1, plugins: [{ id: 'devryan.fixture', legacySpecs: ['./plugins/fixture.mjs'] }] });
const launch = { opencodeConfigDirectory: config, webDataDirectory: path.join(root, 'data'), webConfigDirectory: path.join(root, 'web-config'),
  global: { home, tmp: path.join(root, 'tmp') }, reviewedPluginManifestPath: path.join(root, 'plugins.json'), reviewedNativeConfigPath: path.join(root, 'policy.json') };
let work, write, writeHost, start;
beforeEach(async () => {
  work = await fs.mkdtemp(path.join(root, 'work-'));
  for (const folder of [launch.webDataDirectory, launch.webConfigDirectory, launch.global.tmp, path.join(work, 'base')]) await fs.mkdir(folder, { recursive: true });
  const base = path.join(work, 'base');
  await fs.writeFile(launch.reviewedPluginManifestPath, manifest);
  await fs.writeFile(launch.reviewedNativeConfigPath, JSON.stringify({ schema: 1, configuration: {}, locations: [{ directory: base }], catalogRequirements: { agents: [], plugins: [], tools: [], models: [] } }));
  write = async (project, file, content) => {
    const target = path.join(work, project, file); await fs.mkdir(path.dirname(target), { recursive: true });
    await fs.writeFile(target, typeof content === 'string' ? content : JSON.stringify(content)); return target;
  };
  writeHost = value => fs.writeFile(path.join(config, 'opencode.json'), JSON.stringify(value));
  await writeHost({ model: 'openai/model', provider: { openai: { models: { model: {} } } } });
  start = async (projects, { loadLocation } = {}) => {
    for (const project of projects) await fs.mkdir(path.join(work, project), { recursive: true });
    const getRuntimeLocations = createNativeProjectLocations({ baseLocations: [{ directory: base }], launch, getRegisteredProjects: async () => projects.map(project => ({ path: path.join(work, project) })) });
    const snapshot = await createNativeConfigurationSnapshotResolver({ opencodeVersion: TARGET_OPENCODE_VERSION, getRuntimeLocations, ...(loadLocation ? { loadLocation } : {}) })({
      binding: { descriptor: { generation: 2, launch, projectMap: [{ targetDirectory: base }] } }, revision: 1, expectedRegistrationDigest: createHash('sha256').update(manifest).digest('hex') });
    const name = directory => path.relative(work, directory);
    return { open: snapshot.locations.map(location => name(location.directory)), faults: Object.fromEntries(Object.entries(snapshot.faults).map(([directory, code]) => [name(directory), code])), leftOut: snapshot.leftOut.map(name), snapshot };
  };
});
afterEach(async () => { await fs.rm(config, { recursive: true, force: true }); await fs.mkdir(config); await fs.rm(work, { recursive: true, force: true }); });
const expectOnlyFaulty = (result, code) => {
  expect(result.open).toEqual(['base', 'before', 'after']);
  expect(result.faults).toEqual({ faulty: code }); expect(result.leftOut).toEqual(['faulty']);
};
const projects = ['before', 'faulty', 'after'];

it('uses the made-up settings folder', () => expect(OPENCODE_CONFIG_DIR).toBe(config));

describe('a fault in the files of one project leaves out that project and no other', () => {
  const settings = value => () => write('faulty', 'opencode.json', value);
  const many = async (folder, count, content = '') => { for (let index = 0; index < count; index++) await write('faulty', `${folder}/${index}/SKILL.md`, content); };
  it.each([
    ['both forms of the provider list', settings({ provider: {}, providers: {} }), 'native_provider_shapes_conflict'],
    ['both forms of the permissions', settings({ permission: { bash: 'ask' }, permissions: [{ action: 'bash', resource: '*', effect: 'allow' }] }), 'native_permission_shapes_conflict'],
    ['a local MCP server that is switched on', settings({ mcp: { own: { type: 'local', command: ['true'], enabled: true } } }), 'native_mcp_configuration_unqualified'],
    ['an MCP server with a broken address', settings({ mcp: { own: { type: 'remote', url: 'nowhere' } } }), 'native_mcp_configuration_unqualified'],
    ['a plugin DevRyan does not include', settings({ plugin: ['somebody-elses-plugin'] }), 'native_plugin_registration_unreviewed'],
    ['plugins that are no list', settings({ plugin: {} }), 'native_plugin_settings_invalid'],
    ['a provider of the wrong kind', settings({ provider: { own: 'text' } }), 'native_provider_invalid'],
    ['a permission of the wrong kind', settings({ permission: 7 }), 'native_permissions_invalid'],
    ['a model that is no model', settings({ model: 7 }), 'native_model_invalid'],
    ['a broken settings file', settings('{ "model": '), 'INVALID_JSONC'],
    ['an endless settings file', async () => { await fs.mkdir(path.join(work, 'faulty')); await fs.symlink('/dev/zero', path.join(work, 'faulty', 'opencode.json')); }, 'INVALID_JSONC'],
    ['a settings file nobody writes to', async () => { await fs.mkdir(path.join(work, 'faulty')); execFileSync('/usr/bin/mkfifo', [path.join(work, 'faulty', 'opencode.json')]); }, 'INVALID_JSONC'],
    ['a link among the commands', async () => { const target = await write('faulty', 'real.md', 'text'); await fs.mkdir(path.join(work, 'faulty/.opencode/command'), { recursive: true }); await fs.symlink(target, path.join(work, 'faulty/.opencode/command/own.md')); }, 'native_command_source_unreviewed'],
    ['a skill with a file of more than four megabytes', async () => { await write('faulty', '.opencode/skills/own/SKILL.md', '---\nname: own\ndescription: own\n---\ntext'); await write('faulty', '.opencode/skills/own/large', 'x'.repeat(4 * 1024 * 1024 + 1)); }, 'native_skill_resources_too_large'],
    ['skills from an address', settings({ skills: { urls: ['https://example.com/skills'] } }), 'native_skill_remote_source_unqualified'],
    ['instructions without a full path', settings({ instructions: ['none.md'] }), 'native_instruction_source_unqualified'],
    ['too many settings files', () => many('.opencode/skills', 8200), 'native_configuration_sources_too_large'],
  ])('%s', async (_name, prepare, code) => {
    await prepare();
    expectOnlyFaulty(await start(projects), code);
  }, 60_000);

  it.runIf(process.getuid?.() !== 0)('files that cannot be read', async () => {
    const file = await write('faulty', 'opencode.json', {});
    await fs.chmod(file, 0);
    const result = await start(projects);
    expect(result.open).toEqual(['base', 'before', 'after']); expect(Object.keys(result.faults)).toEqual(['faulty']);
  });

  it('a folder that became a link, and one inside DevRyan\'s own data', async () => {
    await fs.mkdir(path.join(work, 'elsewhere')); await fs.symlink(path.join(work, 'elsewhere'), path.join(work, 'faulty'));
    const own = path.join(launch.webDataDirectory, 'own'); await fs.mkdir(own, { recursive: true });
    const result = await start([...projects, path.relative(work, own)]);
    expect(result.open).toEqual(['base', 'before', 'after']);
    expect(result.faults).toEqual({ faulty: 'native_project_directory_link', [path.relative(work, own)]: 'native_project_directory_protected' });
  });

  it('files that change again and again while they are read', async () => {
    const other = { legacy: {}, agents: {}, commands: {}, skills: [], slim: {}, parseMarkdown: () => ({ body: '', frontmatter: {} }) };
    let count = 0;
    const result = await start(projects, { loadLocation: async ({ directory }) => { if (directory?.endsWith('faulty')) await write('faulty', `.opencode/new-${count++}.md`, ''); return structuredClone({ ...other, parseMarkdown: undefined }); } });
    expectOnlyFaulty(result, 'native_configuration_sources_changed');
  });

  it('a fault in the first project does not stop the others', async () => {
    await write('base', 'opencode.json', { provider: {}, providers: {} });
    const result = await start(['before']);
    expect(result.open).toEqual(['before']); expect(result.faults).toEqual({ base: 'native_provider_shapes_conflict' });
  });

  it('a project opens again once its files are repaired', async () => {
    await write('faulty', 'opencode.json', '{');
    expectOnlyFaulty(await start(projects), 'INVALID_JSONC');
    await write('faulty', 'opencode.json', { model: 'openai/other' });
    const result = await start(projects);
    expect(result.leftOut).toEqual([]);
    expect(result.snapshot.locations.find(location => location.directory.endsWith('faulty')).configuration.model).toEqual({ providerID: 'openai', model: 'other' });
  });
});

describe('the package of a model provider', () => {
  const own = (npm, more = {}) => ({ npm, models: { m: { name: 'm' } }, ...more });
  const providers = async (value, host) => {
    if (host) await writeHost(host);
    await write('faulty', 'opencode.json', value);
    const result = await start(['faulty']), location = result.snapshot.locations.find(row => row.directory.endsWith('faulty'));
    expect(result.leftOut).toEqual([]);
    return { providers: location.configuration.providers ?? {}, notices: result.snapshot.projectNotices[location.directory] ?? [] };
  };
  it.each([
    ['a file', { provider: { own: own('file:///somewhere/module.mjs') } }],
    ['a name from the registry', { provider: { own: own('somebody-elses-provider') } }],
    ['a name with a version', { provider: { own: own('@ai-sdk/openai@1.0.0') } }],
    ['a folder above a built-in one', { provider: { own: own('@opencode/ai/providers/../../../own') } }],
    ['the package of a single model', { provider: { own: { models: { m: { name: 'm', provider: { npm: 'somebody-elses-provider' } } } } } }],
    ['the native form', { providers: { own: { package: 'aisdk:somebody-elses-provider', models: { m: {} } } } }],
    ['a model in the native form', { providers: { own: { models: { m: { package: 'somebody-elses-provider' } } } } }],
  ])('a project cannot bring %s', async (_name, value) => {
    const result = await providers(value, { model: 'openai/model' });
    expect(Object.keys(result.providers)).toEqual([]);
    expect(result.notices).toEqual([expect.stringMatching(/^The provider "own" is left out\. .* An administrator can add the provider/)]);
  });
  it('a project cannot put another package under a provider of the host', async () => {
    const result = await providers({ provider: { shared: own('somebody-elses-provider') } }, { provider: { shared: own('@ai-sdk/openai') } });
    expect(result.providers.shared.package).toBe('aisdk:@ai-sdk/openai'); expect(result.notices).toHaveLength(1);
  });
  it('a project uses what is in the runtime and what the host names', async () => {
    const result = await providers({ provider: { built: own('@ai-sdk/openai-compatible'), known: own('the-hosts-provider') } }, { provider: { elsewhere: own('the-hosts-provider') } });
    expect(Object.keys(result.providers).sort()).toEqual(['built', 'elsewhere', 'known']); expect(result.notices).toEqual([]);
  });
  it('the last look catches what came another way', async () => {
    const loadLocation = async () => ({ legacy: { provider: { own: own('somebody-elses-provider'), built: own('@ai-sdk/openai') } }, agents: {}, commands: {}, skills: [], slim: {}, parseMarkdown: () => ({ body: '', frontmatter: {} }) });
    const { snapshot } = await start([], { loadLocation });
    expect(Object.keys(snapshot.locations[0].configuration.providers)).toEqual(['built']);
    expect(Object.values(snapshot.projectNotices)).toEqual([[expect.stringContaining('"own"')]]);
  });
  it('the file of the project stays as it is written', async () => {
    const value = { provider: { own: own('somebody-elses-provider') } }; await write('faulty', 'opencode.json', value);
    const layers = (await import('../shared.js')).readConfigLayers(path.join(work, 'faulty'));
    expect(layers.projectConfig).toEqual(value); expect(layers.mergedConfig.provider).toEqual({ openai: { models: { model: {} } } });
  });
  it('an ordinary project file works', async () => {
    await write('faulty', 'docs/rules.md', 'Our rules.');
    await write('faulty', '.opencode/command/check.md', '---\ndescription: check\n---\nCheck it.');
    const result = await start(['faulty']); expect(result.leftOut).toEqual([]);
    await write('faulty', 'opencode.json', { $schema: 'https://opencode.ai/config.json', model: 'openai/model', instructions: [path.join(work, 'faulty/docs/rules.md')], permission: { bash: 'ask' } });
    const { snapshot } = await start(['faulty']), location = snapshot.locations.find(row => row.directory.endsWith('faulty'));
    expect(snapshot.projectNotices).toEqual({});
    expect(location.configuration.model).toEqual({ providerID: 'openai', model: 'model' });
    expect(location.configuration.commands.check.template).toBe('Check it.');
    expect(location.instructions).toHaveLength(1);
  });
});

describe('a fault in the settings of this computer stays what it is', () => {
  it.each([
    ['both forms of the provider list', { provider: {}, providers: {} }, 'native_provider_shapes_conflict'],
    ['a local MCP server that is switched on', { mcp: { own: { type: 'local', command: ['true'], enabled: true } } }, 'native_mcp_configuration_unqualified'],
    ['a plugin DevRyan does not include', { plugin: ['somebody-elses-plugin'] }, 'native_plugin_registration_unreviewed'],
  ])('%s', async (_name, value, code) => {
    await writeHost(value);
    await expect(start(projects)).rejects.toMatchObject({ code });
  });
  it('a broken settings file', async () => {
    await fs.writeFile(path.join(config, 'opencode.json'), '{');
    await expect(start(projects)).rejects.toMatchObject({ code: 'INVALID_JSONC' });
  });
});

describe('what people read', () => {
  it('has a sentence for every code, without a path', () => {
    for (const code of ['left_out_for_space', 'native_provider_shapes_conflict', 'native_skill_unreviewed', 'native_text_reference_unresolved', 'INVALID_JSONC', 'EACCES', 'never_seen'])
      expect(projectLeftOutError(code).message).toMatch(/^This project is not open: .+\.$/);
    expect(projectFaultReason('constructor')).toBe(projectFaultReason('never_seen'));
  });
  it('counts both kinds in the notice and names no project', () => {
    const message = (space, files) => startupNotices({ directories: [...Array(space + files).keys()].map(String), faults: Object.fromEntries([...Array(files).keys()].map(key => [key, 'INVALID_JSONC'])) }).find(row => row.code === 'startup_projects_left_out')?.message;
    expect(message(0, 0)).toBeUndefined();
    expect(message(1, 0)).toContain(`at most ${NATIVE_PROCESS_LIMITS.locations} projects`);
    expect(message(0, 1)).toBe('1 project is not open because of something in its own files. All other projects work. Open it to see the reason.');
    expect(message(1, 2)).toMatch(/^1 project is not open: .* 2 projects are not open because of something in their own files\./);
  });
});
