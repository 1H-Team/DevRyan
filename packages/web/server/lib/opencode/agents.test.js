import fs from 'node:fs/promises';
import { TARGET_OPENCODE_VERSION } from './version-policy.js';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { parse as parseJsonc } from 'jsonc-parser';

import {
  deleteAgentBackupModel,
  getAgentConfig,
  getAgentSources,
  listAgentBackupModels,
  listConfigAgents,
  listManagedRuntimeAgentModelOverrides,
  listShadowedAgentModelOverrides,
  normalizeAgentBackupModel,
  previewAgentModelOverride,
  resolveLocalAgentBackupExecution,
  writeAgentBackupModel,
  writeAgentModelOverride,
} from './agents.js';
import { createHash } from 'node:crypto';
import { createNativeConfigurationSnapshotResolver } from './runtime-host/native-configuration-snapshot.js';

const writeAgentMarkdown = async (agentDirectory, name, frontmatterLines) => {
  await fs.mkdir(agentDirectory, { recursive: true });
  await fs.writeFile(
    path.join(agentDirectory, `${name}.md`),
    [
      '---',
      ...frontmatterLines,
      '---',
      '',
      `${name} prompt`,
      '',
    ].join('\n'),
    'utf8',
  );
};

const writeProjectAgent = async (projectDirectory, name, frontmatterLines) => (
  writeAgentMarkdown(path.join(projectDirectory, '.opencode', 'agents'), name, frontmatterLines)
);

const writeSlimInstalledAgent = async (slimConfigDirectory, name, frontmatterLines) => (
  writeAgentMarkdown(path.join(slimConfigDirectory, 'agents'), name, frontmatterLines)
);

const writeJson = async (filePath, data) => {
  await fs.mkdir(path.dirname(filePath), { recursive: true });
  await fs.writeFile(filePath, `${JSON.stringify(data, null, 2)}\n`, 'utf8');
};

const readJsonc = async (filePath) => parseJsonc(await fs.readFile(filePath, 'utf8'), [], { allowTrailingComma: true });

describe('agent model overrides', () => {
  let tempRoot;
  let projectDirectory;
  let userConfigPath;

  beforeEach(async () => {
    tempRoot = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-agent-model-overrides-')));
    projectDirectory = path.join(tempRoot, 'project');
    userConfigPath = path.join(tempRoot, 'opencode-config', 'config.json');
    await fs.mkdir(path.dirname(userConfigPath), { recursive: true });
  });

  afterEach(async () => {
    if (tempRoot) {
      await fs.rm(tempRoot, { recursive: true, force: true });
    }
    tempRoot = undefined;
  });

  it('resolves packaged, project and Slim-only agent sources from the supplied fixture configuration', async () => {
    const slimConfigDirectory = path.dirname(userConfigPath);
    const slimConfigPath = path.join(slimConfigDirectory, 'devryan-agents.json');
    const options = { userConfigPath, slimConfigDirectory, env: {} };
    const packaged = getAgentSources('designer', projectDirectory, options);
    expect(packaged.md).toMatchObject({ exists: true, scope: 'packaged' });
    expect(packaged.packagedMd.exists).toBe(true);
    expect(packaged.md.fields).toContain('prompt');
    expect(packaged.json).toEqual({ exists: false, path: null, scope: null, fields: [] });

    await writeJson(slimConfigPath, { agents: {
      designer: { model: 'fixture/designer', variant: 'medium' },
      'fixture-specialist': { model: 'fixture/specialist' },
    } });
    const configured = getAgentSources('designer', projectDirectory, options);
    expect(configured.md).toEqual(packaged.md);
    expect(configured.json).toEqual({ exists: true, path: slimConfigPath, scope: 'slim', fields: ['model', 'variant'] });

    await writeProjectAgent(projectDirectory, 'designer', ['mode: subagent', 'model: fixture/project']);
    const project = getAgentSources('designer', projectDirectory, options);
    expect(project.md).toMatchObject({ exists: true, scope: 'project', path: path.join(projectDirectory, '.opencode', 'agents', 'designer.md') });
    expect(project.json).toEqual(configured.json);

    const slimOnly = getAgentSources('fixture-specialist', projectDirectory, options);
    expect(slimOnly.md).toEqual({ exists: false, scope: null, path: null, fields: [] });
    expect(slimOnly.json).toEqual(configured.json);
    expect(getAgentSources('fixture-missing', projectDirectory, options).md.exists).toBe(false);
  });

  it('persists a partial default selection without re-inheriting the preset effort', async () => {
    await writeJson(path.join(path.dirname(userConfigPath), 'devryan-agents.json'), {
      preset: 'team', presets: { team: { explorer: { model: 'opencode-go/deepseek-v4.1-flash', variant: 'medium' } } },
    });
    const options = { userConfigPath };
    const previous = getAgentConfig('explorer', projectDirectory, options).config;
    expect(previous.variant).toBe('medium');
    const preview = previewAgentModelOverride(previous, { variant: null });
    writeAgentModelOverride('explorer', preview.override, projectDirectory, options);
    const saved = getAgentConfig('explorer', projectDirectory, options).config;
    expect(saved.model).toEqual(previous.model);
    expect(saved.variant).toBeUndefined();
    expect(saved.model).toEqual(preview.config.model);
  });

  it('keeps Provider default when the installed agent file carries its own variant', async () => {
    const slimConfigDirectory = path.dirname(userConfigPath);
    await writeJson(path.join(slimConfigDirectory, 'devryan-agents.json'), {
      preset: 'openai',
      presets: { openai: { explorer: { model: 'openai/gpt-5.4-mini', variant: 'low' } } },
      agents: { explorer: { model: 'opencode/nemotron-3.5-lightning-free' } },
    });
    await writeSlimInstalledAgent(slimConfigDirectory, 'explorer', [
      'mode: subagent',
      'model: opencode/deepseek-v4-flash',
      'variant: medium',
    ]);

    const options = { userConfigPath, slimConfigDirectory };
    const explorer = listConfigAgents(projectDirectory, options).find((agent) => agent.name === 'explorer');
    expect(explorer.model).toEqual({ providerID: 'opencode', modelID: 'nemotron-3.5-lightning-free' });
    expect(explorer.variant).toBeUndefined();
    expect(getAgentConfig('explorer', projectDirectory, options).config.variant).toBeUndefined();
  });

  it('persists the validated effective pair for partial model changes', async () => {
    await writeProjectAgent(projectDirectory, 'builder', ['mode: primary', 'model: openai/original', 'variant: low']);
    const options = { userConfigPath };
    writeAgentModelOverride('builder', { model: 'openai/selected', variant: 'high' }, projectDirectory, options);
    const preview = previewAgentModelOverride(getAgentConfig('builder', projectDirectory, options).config, { model: 'openai/next' });
    expect(preview.override).toEqual({ model: 'openai/next', variant: 'high' });
    writeAgentModelOverride('builder', preview.override, projectDirectory, options);
    expect(getAgentConfig('builder', projectDirectory, options).config).toMatchObject({ model: { providerID: 'openai', modelID: 'next' }, variant: 'high' });
  });

  it('replaces markdown modelRefs when applying a saved scalar model override', async () => {
    await writeProjectAgent(projectDirectory, 'builder', [
      'mode: primary',
      'model: anthropic/claude-sonnet-4-5',
      'modelRefs:',
      '  - anthropic/claude-sonnet-4-5',
      'variant: low',
    ]);

    writeAgentModelOverride(
      'builder',
      { model: 'openai/gpt-5.5', variant: 'high' },
      projectDirectory,
      { userConfigPath },
    );

    const config = getAgentConfig('builder', projectDirectory, { userConfigPath }).config;
    const listed = listConfigAgents(projectDirectory, { userConfigPath }).find((agent) => agent.name === 'builder');

    expect(config.model).toEqual({ providerID: 'openai', modelID: 'gpt-5.5' });
    expect(config.modelRefs).toEqual(['openai/gpt-5.5']);
    expect(config.variant).toBe('high');
    expect(listed?.modelRefs).toEqual(['openai/gpt-5.5']);
  });

  it('clears an inherited thinking variant when the override variant is null', async () => {
    await writeProjectAgent(projectDirectory, 'builder', [
      'mode: primary',
      'model: anthropic/claude-sonnet-4-5',
      'variant: low',
    ]);

    writeAgentModelOverride(
      'builder',
      { model: 'openai/gpt-5.5', variant: null },
      projectDirectory,
      { userConfigPath },
    );

    const config = getAgentConfig('builder', projectDirectory, { userConfigPath }).config;

    expect(config.model).toEqual({ providerID: 'openai', modelID: 'gpt-5.5' });
    expect(config.modelRefs).toEqual(['openai/gpt-5.5']);
    expect(config.variant).toBeUndefined();
  });

  it('preserves ordered Council councillor modelRefs while keeping the scalar model as synthesizer', async () => {
    await writeProjectAgent(projectDirectory, 'council', [
      'mode: all',
      'model: anthropic/claude-sonnet-4-5',
      'modelRefs:',
      '  - anthropic/claude-sonnet-4-5',
      'variant: low',
    ]);

    writeAgentModelOverride(
      'council',
      {
        model: 'openai/gpt-5.5',
        variant: 'medium',
        councillors: [
          { model: 'openai/gpt-5.3-codex', variant: 'high' },
          { model: 'opencode-go/kimi-k2.6', variant: null },
        ],
      },
      projectDirectory,
      { userConfigPath },
    );

    const config = getAgentConfig('council', projectDirectory, { userConfigPath }).config;

    expect(config.model).toEqual({ providerID: 'openai', modelID: 'gpt-5.5' });
    expect(config.variant).toBe('medium');
    expect(config.councillors).toEqual([
      { model: 'openai/gpt-5.3-codex', variant: 'high' },
      { model: 'opencode-go/kimi-k2.6', variant: null },
    ]);
    expect(config.modelRefs).toEqual([
      'openai/gpt-5.3-codex',
      'opencode-go/kimi-k2.6',
    ]);
  });

  it('projects a Council companion into the existing agent read-model contract', async () => {
    await writeProjectAgent(projectDirectory, 'council', [
      'mode: all',
      'model: openai/gpt-5.5',
    ]);
    await writeJson(path.join(projectDirectory, '.opencode', 'agents', 'council.models.json'), {
      version: 1,
      councillors: [
        { model: 'openai/gpt-5.5', variant: 'medium' },
        { model: 'opencode/deepseek-v4-flash' },
      ],
    });

    const config = getAgentConfig('council', projectDirectory, { userConfigPath }).config;

    expect(config.model).toEqual({ providerID: 'openai', modelID: 'gpt-5.5' });
    expect(config.councillors).toEqual([
      { model: 'openai/gpt-5.5', variant: 'medium' },
      { model: 'opencode/deepseek-v4-flash' },
    ]);
    expect(config.modelRefs).toEqual([
      'openai/gpt-5.5',
      'opencode/deepseek-v4-flash',
    ]);
  });

  it('writes Slim-managed model overrides to oh-my-opencode-slim config instead of the DevRyan sidecar', async () => {
    const slimConfigDirectory = path.dirname(userConfigPath);
    const slimConfigPath = path.join(slimConfigDirectory, 'devryan-agents.json');
    await writeJson(userConfigPath, {
    });
    await writeJson(slimConfigPath, {
      preset: 'openai',
      presets: {
        openai: {
          orchestrator: { model: 'openai/gpt-5.5', variant: 'medium', skills: ['*'], mcps: ['*'] },
        },
      },
      agents: {
        orchestrator: { skills: ['*'], mcps: ['*'] },
      },
    });

    writeAgentModelOverride(
      'orchestrator',
      { model: 'openai/gpt-5.4-mini', variant: null },
      projectDirectory,
      { userConfigPath, slimConfigDirectory },
    );

    const slimConfig = await readJsonc(slimConfigPath);
    expect(slimConfig.agents.orchestrator).toEqual({
      model: 'openai/gpt-5.4-mini',
      skills: ['*'],
      mcps: ['*'],
    });
    await expect(fs.stat(path.join(path.dirname(userConfigPath), '.openchamber', 'config.json'))).rejects.toMatchObject({ code: 'ENOENT' });

    const config = getAgentConfig('orchestrator', projectDirectory, { userConfigPath, slimConfigDirectory }).config;
    expect(config.model).toEqual({ providerID: 'openai', modelID: 'gpt-5.4-mini' });
    expect(config.variant).toBeUndefined();
    expect(config.overrides).toEqual({ model: true, variant: true, councillors: false });
  });

  it('routes Slim-installed global agent overrides to Slim config', async () => {
    const slimConfigDirectory = path.dirname(userConfigPath);
    const slimConfigPath = path.join(slimConfigDirectory, 'devryan-agents.json');
    await writeJson(userConfigPath, {
    });
    await writeJson(slimConfigPath, {
      preset: 'openai',
      presets: {
        openai: {
          orchestrator: { model: 'openai/gpt-5.5', variant: 'medium' },
        },
      },
    });
    await writeSlimInstalledAgent(slimConfigDirectory, 'council', [
      'mode: all',
      'model: openai/gpt-5.5',
      'variant: medium',
    ]);

    writeAgentModelOverride(
      'council',
      { model: 'openai/gpt-5.4-mini', variant: 'low' },
      projectDirectory,
      { userConfigPath, slimConfigDirectory },
    );

    const slimConfig = await readJsonc(slimConfigPath);
    expect(slimConfig.agents.council).toEqual({
      model: 'openai/gpt-5.4-mini',
      variant: 'low',
    });

    // DevRyan's packaged Council stays authoritative; the routing applies over it.
    const config = getAgentConfig('council', projectDirectory, { userConfigPath, slimConfigDirectory }).config;
    expect(config.scope).toBe('packaged');
    expect(config.model).toEqual({ providerID: 'openai', modelID: 'gpt-5.4-mini' });
    expect(config.variant).toBe('low');
  });

  it('keeps DevRyan project agents authoritative in wrapper mode while applying Slim model metadata', async () => {
    const slimConfigDirectory = path.dirname(userConfigPath);
    const slimConfigPath = path.join(slimConfigDirectory, 'devryan-agents.json');
    await writeJson(userConfigPath, {
    });
    await writeJson(slimConfigPath, {
      preset: 'openai',
      presets: {
        openai: {
          orchestrator: { model: 'openai/gpt-5.5', variant: 'medium', skills: ['*'], mcps: ['*'] },
          fixer: { model: 'openai/gpt-5.5', variant: 'low', skills: [], mcps: [] },
          'slim-only': { model: 'openai/gpt-5.4-mini', variant: 'low' },
        },
      },
    });
    await writeSlimInstalledAgent(slimConfigDirectory, 'orchestrator', [
      'mode: primary',
      'model: stale/slim',
      'permission:',
      '  "*": allow',
    ]);
    await writeProjectAgent(projectDirectory, 'orchestrator', [
      'mode: primary',
      'model: stale/project-orchestrator',
      'variant: stale',
      'permission:',
      '  "*": deny',
      '  task:',
      '    fixer: allow',
    ]);

    const agents = listConfigAgents(projectDirectory, { userConfigPath, slimConfigDirectory });
    const orchestrator = agents.find((agent) => agent.name === 'orchestrator');
    const fixer = agents.find((agent) => agent.name === 'fixer');

    expect(orchestrator).toMatchObject({
      scope: 'project',
      source: 'project',
      prompt: 'orchestrator prompt',
      model: { providerID: 'openai', modelID: 'gpt-5.5' },
      modelRefs: ['openai/gpt-5.5'],
      variant: 'medium',
      permission: {
        '*': 'deny',
        task: { fixer: 'allow' },
      },
      overrides: { model: false, variant: false, councillors: false },
    });
    expect(fixer).toMatchObject({
      scope: 'packaged',
      source: 'packaged',
      model: { providerID: 'openai', modelID: 'gpt-5.5' },
      variant: 'low',
    });
    expect(agents.find((agent) => agent.name === 'slim-only')).toMatchObject({
      scope: 'slim',
      source: 'slim',
      model: { providerID: 'openai', modelID: 'gpt-5.4-mini' },
    });

    writeAgentModelOverride(
      'orchestrator',
      { model: 'openai/gpt-5.4-mini', variant: null },
      projectDirectory,
      { userConfigPath, slimConfigDirectory },
    );

    const slimConfig = await readJsonc(slimConfigPath);
    expect(slimConfig.agents.orchestrator).toEqual({
      model: 'openai/gpt-5.4-mini',
    });
    await expect(fs.stat(path.join(path.dirname(userConfigPath), '.openchamber', 'config.json'))).rejects.toMatchObject({ code: 'ENOENT' });
    expect(getAgentConfig('orchestrator', projectDirectory, { userConfigPath, slimConfigDirectory }).config).toMatchObject({
      scope: 'project',
      source: 'project',
      model: { providerID: 'openai', modelID: 'gpt-5.4-mini' },
      overrides: { model: true, variant: true, councillors: false },
    });
  });
});

describe('agent backup models', () => {
  let tempRoot;
  let projectDirectory;
  let userConfigPath;
  let sidecarPath;

  beforeEach(async () => {
    tempRoot = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-agent-backup-models-')));
    projectDirectory = path.join(tempRoot, 'project');
    userConfigPath = path.join(tempRoot, 'opencode-config', 'config.json');
    sidecarPath = path.join(path.dirname(userConfigPath), '.devryan', 'config.json');
    await fs.mkdir(path.dirname(userConfigPath), { recursive: true });
  });

  afterEach(async () => {
    if (tempRoot) {
      await fs.rm(tempRoot, { recursive: true, force: true });
    }
    tempRoot = undefined;
  });

  it('normalizes backup model payloads to provider/model plus variant', () => {
    expect(normalizeAgentBackupModel({ model: 'openai/gpt-5.5', variant: 'high' })).toEqual({ model: 'openai/gpt-5.5', variant: 'high' });
    expect(normalizeAgentBackupModel({ model: 'openai/gpt-5.5' })).toEqual({ model: 'openai/gpt-5.5', variant: null });
    expect(normalizeAgentBackupModel({ model: ' openai/gpt-5.5 ', variant: '  ' })).toEqual({ model: 'openai/gpt-5.5', variant: null });
    expect(normalizeAgentBackupModel({ model: { providerID: 'openai', modelID: 'gpt-5.5' }, variant: null })).toEqual({ model: 'openai/gpt-5.5', variant: null });
    expect(normalizeAgentBackupModel({ providerId: 'anthropic', modelId: 'claude-sonnet-4-6', variant: 'max' })).toEqual({ model: 'anthropic/claude-sonnet-4-6', variant: 'max' });

    expect(() => normalizeAgentBackupModel(undefined)).toThrow(/must be an object/);
    expect(() => normalizeAgentBackupModel('openai/gpt-5.5')).toThrow(/must be an object/);
    expect(() => normalizeAgentBackupModel({})).toThrow(/provider\/model/);
    expect(() => normalizeAgentBackupModel({ model: '' })).toThrow(/provider\/model/);
    expect(() => normalizeAgentBackupModel({ model: 'gpt-5.5' })).toThrow(/provider\/model/);
    expect(() => normalizeAgentBackupModel({ model: 'openai/gpt-5.5', variant: 7 })).toThrow(/variant must be a string or null/);
    expect(() => normalizeAgentBackupModel({ model: 'openai/gpt-5.5', councillors: [] })).toThrow(/Only model and variant/);
  });

  it('resolves Explorer backup execution independently from its primary', async () => {
    await writeProjectAgent(projectDirectory, 'explorer', ['mode: subagent', 'model: openai/primary-model']);
    writeAgentBackupModel('explorer', { model: 'opencode/backup-model', variant: 'fast' }, projectDirectory, { userConfigPath });
    expect(resolveLocalAgentBackupExecution({ directory: projectDirectory, agent: 'Explorer', options: { userConfigPath } }))
      .toEqual({ providerId: 'opencode', modelId: 'backup-model', variant: 'fast' });
    expect(getAgentConfig('explorer', projectDirectory, { userConfigPath }).config.model)
      .toEqual({ providerID: 'openai', modelID: 'primary-model' });
  });

  it('round-trips a backup model through the sidecar without touching the primary model', async () => {
    await writeProjectAgent(projectDirectory, 'builder', [
      'mode: primary',
      'model: anthropic/claude-sonnet-4-5',
      'variant: low',
    ]);

    expect(listConfigAgents(projectDirectory, { userConfigPath }).find((agent) => agent.name === 'builder')?.backupModel).toBeNull();
    expect(getAgentConfig('builder', projectDirectory, { userConfigPath }).config.backupModel).toBeNull();

    const saved = writeAgentBackupModel(
      'builder',
      { model: 'openai/gpt-5.5', variant: 'high' },
      projectDirectory,
      { userConfigPath },
    );
    expect(saved).toEqual({ model: 'openai/gpt-5.5', variant: 'high' });

    const sidecar = JSON.parse(await fs.readFile(sidecarPath, 'utf8'));
    expect(sidecar.agentBackupModels).toEqual({ builder: { model: 'openai/gpt-5.5', variant: 'high' } });
    const opencodeConfig = await readJsonc(userConfigPath);
    expect(opencodeConfig).not.toHaveProperty('openchamber');
    expect(opencodeConfig).not.toHaveProperty('agentBackupModels');

    expect(listAgentBackupModels({ userConfigPath })).toEqual({ builder: { model: 'openai/gpt-5.5', variant: 'high' } });

    const config = getAgentConfig('builder', projectDirectory, { userConfigPath }).config;
    expect(config.model).toEqual({ providerID: 'anthropic', modelID: 'claude-sonnet-4-5' });
    expect(config.variant).toBe('low');
    expect(config.overrides).toEqual({ model: false, variant: false, councillors: false });
    expect(config.backupModel).toEqual({ providerID: 'openai', modelID: 'gpt-5.5', variant: 'high' });

    const listed = listConfigAgents(projectDirectory, { userConfigPath }).find((agent) => agent.name === 'builder');
    expect(listed?.backupModel).toEqual({ providerID: 'openai', modelID: 'gpt-5.5', variant: 'high' });
    expect(listed?.model).toEqual({ providerID: 'anthropic', modelID: 'claude-sonnet-4-5' });

    expect(resolveLocalAgentBackupExecution({ directory: projectDirectory, agent: 'Builder', options: { userConfigPath } }))
      .toEqual({ providerId: 'openai', modelId: 'gpt-5.5', variant: 'high' });
    expect(resolveLocalAgentBackupExecution({ directory: projectDirectory, agent: 'missing', options: { userConfigPath } })).toBeNull();

    expect(deleteAgentBackupModel('builder', { userConfigPath })).toBe(true);
    expect(deleteAgentBackupModel('builder', { userConfigPath })).toBe(false);
    expect(getAgentConfig('builder', projectDirectory, { userConfigPath }).config.backupModel).toBeNull();
    expect(resolveLocalAgentBackupExecution({ directory: projectDirectory, agent: 'builder', options: { userConfigPath } })).toBeNull();
    expect(JSON.parse(await fs.readFile(sidecarPath, 'utf8')).agentBackupModels).toEqual({});
  });

  it('keeps backup models separate from agent overrides in the sidecar', async () => {
    await writeProjectAgent(projectDirectory, 'builder', [
      'mode: primary',
      'model: anthropic/claude-sonnet-4-5',
    ]);

    writeAgentModelOverride('builder', { model: 'openai/gpt-5.5', variant: 'medium' }, projectDirectory, { userConfigPath });
    writeAgentBackupModel('builder', { model: 'anthropic/claude-sonnet-4-6', variant: null }, projectDirectory, { userConfigPath });

    // The primary routes to the agent orchestration config; the backup stays in the sidecar.
    const slimConfigPath = path.join(path.dirname(userConfigPath), 'devryan-agents.jsonc');
    expect((await readJsonc(slimConfigPath)).agents.builder).toEqual({ model: 'openai/gpt-5.5', variant: 'medium' });
    const sidecar = JSON.parse(await fs.readFile(sidecarPath, 'utf8'));
    expect(sidecar.agentOverrides?.builder).toBeUndefined();
    expect(sidecar.agentBackupModels.builder).toEqual({ model: 'anthropic/claude-sonnet-4-6', variant: null });

    const config = getAgentConfig('builder', projectDirectory, { userConfigPath }).config;
    expect(config.model).toEqual({ providerID: 'openai', modelID: 'gpt-5.5' });
    expect(config.variant).toBe('medium');
    expect(config.backupModel).toEqual({ providerID: 'anthropic', modelID: 'claude-sonnet-4-6', variant: null });

    expect(deleteAgentBackupModel('builder', { userConfigPath })).toBe(true);
    expect((await readJsonc(slimConfigPath)).agents.builder).toEqual({ model: 'openai/gpt-5.5', variant: 'medium' });
  });

  it('rejects a backup model equal to the effective primary model and unknown agents', async () => {
    await writeProjectAgent(projectDirectory, 'builder', [
      'mode: primary',
      'model: anthropic/claude-sonnet-4-5',
    ]);

    expect(() => writeAgentBackupModel('builder', { model: 'anthropic/claude-sonnet-4-5', variant: 'high' }, projectDirectory, { userConfigPath }))
      .toThrow(/must differ from the primary model/);

    writeAgentModelOverride('builder', { model: 'openai/gpt-5.5' }, projectDirectory, { userConfigPath });
    expect(() => writeAgentBackupModel('builder', { model: 'openai/gpt-5.5' }, projectDirectory, { userConfigPath }))
      .toThrow(/must differ from the primary model/);
    expect(writeAgentBackupModel('builder', { model: 'anthropic/claude-sonnet-4-5' }, projectDirectory, { userConfigPath }))
      .toEqual({ model: 'anthropic/claude-sonnet-4-5', variant: null });

    expect(() => writeAgentBackupModel('ghost', { model: 'openai/gpt-5.5' }, projectDirectory, { userConfigPath }))
      .toThrow(/not found/);
    expect(() => writeAgentBackupModel('builder', { model: 'nope' }, projectDirectory, { userConfigPath }))
      .toThrow(/provider\/model/);
    await expect(fs.readFile(sidecarPath, 'utf8')).resolves.not.toContain('ghost');
  });

  it('ignores malformed sidecar entries instead of hiding agents', async () => {
    await writeProjectAgent(projectDirectory, 'builder', ['mode: primary', 'model: anthropic/claude-sonnet-4-5']);
    await writeJson(sidecarPath, {
      agentBackupModels: {
        builder: { model: 'not-a-ref' },
        other: 'garbage',
      },
    });

    expect(listAgentBackupModels({ userConfigPath })).toEqual({});
    const listed = listConfigAgents(projectDirectory, { userConfigPath }).find((agent) => agent.name === 'builder');
    expect(listed).toBeTruthy();
    expect(listed.backupModel).toBeNull();
  });

  it('stores Slim-managed agent backup models in the DevRyan sidecar, never in Slim config', async () => {
    const slimConfigDirectory = path.dirname(userConfigPath);
    const slimConfigPath = path.join(slimConfigDirectory, 'devryan-agents.json');
    await writeJson(userConfigPath, {
    });
    await writeJson(slimConfigPath, {
      preset: 'openai',
      presets: {
        openai: {
          orchestrator: { model: 'openai/gpt-5.5', variant: 'medium', skills: ['*'], mcps: ['*'] },
        },
      },
      agents: {
        orchestrator: { skills: ['*'], mcps: ['*'] },
      },
    });
    const options = { userConfigPath, slimConfigDirectory };

    expect(() => writeAgentBackupModel('orchestrator', { model: 'openai/gpt-5.5' }, projectDirectory, options))
      .toThrow(/must differ from the primary model/);

    writeAgentBackupModel('orchestrator', { model: 'anthropic/claude-sonnet-4-6', variant: 'high' }, projectDirectory, options);

    const slimConfig = await readJsonc(slimConfigPath);
    expect(slimConfig.agents.orchestrator).toEqual({ skills: ['*'], mcps: ['*'] });
    expect(JSON.stringify(slimConfig)).not.toContain('claude-sonnet-4-6');
    expect(JSON.parse(await fs.readFile(sidecarPath, 'utf8')).agentBackupModels).toEqual({
      orchestrator: { model: 'anthropic/claude-sonnet-4-6', variant: 'high' },
    });

    const config = getAgentConfig('orchestrator', projectDirectory, options).config;
    expect(config.model).toEqual({ providerID: 'openai', modelID: 'gpt-5.5' });
    expect(config.backupModel).toEqual({ providerID: 'anthropic', modelID: 'claude-sonnet-4-6', variant: 'high' });
    const listed = listConfigAgents(projectDirectory, options).find((agent) => agent.name === 'orchestrator');
    expect(listed?.backupModel).toEqual({ providerID: 'anthropic', modelID: 'claude-sonnet-4-6', variant: 'high' });
    expect(resolveLocalAgentBackupExecution({ directory: projectDirectory, agent: 'orchestrator', options }))
      .toEqual({ providerId: 'anthropic', modelId: 'claude-sonnet-4-6', variant: 'high' });

    expect(deleteAgentBackupModel('orchestrator', options)).toBe(true);
    expect(getAgentConfig('orchestrator', projectDirectory, options).config.backupModel).toBeNull();
  });
});

describe('shadowed sidecar agent overrides', () => {
  let tempRoot;
  let projectDirectory;
  let userConfigPath;
  let slimConfigDirectory;
  let sidecarPath;
  let plugins;
  let options;

  const writeSidecarOverrides = (agentOverrides) => writeJson(sidecarPath, { agentOverrides });
  const writeSlimConfig = (config) => writeJson(path.join(slimConfigDirectory, 'devryan-agents.json'), config);
  const writeProjectSlimConfig = (config) => writeJson(path.join(projectDirectory, '.opencode', 'devryan-agents.json'), config);

  // Every shadowed entry must describe what the managed runtime actually runs.
  const expectMirrorsRuntime = (shadowed) => {
    const runtime = listManagedRuntimeAgentModelOverrides(projectDirectory, options);
    for (const [agentName, entry] of Object.entries(shadowed)) {
      expect(runtime[agentName].variant).toBe(entry.effective.variant);
      if (runtime[agentName].model) {
        expect(runtime[agentName].model).toBe(entry.effective.model);
      }
    }
  };

  beforeEach(async () => {
    tempRoot = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-agent-shadowed-overrides-')));
    projectDirectory = path.join(tempRoot, 'project');
    userConfigPath = path.join(tempRoot, 'opencode-config', 'config.json');
    slimConfigDirectory = path.dirname(userConfigPath);
    sidecarPath = path.join(slimConfigDirectory, '.devryan', 'config.json');
    await fs.mkdir(projectDirectory, { recursive: true });
    plugins = [];
    // OpenCode config reads are injected so no test reads the real config.
    options = {
      userConfigPath,
      slimConfigDirectory,
      readOpenCodeConfig: () => ({ plugin: plugins }),
      env: {},
    };
  });

  afterEach(async () => {
    if (tempRoot) {
      await fs.rm(tempRoot, { recursive: true, force: true });
    }
    tempRoot = undefined;
  });

  it('shows the model that actually runs when a Slim entry sets only a variant', async () => {
    await writeSidecarOverrides({ oracle: { model: 'test/sidecar-model', variant: 'low' }, fixer: { model: 'openai/gpt-5.5' } });
    await writeSlimConfig({ agents: { oracle: { variant: 'high' }, fixer: { model: 'xai/grok-4.6', variant: 'high' } } });

    const runtime = listManagedRuntimeAgentModelOverrides(projectDirectory, options);
    const agents = Object.fromEntries(listConfigAgents(projectDirectory, options).map((agent) => [agent.name, agent]));
    const shown = (agent) => (typeof agent.model === 'string' ? agent.model : `${agent.model?.providerID}/${agent.model?.modelID}`);

    // No Slim model: the saved sidecar model runs, and Settings shows it.
    expect(runtime.oracle).toMatchObject({ model: 'test/sidecar-model', variant: 'high' });
    expect(shown(agents.oracle)).toBe('test/sidecar-model');
    expect(agents.oracle.variant).toBe('high');
    // A Slim model wins at runtime and in Settings.
    expect(runtime.fixer.model).toBe('xai/grok-4.6');
    expect(shown(agents.fixer)).toBe('xai/grok-4.6');
  });

  it('reports sidecar model and variant shadowed by a Slim root override without touching config', async () => {
    await writeSidecarOverrides({ fixer: { model: 'openai/gpt-5.5', variant: 'medium' } });
    await writeSlimConfig({ agents: { fixer: { model: 'xai/grok-4.6', variant: 'high' } } });
    const sidecarBefore = await fs.readFile(sidecarPath, 'utf8');

    const shadowed = listShadowedAgentModelOverrides(projectDirectory, options);

    expect(shadowed).toEqual({
      fixer: {
        fields: {
          model: { saved: 'openai/gpt-5.5', effective: 'xai/grok-4.6', shadowedBy: 'slim-root' },
          variant: { saved: 'medium', effective: 'high', shadowedBy: 'slim-root' },
        },
        effective: { model: 'xai/grok-4.6', variant: 'high' },
        presetName: null,
      },
    });
    expectMirrorsRuntime(shadowed);
    expect(await fs.readFile(sidecarPath, 'utf8')).toBe(sidecarBefore);
    // The Settings read model already shows the effective Slim value, not the sidecar.
    expect(listConfigAgents(projectDirectory, options).find((agent) => agent.name === 'fixer')).toMatchObject({
      model: { providerID: 'xai', modelID: 'grok-4.6' },
      variant: 'high',
    });
  });

  it('attributes preset-only values to the preset and splits root variant from preset model', async () => {
    await writeSidecarOverrides({
      fixer: { model: 'openai/gpt-5.5', variant: 'medium' },
      oracle: { model: 'openai/gpt-5.5', variant: 'medium' },
    });
    await writeSlimConfig({
      preset: 'team',
      presets: {
        team: {
          fixer: { model: 'xai/grok-4.6', variant: 'low', skills: [] },
          oracle: { model: 'xai/grok-4.6', variant: 'low' },
        },
      },
      agents: { oracle: { variant: 'xhigh' } },
    });

    const shadowed = listShadowedAgentModelOverrides(projectDirectory, options);

    expect(shadowed.fixer).toEqual({
      fields: {
        model: { saved: 'openai/gpt-5.5', effective: 'xai/grok-4.6', shadowedBy: 'slim-preset' },
        variant: { saved: 'medium', effective: 'low', shadowedBy: 'slim-preset' },
      },
      effective: { model: 'xai/grok-4.6', variant: 'low' },
      presetName: 'team',
    });
    expect(shadowed.oracle.fields).toEqual({
      model: { saved: 'openai/gpt-5.5', effective: 'xai/grok-4.6', shadowedBy: 'slim-preset' },
      variant: { saved: 'medium', effective: 'xhigh', shadowedBy: 'slim-root' },
    });
    expectMirrorsRuntime(shadowed);
  });

  it('keeps the sidecar model in effect when the Slim entry supplies no model', async () => {
    await writeSidecarOverrides({
      oracle: { model: 'test/sidecar-model', variant: 'medium' },
      explorer: { variant: 'low' },
      fixer: { variant: 'medium' },
    });
    await writeSlimConfig({
      preset: 'team',
      presets: { team: { fixer: { model: 'xai/grok-4.6' } } },
      agents: {
        oracle: { variant: 'high' },
        explorer: { skills: ['*'] },
      },
    });

    const shadowed = listShadowedAgentModelOverrides(projectDirectory, options);

    expect(shadowed.oracle).toEqual({
      fields: {
        variant: { saved: 'medium', effective: 'high', shadowedBy: 'slim-root' },
      },
      effective: { model: 'test/sidecar-model', variant: 'high' },
      presetName: 'team',
    });
    // A bare Slim entry still replaces the variant, falling back to the packaged model.
    expect(shadowed.explorer.fields).toEqual({
      variant: { saved: 'low', effective: null, shadowedBy: 'slim-root' },
    });
    expect(shadowed.explorer.effective.variant).toBeNull();
    expect(typeof shadowed.explorer.effective.model).toBe('string');
    // A preset entry without a variant clears the saved variant.
    expect(shadowed.fixer).toEqual({
      fields: {
        variant: { saved: 'medium', effective: null, shadowedBy: 'slim-preset' },
      },
      effective: { model: 'xai/grok-4.6', variant: null },
      presetName: 'team',
    });
    expectMirrorsRuntime(shadowed);
  });

  it('honors project-level Slim config over user Slim config', async () => {
    await writeSidecarOverrides({ fixer: { model: 'openai/gpt-5.5', variant: 'medium' } });
    await writeSlimConfig({ agents: { fixer: { model: 'anthropic/claude-sonnet-4-6', variant: 'low' } } });
    await writeProjectSlimConfig({ agents: { fixer: { model: 'xai/grok-4.6', variant: 'high' } } });

    const shadowed = listShadowedAgentModelOverrides(projectDirectory, options);

    expect(shadowed.fixer.fields).toEqual({
      model: { saved: 'openai/gpt-5.5', effective: 'xai/grok-4.6', shadowedBy: 'slim-root' },
      variant: { saved: 'medium', effective: 'high', shadowedBy: 'slim-root' },
    });
    expectMirrorsRuntime(shadowed);
  });

  it('never shadows councillors and skips agents Slim does not layer', async () => {
    await writeSidecarOverrides({
      council: { model: 'openai/gpt-5.5', councillors: [{ model: 'openai/gpt-5.5' }, { model: 'xai/grok-4.6', variant: 'high' }] },
      librarian: { councillors: [{ model: 'openai/gpt-5.5' }] },
      builder: { model: 'openai/gpt-5.5', variant: 'medium' },
      'slim-only': { model: 'openai/gpt-5.5', variant: 'medium' },
    });
    await writeSlimConfig({
      agents: {
        council: { model: 'xai/grok-4.6', variant: 'high' },
        librarian: { model: 'xai/grok-4.6' },
        'slim-only': { model: 'xai/grok-4.6', variant: 'high' },
      },
    });

    const shadowed = listShadowedAgentModelOverrides(projectDirectory, options);

    expect(Object.keys(shadowed)).toEqual(['council']);
    expect(shadowed.council.fields).toEqual({
      model: { saved: 'openai/gpt-5.5', effective: 'xai/grok-4.6', shadowedBy: 'slim-root' },
    });
    expect(listManagedRuntimeAgentModelOverrides(projectDirectory, options).council.councillors).toHaveLength(2);
    expectMirrorsRuntime(shadowed);
  });

  {
    it('preserves saved Council members through the native snapshot without replacing the coordinator', async () => {
      plugins=[];
      const councillors=[{model:'openai/gpt-5.5',variant:'xhigh'},
        {model:'cursor-acp/composer-2.5',variant:'high'},
        {model:'opencode/claude-opus-4-5',variant:null},
        {model:'opencode/deepseek-v4-flash',variant:'max'}];
      await writeProjectAgent(projectDirectory,'council',['mode: all','model: openai/gpt-5.5','variant: medium']);
      const stale=[{model:'openai/gpt-5.5',variant:'medium'},{model:'opencode/claude-opus-4-5'},{model:'opencode/deepseek-v4-flash'}];
      await writeJson(path.join(projectDirectory,'.opencode/agents/council.models.json'),{version:1,councillors:stale});
      await writeSlimInstalledAgent(slimConfigDirectory,'council',['mode: all','model: openai/gpt-5.5','variant: medium']);
      await writeJson(path.join(slimConfigDirectory,'agents/council.models.json'),{version:1,councillors:stale});
      await writeSidecarOverrides({council:{model:'ignored/sidecar-coordinator',variant:'low',councillors}});
      await writeSlimConfig({preset:'openai',presets:{openai:{council:{model:'ignored/preset-coordinator',variant:'low'}}},
        agents:{council:{model:'openai/gpt-5.6-sol',variant:'medium'}}});
      const read=()=>getAgentConfig('council',projectDirectory,options).config;
      const config=read(),listed=listConfigAgents(projectDirectory,options).find(agent=>agent.name==='council');
      for(const agent of [config,listed]){
        expect(agent.councillors).toEqual(councillors);
        expect(agent.modelRefs).toEqual(councillors.map(entry=>entry.model));
        expect(agent.model).toEqual({providerID:'openai',modelID:'gpt-5.6-sol'});
        expect(agent.variant).toBe('medium');
        expect(agent.overrides.councillors).toBe(true);
      }
      const manifest={schema:1,plugins:[{id:'devryan.slim',legacySpecs:[]}]};
      const launch={opencodeConfigDirectory:slimConfigDirectory,global:{home:tempRoot},
        reviewedPluginManifestPath:path.join(tempRoot,'reviewed-plugins.json'),reviewedNativeConfigPath:path.join(tempRoot,'reviewed-native.json')};
      await writeJson(launch.reviewedPluginManifestPath,manifest);
      await writeJson(launch.reviewedNativeConfigPath,{schema:1,locations:[{directory:projectDirectory}],catalogRequirements:{}});
      const resolver=createNativeConfigurationSnapshotResolver({opencodeVersion:TARGET_OPENCODE_VERSION,loadLocation:async()=>({legacy:{plugin:[]},agents:{council:read()},commands:{},skills:[],
        slim:{activePreset:'openai',mergedConfig:{agents:{council:{model:'openai/gpt-5.6-sol',variant:'medium'}}}},parseMarkdown:()=>({body:'',frontmatter:{}})}),
        resolveSlimAgents:input=>({agents:input.hostConfiguration.agent})});
      const snapshot=await resolver({binding:{descriptor:{generation:2,launch,projectMap:[{targetDirectory:projectDirectory}]}},revision:1,
        expectedRegistrationDigest:createHash('sha256').update(await fs.readFile(launch.reviewedPluginManifestPath)).digest('hex')});
      const location=snapshot.locations[0];
      expect(location.compatibility.agents.council.councillors).toEqual(councillors);
      expect(location.configuration.agents.council.model).toEqual({providerID:'openai',model:'gpt-5.6-sol',variant:'medium'});
      expect(location.requiredCatalogs.models).toEqual([{providerID:'openai',id:'gpt-5.6-sol',variant:'medium'},
        ...councillors.map(entry=>{const split=entry.model.indexOf('/');return {providerID:entry.model.slice(0,split),id:entry.model.slice(split+1),variant:entry.variant??'default'};})]);
      await writeSidecarOverrides({});
      expect(read().councillors).toEqual(stale);
      await writeSidecarOverrides({council:{councillors:[]}});
      expect(read().councillors).toEqual([]);
    });
  }
});
