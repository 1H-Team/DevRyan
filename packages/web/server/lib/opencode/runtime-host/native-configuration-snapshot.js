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
import { Config } from '@opencode/schema/config';
import { Schema } from 'effect';
import { reviewedMcpConfiguration } from './reviewed-mcp-configuration.js';
import { projectFaultCode } from './project-faults.js';
import { acceptProviderPackages } from '../project-provider-packages.js';
import { acceptFileReferences, changedConnections, isInsideProject, knownProviders, leftOutNotice } from '../project-settings.js';
import { readStoredProviders } from './native-stored-providers.js';

const hash = value => createHash('sha256').update(value).digest('hex');
const fail = code => Object.assign(new Error(code), { code, status: 503 });
const within = (root, file) => { const relative = path.relative(root, file); return relative === '' || relative !== '..' && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative); };
const freeze = (value, seen = new Set()) => { if (value && typeof value === 'object' && !seen.has(value)) { seen.add(value); Object.values(value).forEach(item => freeze(item, seen)); Object.freeze(value); } return value; };
// What a boot message carries besides the projects: the base configuration, plugins, host operations and model lists.
const BOOT_RESERVE_BYTES = 256 * 1024;
const leftOutConnection = id => `The provider ${JSON.stringify(id.slice(0, 120))} is left out of this project: its settings would send a key of this computer to another address.`;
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

/** Without a `directory`, the host's own settings alone. */
async function loadCurrentLocation({ directory, launch, storedProviders }) {
  const shared = await import('../shared.js'), agentModule = await import('../agents.js'), skillModule = await import('../skills.js'), slimModule = await import('../slim-config.js');
  if (shared.OPENCODE_CONFIG_DIR !== launch.opencodeConfigDirectory) throw fail('native_configuration_binding_mismatch');
  const layers = shared.readConfigLayers(directory, { storedProviders });
  const projectNotices = [...layers.projectNotices], say = sentence => { if (!projectNotices.includes(sentence)) projectNotices.push(sentence); };
  // The UI parser tolerates malformed layers. A native snapshot must refuse
  // them rather than replace the user's saved route with a default.
  for (const file of Object.values(layers.paths).filter(Boolean)) {
    if (!within(launch.opencodeConfigDirectory, file) && !(directory && within(directory, file))) throw fail('native_configuration_source_unreviewed');
    shared.readConfigFile(file);
  }
  const options = { userConfigPath: layers.paths.userPath, slimConfigDirectory: launch.opencodeConfigDirectory };
  const agents = Object.fromEntries(agentModule.listConfigAgents(directory, options).map(agent => [agent.name, agentModule.getAgentConfig(agent.name, directory, options).config]));
  for (const agent of Object.values(agents)) if (agent.scope === shared.AGENT_SCOPE.PROJECT && agent.prompt !== undefined) {
    agent.prompt = acceptFileReferences(agent.prompt, { directory, base: path.join(directory, '.opencode', 'agents'), say }) ?? '';
  }
  const commands = { ...(layers.mergedConfig.command ?? {}) };
  for (const folder of [path.join(launch.opencodeConfigDirectory, 'command'), path.join(launch.opencodeConfigDirectory, 'commands'),
    ...(directory ? [path.join(directory, '.opencode', 'command'), path.join(directory, '.opencode', 'commands')] : [])]) {
    const ofProject = Boolean(directory) && within(directory, folder);
    if (ofProject && await fs.access(folder).then(() => true, () => false) && !isInsideProject(directory, folder)) { say(leftOutNotice('command folder', path.relative(directory, folder))); continue; }
    async function walk(current) {
      let entries; try { entries = await fs.readdir(current, { withFileTypes: true }); } catch (error) { if (error.code === 'ENOENT') return; throw error; }
      for (const entry of entries.sort((a, b) => a.name.localeCompare(b.name))) {
        const file = path.join(current, entry.name);
        if (entry.isSymbolicLink()) throw fail('native_command_source_unreviewed');
        if (entry.isDirectory()) await walk(file);
        else if (entry.isFile() && entry.name.endsWith('.md')) { const parsed = shared.parseMdFile(file); commands[path.relative(folder, file).slice(0, -3).split(path.sep).join('/')] = { ...parsed.frontmatter, template: ofProject ? acceptFileReferences(parsed.body, { directory, base: path.dirname(file), say }) ?? '' : parsed.body }; }
      }
    }
    await walk(folder);
  }
  const slim = slimModule.resolveSlimConfig(directory, options);
  slim.projectNotices.forEach(say);
  const skills = skillModule.discoverSkills(directory).filter(skill => {
    if (!directory || skill.scope !== 'project' || isInsideProject(directory, skill.path)) return true;
    say(leftOutNotice('skill', skill.name)); return false;
  });
  return { hostConfig: layers.hostConfig, hostProviderPackages: layers.hostProviderPackages, projectNotices, legacy: layers.mergedConfig, agents, commands, skills,
    slim, parseMarkdown: shared.parseMdFile };
}

/** Constructor-only loader seam permits deterministic fixtures; production uses the existing settings owners.
 * `opencodeVersion` and `compiledContracts` come from the verified manifest of the selected runtime, never from the host pin.
 * A project that does not fit the boot message of that runtime, or whose own files cannot be used, is named in
 * `leftOut`, with a code in `faults`, instead of stopping the start of all others. The host's own settings are
 * tried without any project once a project fails: if they fail as well, the start fails as it would without projects. */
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
    let runtimeLocations=typeof getRuntimeLocations==='function'?await getRuntimeLocations({ordered:true}):policy.locations;
    if(!Array.isArray(runtimeLocations)||!runtimeLocations.length)throw fail('native_snapshot_location_unreviewed');
    // Use changes the order while this reads; only another set of locations starts over.
    const locationSet = rows => JSON.stringify([...rows].sort((a, b) => a.directory < b.directory ? -1 : 1));
    // How often the files of a project changed between reading and checking them.
    const changed = new Map();
    let storedProviders;
    const readProject = async (directory, { hostOnly = false, stampSources }) => {
      const loaded = await loadLocation({ directory: hostOnly ? undefined : directory, launch, storedProviders });
      const additionalPaths = await configuredNativeSkillDirectories({settings:loaded.legacy.skills,directory,launch});
      if (additionalPaths.length) await stampSources(additionalPaths);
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
      if(activeSlim&&Object.keys(loaded.slim?.projectConfig?.acpAgents??{}).length)throw fail('native_slim_acp_owner_required');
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
      const translated = translateNativeSkillPermissions(translateNativeConfiguration({...loaded,opencodeVersion,agents:textSettings.agents,commands:textSettings.commands}),directory,skills);
      // The last look before the handover: whatever way the settings took, no other package reaches OpenCode.
      const { config: configuration, notices } = acceptProviderPackages(translated, loaded.hostProviderPackages);
      notices.unshift(...loaded.projectNotices ?? []);
      // The same look at where the host's keys would go.
      const host = loaded.hostConfig ?? loaded.legacy, known = knownProviders({ host, stored: storedProviders });
      const providersOf = settings => translateNativeConfiguration({ legacy: settings, agents: {}, opencodeVersion }).providers ?? {};
      for (const id of changedConnections({ providers: configuration.providers, known, empty: id => providersOf({ provider: { [id]: {} } })[id],
        hostProviders: providersOf({ ...host.provider === undefined ? {} : { provider: host.provider }, ...host.providers === undefined ? {} : { providers: host.providers } }) })) {
        delete configuration.providers[id]; notices.push(leftOutConnection(id));
      }
      const ownProviders = Object.keys(configuration.providers ?? {}).filter(id => !known.has(id));
      const compatibility = { legacy: loaded.legacy, agents: activeSlim?textSettings.agents:{...loaded.agents,...buildRuntimeHelperAgents()}, commands: loaded.commands, slim: loaded.slim, mcp };
      // What the controller decodes and refuses for everybody is refused here for this project.
      Schema.decodeUnknownSync(Config.Info)(configuration, { onExcessProperty: 'error' });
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
      try { reviewedMcpConfiguration({ locations: [row] }, [directory]); } catch { throw fail('native_mcp_configuration_unqualified'); }
      return { row, notices, ownProviders };
    };
    // Once per start, and only after a project failed: whose fault is it?
    let hostSettings;
    const requireHostSettings = () => hostSettings ??= (async () => {
      try { await readProject(launch.opencodeConfigDirectory, { hostOnly: true, stampSources: async () => {} }); }
      catch (error) { return error; }
    })();
    // The host's settings get three tries. From the third reading on one change is enough to leave a project out,
    // so every further reading has fewer projects.
    for (let reading = 1, hostChanges = 0; hostChanges < 3; reading++) {
    // Each root set once, however many projects read it; taken before its files are.
    const stamps = new Map();
    const stampSources = async roots => { const key = JSON.stringify(roots); if (!stamps.has(key)) stamps.set(key, { roots, stamp: await captureSourceStamp(roots) }); };
    storedProviders = readStoredProviders({ databasePath: launch.opencodeDatabasePath });
    await stampSources(sharedSourceRoots({ launch, skillSources: policy.skillSources }));
    const locations = [], written = [], leftOut = [], faults = {}, projectNotices = {}, projectProviders = {}, textReferences = [], projectStamps = new Map(), sharedParts = sharedForm ? createSharedConfiguration() : undefined;
    let retry = false, rowBytes = 0, plainBytes = 0, firstFault;
    const leave = (directory, code, error = fail(code)) => { leftOut.push(directory); faults[directory] = code; firstFault ??= error; };
    for (const [directory, code] of getRuntimeLocations?.faults?.() ?? []) if (!runtimeLocations.some(value => value.directory === directory)) { leftOut.push(directory); faults[directory] = code; }
    const before = leftOut.length;
    for (const location of runtimeLocations) {
      if (locations.length >= NATIVE_PROCESS_LIMITS.locations) { leave(location.directory, 'left_out_for_space'); continue; }
      const { directory } = location;
      if (typeof getRuntimeLocations !== 'function' && await fs.realpath(directory) !== directory || (typeof getRuntimeLocations!=='function'&&!descriptor.projectMap.some(value => value.targetDirectory === directory))
        || locations.some(value => value.directory === directory)) throw fail('native_snapshot_location_unreviewed');
      if (changed.get(directory) >= (reading > 2 ? 1 : 2)) { leave(directory, 'native_configuration_sources_changed'); continue; }
      const own = []; let row, notices, ownProviders;
      try {
        if (await fs.realpath(directory).catch(() => undefined) !== directory) throw fail('native_project_directory_link');
        const stampOwn = async roots => { own.push(roots); await stampSources(roots); };
        await stampOwn(projectSourceRoots(directory));
        ({ row, notices, ownProviders } = await readProject(directory, { stampSources: stampOwn }));
      } catch (error) {
        const hostError = await requireHostSettings();
        if (hostError?.code === 'native_configuration_sources_changed') { hostSettings = undefined; hostChanges++; retry = true; break; }
        if (hostError) throw hostError;
        for (const roots of own) stamps.delete(JSON.stringify(roots));
        if (error.code === 'native_configuration_sources_changed') { changed.set(directory, (changed.get(directory) ?? 0) + 1); retry = true; continue; }
        leave(directory, projectFaultCode(error), error); continue;
      }
      projectStamps.set(directory, own);
      const entry = sharedParts?.add(row), ownRowBytes = Buffer.byteLength(JSON.stringify(location)) + 1;
      const ownPlainBytes = entry ? 0 : Buffer.byteLength(JSON.stringify(row)) + 1;
      if (rowBytes + ownRowBytes + (sharedParts?.bytes() ?? plainBytes + ownPlainBytes) > capacity) {
        entry?.undo(); leave(directory, 'left_out_for_space', fail('native_configuration_snapshot_too_large')); continue;
      }
      rowBytes += ownRowBytes; plainBytes += ownPlainBytes;
      locations.push(entry ? entry.value : row); if (entry) written.push(entry.written);
      textReferences.push([directory, row.textReferences]);
      if (notices.length) projectNotices[directory] = notices;
      if (ownProviders.length) projectProviders[directory] = ownProviders;
    }
    if (retry) continue;
    // Without any project there is nothing to start with.
    if (!locations.length) throw firstFault ?? fail('native_snapshot_location_unreviewed');
    if (locations.length + leftOut.length - before !== runtimeLocations.length) throw fail('native_snapshot_location_unreviewed');
    const stale = new Set();
    await Promise.all(textReferences.map(([directory, references]) => verifyNativeTextSettings(references).catch(() => stale.add(directory))));
    const current = new Map(await Promise.all([...stamps].map(async ([key, { roots, stamp }]) => [key, stamp === await captureSourceStamp(roots).catch(() => undefined)])));
    for (const [directory, own] of projectStamps) if (own.some(roots => current.get(JSON.stringify(roots)) === false)) stale.add(directory);
    for (const directory of stale) changed.set(directory, (changed.get(directory) ?? 0) + 1);
    const projectRoots = new Set([...projectStamps.values()].flat().map(roots => JSON.stringify(roots)));
    if ([...current].some(([key, same]) => !same && !projectRoots.has(key))) { hostChanges++; continue; }
    if (stale.size) continue;
    if (typeof getRuntimeLocations==='function'&&locationSet(runtimeLocations)!==locationSet(await getRuntimeLocations())){hostChanges++;runtimeLocations=await getRuntimeLocations({ordered:true});continue;}
    if (hash(await fs.readFile(launch.reviewedNativeConfigPath)) !== hash(policyBytes)) throw fail('native_configuration_policy_changed');
    if (hash(await fs.readFile(launch.reviewedPluginManifestPath)) !== expectedRegistrationDigest) throw fail('native_registration_revision_mismatch');
    const body = { schema: 1, revision, sourceStamp:hash(JSON.stringify([...stamps.values()].map(value=>value.stamp))), registrationManifestDigest: expectedRegistrationDigest, locations };
    if (!sharedParts) return freeze({ ...body, digest: hash(JSON.stringify(body)), leftOut, faults, projectNotices, projectProviders });
    const wire = { ...body, schema: 2, shared: sharedParts.shared, locations: written }, digest = hash(JSON.stringify(wire));
    return freeze({ ...body, digest, leftOut, faults, projectNotices, projectProviders, wire: { ...wire, digest } });
    }
    throw fail('native_configuration_sources_changed');
  };
}
