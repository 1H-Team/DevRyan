import fs from 'node:fs/promises';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { captureReviewedSkill, reviewedSkillAliases } from './reviewed-skills.js';
import {translateNativeSkillPermissions} from './native-skill-permissions.js';
import { nativeModelSelection, translateNativeConfiguration } from './native-configuration-data.js';
import { captureSourceStamp, projectSourceRoots, sharedSourceRoots } from './configuration-source-stamps.js';
import { captureNativeTextSettings, verifyNativeTextSettings } from './native-text-settings.js';
import {configuredNativeSkillDirectories,discoverConfiguredNativeSkills} from './native-configured-skills.js';
import { isRetiredDevRyanPluginSpec } from '../managed-plugins.js';
import { buildRuntimeHelperAgents } from '../runtime-helper-agents.js';
import { NATIVE_CORE_REGISTRATION_IDS } from './native-core-registrations.js';
import { NATIVE_PROCESS_LIMITS, nativeBootBytes } from './native-process-protocol.js';
import { createSharedConfiguration, hasNativeSharedConfiguration } from './native-shared-configuration.js';

const hash = value => createHash('sha256').update(value).digest('hex');
const fail = code => Object.assign(new Error(code), { code, status: 503 });
const within = (root, file) => { const relative = path.relative(root, file); return relative === '' || relative !== '..' && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative); };
const freeze = (value, seen = new Set()) => { if (value && typeof value === 'object' && !seen.has(value)) { seen.add(value); Object.values(value).forEach(item => freeze(item, seen)); Object.freeze(value); } return value; };
// What a boot message carries besides the projects: the base configuration, plugins, host operations and model lists.
const BOOT_RESERVE_BYTES = 256 * 1024;
const pluginSpec = value => typeof value === 'string' ? value : Array.isArray(value) && typeof value[0] === 'string' ? value[0] : undefined;

/** Effective routes retain every source even when several roles share a tuple. */
export function nativeCatalogSelections(configuration, compatibility, explicit = []) {
  const selections = [];
  const add = (source, selection, variant, hasVariant = false) => {
    if (selection === undefined) return;
    const normalized = nativeModelSelection(selection, variant, hasVariant);
    selections.push({ source, providerID: normalized.providerID, modelID: normalized.model,
      variant: normalized.variant === 'default' ? null : normalized.variant ?? null });
  };
  const translated = (source, selection) => {
    if (selection !== undefined) add(source, selection, selection.variant, Object.hasOwn(selection, 'variant'));
  };
  explicit.forEach((ref, index) => add({ kind: 'requirement', index }, { providerID: ref.providerID, model: ref.id }, ref.variant, Object.hasOwn(ref, 'variant')));
  translated({ kind: 'model' }, configuration.model);
  for (const [name, agent] of Object.entries(configuration.agents ?? {})) if (agent.disabled !== true) {
    translated({ kind: 'agent', id: name }, agent.model ?? configuration.model);
    const backup = compatibility.agents?.[name]?.backupModel;
    if (backup !== undefined && backup !== null) add({ kind: 'backup', id: name }, backup, backup.variant, Object.hasOwn(backup, 'variant'));
  }
  for (const [name, command] of Object.entries(configuration.commands ?? {})) translated({ kind: 'command', id: name }, command.model
    ?? configuration.agents?.[command.agent ?? configuration.default_agent]?.model ?? configuration.model);
  const council = compatibility.agents?.council;
  if (configuration.agents?.council?.disabled !== true) {
    (council?.councillors ?? []).forEach((entry, index) => add({ kind: 'councillor', id: 'council', index }, entry.model, entry.variant, Object.hasOwn(entry, 'variant')));
  }
  const runtime = compatibility.slim?.nativeRuntime;
  for (const [agent, chain] of Object.entries(runtime?.runtimeChains ?? {})) {
    if (!Array.isArray(chain)) throw fail('native_catalog_routes_invalid');
    const array = runtime.modelArrays?.[agent] ?? [];
    chain.forEach((route, index) => {
      const entries = array.filter(entry => entry.id === route);
      if (entries.length) for (const entry of entries) add({ kind: 'slim-route', id: agent, index }, entry.id, entry.variant, Object.hasOwn(entry, 'variant'));
      else add({ kind: 'slim-route', id: agent, index }, route);
      // The fallback owner intentionally selects the same model's provider default.
      if (runtime.fallback?.enabled !== false) add({ kind: 'slim-fallback', id: agent, index }, route);
    });
  }
  return selections;
}

/** Legacy capability inventory remains deduplicated; availability keeps source rows. */
export function nativeCatalogModels(configuration, compatibility, explicit = []) {
  return [...new Map(nativeCatalogSelections(configuration, compatibility, explicit).map(selection => {
    const ref = { providerID: selection.providerID, id: selection.modelID, variant: selection.variant ?? 'default' };
    return [JSON.stringify(ref), ref];
  })).values()];
}

async function loadCurrentLocation({ directory, launch }) {
  const shared = await import('../shared.js'), agentModule = await import('../agents.js'), skillModule = await import('../skills.js'), slimModule = await import('../slim-config.js');
  if (shared.OPENCODE_CONFIG_DIR !== launch.opencodeConfigDirectory) throw fail('native_configuration_binding_mismatch');
  const layers = shared.readConfigLayers(directory);
  // The UI parser tolerates malformed layers. A native snapshot must refuse
  // them rather than replace the user's saved route with a default.
  for (const file of Object.values(layers.paths).filter(Boolean)) {
    if (!within(launch.opencodeConfigDirectory, file) && !within(directory, file)) throw fail('native_configuration_source_unreviewed');
    shared.readConfigFile(file);
  }
  const options = { userConfigPath: layers.paths.userPath, slimConfigDirectory: launch.opencodeConfigDirectory };
  const agents = Object.fromEntries(agentModule.listConfigAgents(directory, options).map(agent => [agent.name, agentModule.getAgentConfig(agent.name, directory, options).config]));
  const commands = { ...(layers.mergedConfig.command ?? {}) };
  for (const folder of [path.join(launch.opencodeConfigDirectory, 'command'), path.join(launch.opencodeConfigDirectory, 'commands'),
    path.join(directory, '.opencode', 'command'), path.join(directory, '.opencode', 'commands')]) {
    async function walk(current) {
      let entries; try { entries = await fs.readdir(current, { withFileTypes: true }); } catch (error) { if (error.code === 'ENOENT') return; throw error; }
      for (const entry of entries.sort((a, b) => a.name.localeCompare(b.name))) {
        const file = path.join(current, entry.name);
        if (entry.isSymbolicLink()) throw fail('native_command_source_unreviewed');
        if (entry.isDirectory()) await walk(file);
        else if (entry.isFile() && entry.name.endsWith('.md')) { const parsed = shared.parseMdFile(file); commands[path.relative(folder, file).slice(0, -3).split(path.sep).join('/')] = { ...parsed.frontmatter, template: parsed.body }; }
      }
    }
    await walk(folder);
  }
  return { legacy: layers.mergedConfig, agents, commands, skills: skillModule.discoverSkills(directory),
    slim: slimModule.resolveSlimConfig(directory, options), parseMarkdown: shared.parseMdFile };
}

/** Constructor-only loader seam permits deterministic fixtures; production uses the existing settings owners.
 * `opencodeVersion` and `compiledContracts` come from the verified manifest of the selected runtime, never from the host pin.
 * A project that does not fit the boot message of that runtime is named in `leftOut` instead of stopping the start of all others. */
export function createNativeConfigurationSnapshotResolver({ loadLocation = loadCurrentLocation, resolveSlimAgents, getRuntimeLocations, opencodeVersion, compiledContracts } = {}) {
  const sharedForm = hasNativeSharedConfiguration({ compiledContracts });
  const capacity = nativeBootBytes({ compiledContracts }) - BOOT_RESERVE_BYTES;
  return async function resolveNativeConfigurationSnapshot({ binding, revision, expectedRegistrationDigest }) {
    const descriptor = binding?.descriptor, launch = descriptor?.launch;
    if (descriptor?.generation !== 2 || !Number.isSafeInteger(revision) || revision < 1 || !/^[a-f0-9]{64}$/.test(expectedRegistrationDigest)) throw fail('native_snapshot_identity_invalid');
    const registrationBytes = await fs.readFile(launch.reviewedPluginManifestPath);
    if (registrationBytes.length > 4 * 1024 * 1024 || hash(registrationBytes) !== expectedRegistrationDigest) throw fail('native_registration_revision_mismatch');
    const policyBytes = await fs.readFile(launch.reviewedNativeConfigPath);
    if (policyBytes.length > 4 * 1024 * 1024) throw fail('native_snapshot_policy_invalid');
    const registrations = JSON.parse(registrationBytes.toString('utf8')), policy = JSON.parse(policyBytes.toString('utf8'));
    if (registrations.schema !== 1 || !Array.isArray(registrations.plugins) || policy.schema !== 1 || !Array.isArray(policy.locations)) throw fail('native_snapshot_policy_invalid');
    const explicitAgents = policy.catalogRequirements?.agents;
    if (!policy.catalogRequirements || typeof policy.catalogRequirements !== 'object' || Array.isArray(policy.catalogRequirements)
      || explicitAgents !== undefined && (!Array.isArray(explicitAgents) || explicitAgents.some(id => typeof id !== 'string' || !id))) throw fail('native_snapshot_policy_invalid');
    const requiredAgents = explicitAgents ?? [];
    const runtimeLocations=typeof getRuntimeLocations==='function'?await getRuntimeLocations({ordered:true}):policy.locations;
    if(!Array.isArray(runtimeLocations)||!runtimeLocations.length)throw fail('native_snapshot_location_unreviewed');
    // Use changes the order while this reads; only another set of locations starts over.
    const locationSet = rows => JSON.stringify([...rows].sort((a, b) => a.directory < b.directory ? -1 : 1));
    for (let attempt = 0; attempt < 3; attempt++) {
    // Each root set once, however many projects read it; taken before its files are.
    const stamps = new Map();
    const stampSources = async roots => { const key = JSON.stringify(roots); if (!stamps.has(key)) stamps.set(key, { roots, stamp: await captureSourceStamp(roots) }); };
    await stampSources(sharedSourceRoots({ launch, skillSources: policy.skillSources }));
    const locations = [], written = [], leftOut = [], textReferences = [], sharedParts = sharedForm ? createSharedConfiguration() : undefined;
    let rowBytes = 0, plainBytes = 0;
    for (const location of runtimeLocations) {
      if (locations.length >= NATIVE_PROCESS_LIMITS.locations) { leftOut.push(location.directory); continue; }
      const directory = await fs.realpath(location.directory);
      if (directory !== location.directory || (typeof getRuntimeLocations!=='function'&&!descriptor.projectMap.some(value => value.targetDirectory === directory))
        || locations.some(value => value.directory === directory)) throw fail('native_snapshot_location_unreviewed');
      // Too many files in this project leave out this project. In the first one they are the settings to repair.
      const tooManyFiles = async roots => { try { await stampSources(roots); return false; }
        catch (error) { if (error.code !== 'native_configuration_sources_too_large' || !locations.length) throw error; return true; } };
      if (await tooManyFiles(projectSourceRoots(directory))) { leftOut.push(directory); continue; }
      const loaded = await loadLocation({ directory, launch });
      const additionalPaths = await configuredNativeSkillDirectories({settings:loaded.legacy.skills,directory,launch});
      if (additionalPaths.length && await tooManyFiles(additionalPaths)) { leftOut.push(directory); continue; }
      loaded.skills.push(...await discoverConfiguredNativeSkills({directories:additionalPaths,directory,parseMarkdown:loaded.parseMarkdown}));
      const specs = loaded.legacy.plugin ?? loaded.legacy.plugins ?? [];
      if (!Array.isArray(specs)) throw fail('native_plugin_settings_invalid');
      // Registrations DevRyan retired (for example the Superpowers adapter an
      // upgraded setup still lists) load nothing; they are ignored, not rejected.
      const activePlugins = specs.map(pluginSpec).filter(spec => !isRetiredDevRyanPluginSpec(spec));
      if (activePlugins.some(spec => !spec || !registrations.plugins.some(origin => origin.legacySpecs?.includes(spec)))) throw fail('native_plugin_registration_unreviewed');
      // Built-in agent orchestration is always active; it has no plugin spec to list.
      const activeRegistrationIDs=registrations.plugins.filter(origin=>NATIVE_CORE_REGISTRATION_IDS.includes(origin.id)||origin.legacySpecs?.some(spec=>activePlugins.includes(spec))).map(origin=>origin.id);
      if(activeRegistrationIDs.some(id=>typeof id!=='string')||new Set(activeRegistrationIDs).size!==activeRegistrationIDs.length)throw fail('native_registration_revision_mismatch');
      const allowedRoots = [directory, launch.opencodeConfigDirectory, launch.global.home];
      for (const source of policy.skillSources ?? []) {
        if (!activeRegistrationIDs.includes(source.pluginID)) continue;
        // Additional package data roots must be part of immutable reviewed
        // evidence. They do not become generic native read roots.
        allowedRoots.push(source.directory);
        if (Array.isArray(source.skills)) loaded.skills.push(...source.skills);
      }
      const skills = [];
      for (const skill of loaded.skills) {
        if (skills.length >= 256) throw fail('native_skill_catalog_too_large');
        const captured = await captureReviewedSkill({ directory, skill, allowedRoots, parseMarkdown: loaded.parseMarkdown });
        if (skills.some(value => value.id === captured.id)) continue;
        skills.push(captured);
      }
      const activeSlim=activeRegistrationIDs.includes('devryan.slim');
      if(activeSlim&&typeof resolveSlimAgents!=='function')throw fail('native_slim_configuration_owner_required');
      const textSettings = await captureNativeTextSettings({loaded,directory,launch,captureSlimPrompts:activeSlim});
      if(activeSlim){
        if(!loaded.slim?.mergedConfig||typeof loaded.slim.mergedConfig!=='object'||Array.isArray(loaded.slim.mergedConfig))throw fail('native_slim_snapshot_invalid');
        const resolved=await resolveSlimAgents({directory,configuration:structuredClone(loaded.slim.mergedConfig),hostConfiguration:{...structuredClone(loaded.legacy),agent:structuredClone(textSettings.agents)},prompts:textSettings.slimPrompts,localSkills:skills.map(value=>value.name),
          ...(typeof loaded.slim.activePreset==='string'?{activePreset:loaded.slim.activePreset}:{})});
        if(!resolved?.agents||typeof resolved.agents!=='object'||Array.isArray(resolved.agents)||resolved.defaultAgent!==undefined&&typeof resolved.defaultAgent!=='string')throw fail('native_slim_agents_invalid');
        textSettings.agents=structuredClone(resolved.agents);
        loaded.slim.nativeRuntime={runtimeChains:structuredClone(resolved.runtimeChains ?? {}),modelArrays:structuredClone(resolved.modelArrays ?? {}),fallback:structuredClone(resolved.fallback ?? {}),...resolved.backgroundJobs===undefined?{}:{backgroundJobs:structuredClone(resolved.backgroundJobs)}};
        if(resolved.defaultAgent!==undefined)loaded.legacy.default_agent=resolved.defaultAgent;
      }
      // Apply host helpers after Slim so user role resolution cannot restore competing titles or tools.
      Object.assign(textSettings.agents, buildRuntimeHelperAgents());
      const aliases = reviewedSkillAliases(skills);
      const mcp = loaded.legacy.mcp ?? {};
      const requiredMCPs = Object.entries(mcp).filter(([, value]) => value?.enabled !== false).map(([id]) => id);
      const configuration = translateNativeSkillPermissions(translateNativeConfiguration({...loaded,opencodeVersion,agents:textSettings.agents,commands:textSettings.commands}),directory,skills);
      const compatibility = { legacy: loaded.legacy, agents: activeSlim?textSettings.agents:{...loaded.agents,...buildRuntimeHelperAgents()}, commands: loaded.commands, slim: loaded.slim, mcp };
      const row = { directory, configuration, skills, aliases,
        instructions:textSettings.instructions,textReferences:textSettings.textReferences,
        activePlugins,activeRegistrationIDs, compatibility,
        requiredCatalogs: { ...structuredClone(policy.catalogRequirements),models:nativeCatalogModels(configuration,compatibility,policy.catalogRequirements.models),
          // The host admits the browser only when managed assets are available.
          // Its built-in activation must not make browser-disabled startups fail.
          // A runtime without the shared form answers the boot with one row for each of these and project, in
          // 64 KiB; the rows have no reader, so it is asked for none.
          selections:sharedForm?nativeCatalogSelections(configuration,compatibility,policy.catalogRequirements.models):[],
          plugins:activeRegistrationIDs.filter(id=>id!=='devryan.browser'||policy.catalogRequirements.plugins?.includes(id)),
          agents:[...new Set([...requiredAgents,...Object.entries(configuration.agents).filter(([,agent])=>agent.disabled!==true).map(([name])=>name)])],
          skills: skills.map(value => value.id), commands: Object.keys(loaded.commands), mcp: requiredMCPs } };
      const entry = sharedParts?.add(row), ownRowBytes = Buffer.byteLength(JSON.stringify(location)) + 1;
      const ownPlainBytes = entry ? 0 : Buffer.byteLength(JSON.stringify(row)) + 1;
      if (rowBytes + ownRowBytes + (sharedParts?.bytes() ?? plainBytes + ownPlainBytes) > capacity) {
        // Without the first project there is nothing to start with: the settings themselves are too large.
        if (!locations.length) throw fail('native_configuration_snapshot_too_large');
        entry?.undo(); leftOut.push(directory); continue;
      }
      rowBytes += ownRowBytes; plainBytes += ownPlainBytes;
      locations.push(entry ? entry.value : row); if (entry) written.push(entry.written);
      textReferences.push(row.textReferences);
    }
    if (!locations.length || locations.length + leftOut.length !== runtimeLocations.length) throw fail('native_snapshot_location_unreviewed');
    try { await Promise.all(textReferences.map(verifyNativeTextSettings)); }
    catch(error) { if(error.code==='native_configuration_sources_changed') continue; throw error; }
    if (typeof getRuntimeLocations==='function'&&locationSet(runtimeLocations)!==locationSet(await getRuntimeLocations()))continue;
    if ((await Promise.all([...stamps.values()].map(async ({ roots, stamp }) => stamp === await captureSourceStamp(roots).catch(error => { if (error.code === 'native_configuration_sources_too_large') return undefined; throw error; })))).some(same => !same)) continue;
    if (hash(await fs.readFile(launch.reviewedNativeConfigPath)) !== hash(policyBytes)) throw fail('native_configuration_policy_changed');
    if (hash(await fs.readFile(launch.reviewedPluginManifestPath)) !== expectedRegistrationDigest) throw fail('native_registration_revision_mismatch');
    const body = { schema: 1, revision, sourceStamp:hash(JSON.stringify([...stamps.values()].map(value=>value.stamp))), registrationManifestDigest: expectedRegistrationDigest, locations };
    if (!sharedParts) return freeze({ ...body, digest: hash(JSON.stringify(body)), leftOut });
    const wire = { ...body, schema: 2, shared: sharedParts.shared, locations: written }, digest = hash(JSON.stringify(wire));
    return freeze({ ...body, digest, leftOut, wire: { ...wire, digest } });
    }
    throw fail('native_configuration_sources_changed');
  };
}
