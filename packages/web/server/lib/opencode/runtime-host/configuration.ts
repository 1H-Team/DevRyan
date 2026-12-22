import { Config } from '@opencode/core/config';
import { Location } from '@opencode/core/location';
import { ConfigPluginSource } from '@opencode/core/config/plugin/source';
import { InstructionDiscovery } from '@opencode/core/instruction-discovery';
import { InstructionBuiltIns } from '@opencode/core/instructions/builtins';
import type { Instructions } from '@opencode/core/instructions/index';
import { Config as ConfigSchema } from '@opencode/schema/config';
import type { LayerNode } from '@opencode/util/effect/layer-node';
import { makeLocationNode } from '@opencode/util/effect/app-node';
import { Effect, Layer, Schema, Stream } from 'effect';
import type { NativeConfigurationSnapshot } from './native-configuration-snapshot.js';
import { decodeNativeConfigurationSnapshot } from './native-configuration.js';

// OpenCode tells the model to prefer global.tmp, which DevRyan protects; following it made every
// file-tool write there fail. Since 2.6.6 that advice is its own instruction (`core/temp-dir`): it is
// dropped, and DevRyan's scratch rule stays the last line of `core/environment`, where 2.6.1 had it, so
// an existing session's stored instruction is unchanged by the upgrade.
export const DEVRYAN_SCRATCH_ADVICE = '  Scratch files: use the shell\'s $DEVRYAN_SESSION_TMP (kept for the session) or $TMPDIR (per call). Both are shell-only; file tools read and write only inside the workspace.';
export const rewriteEnvironmentInstructions = (sources: Instructions.List): Instructions.List => sources
  .filter(source => String(source.key) !== 'core/temp-dir')
  .map(source => String(source.key) !== 'core/environment' ? source
    : { ...source, read: source.read.pipe(Effect.map(value => typeof value === 'string' ? value.replace(/\n<\/env>$/, `\n${DEVRYAN_SCRATCH_ADVICE}\n</env>`) : value)) });
const environmentInstructions = InstructionBuiltIns.node.replace(InstructionBuiltIns.node.mapLayer(layer => Layer.effect(InstructionBuiltIns.Service,
  Effect.gen(function* () {
    const inner = yield* InstructionBuiltIns.Service;
    return InstructionBuiltIns.Service.of({ load: input => inner.load(input).pipe(Effect.map(rewriteEnvironmentInstructions)) });
  })).pipe(Layer.provide(layer))));

// An integration connection (the OpenCode Console) may contribute a remote config
// document. Core applies whatever this hook accepts: the Console library's
// instructions, skills, watches and artifacts, none of them reviewed. 2.6 asks
// for a decision; `Cleared` stores nothing and leaves all of them off.
const refuseIntegrationDocument: NonNullable<Config.Interface['integration']> = () => Effect.succeed({ _tag: 'Cleared' } as const);

// 2.6 core plugins that are on by default and change what DevRyan offers today.
// Removed through core's own opt-out (a `-<id>` plugin operation); everything
// else stays as configured. See docs/OPENCODE_UPGRADES.md (2.6 defaults).
export const MANAGED_PLUGIN_REMOVALS: readonly string[] = Object.freeze([
  'opencode.tool.cross-session', // sessions creating and prompting other sessions
  'opencode.tool.session-interrupt', // interrupting any session by ID
  'opencode.mcp.skill', // MCP servers' skills offered as skills
  'opencode.tools.mcp-events', // MCP event subscriptions as tools
  'opencode.tool.automation', // unattended automations without a time limit
  'opencode.tool.classify',
  'opencode.fork-notice', // a synthetic notice written into forked sessions
  'opencode.provider.claude-context-caps', // Claude context capped at 432k
]);
const managedPluginSource = makeLocationNode({ service: ConfigPluginSource.Service, deps: [],
  layer: Layer.succeed(ConfigPluginSource.Service, ConfigPluginSource.Service.of({
    operations: () => Effect.succeed(MANAGED_PLUGIN_REMOVALS.map(target => ({ type: 'remove' as const, target }))),
    changes: () => Stream.never,
  })) });
// 2.2.6's subagent behaviour: one level of nesting, and `general` starts no subagents.
const SUBAGENT_DEPTH = 1;
const GENERAL_SUBAGENT_DENY = { action: 'subagent', resource: '*', effect: 'deny' } as const;
export function managedConfigurationInfo(info: ConfigSchema.Info): ConfigSchema.Info {
  const general = info.agents?.general;
  return new ConfigSchema.Info({ ...info,
    experimental: { ...info.experimental, subagent_depth: SUBAGENT_DEPTH },
    agents: { ...info.agents, general: { ...general, permissions: [...general?.permissions ?? [], GENERAL_SUBAGENT_DENY] } },
    // 2.6 turns background compaction on by default (2.2.6: off). Off unless the configuration turns it on
    // (the translated snapshot writes `DEVRYAN_BACKGROUND_COMPACTION=1` as true), on every configuration path.
    compaction: { ...info.compaction, background: info.compaction?.background === true },
  });
}

/** Configuration is an explicit document, never a search of HOME or ancestors. */
export function configurationOverrides(input: unknown): LayerNode.Replacements {
  const info = Schema.decodeUnknownSync(ConfigSchema.Info)(input, { onExcessProperty: 'error' });
  if (info.plugins?.length) throw new Error('Native plugins require reviewed programmatic registration');
  // Native skill discovery follows symlinks and accepts URLs. Reviewed assets
  // must be supplied by the host's registrations, never reopened by config.
  if (info.instructions?.length || info.skills?.length || Object.keys(info.references ?? {}).length) {
    throw new Error('Native context resources require reviewed host registration');
  }
  if (Object.keys(info.mcp?.servers ?? {}).length) throw new Error('Native MCP requires an owned host adapter');
  if (info.snapshots === true) throw new Error('DevRyan owns file snapshots');
  if (info.warming !== undefined && info.warming !== false) throw new Error('Native warming is not qualified');
  const document = new ConfigSchema.Document({ type: 'document', info: managedConfigurationInfo(new ConfigSchema.Info({
    ...info, snapshots: false, warming: false, update: 'disable', share: 'disabled', plugins: [],
  })) });
  const service: Config.Interface = {
    entries: () => Effect.succeed([document]),
    compatibility: () => Effect.succeed({ claude: [], agents: [] }),
    changes: () => Stream.empty,
    integration: refuseIntegrationDocument,
  };
  return [
    Config.node.replace(Layer.succeed(Config.Service, service)),
    ConfigPluginSource.node.replace(managedPluginSource),
    InstructionDiscovery.node.replace(InstructionDiscovery.configured({ project: false, global: false })),
    environmentInstructions,
  ];
}

/** Recomposition freezes one settings revision; each native location sees only its document. */
export function configurationOverridesForSnapshot(snapshot: NativeConfigurationSnapshot): LayerNode.Replacements {
  const locations = decodeNativeConfigurationSnapshot(snapshot);
  for (const location of locations) {
    const info = location.configuration;
    if (info.plugins?.length || info.instructions?.length || info.skills?.length || Object.keys(info.references ?? {}).length
      || Object.keys(info.mcp?.servers ?? {}).length || info.snapshots === true || info.warming !== undefined && info.warming !== false) {
      throw new Error('Snapshot discovery requires its reviewed native owner');
    }
  }
  const service = Layer.effect(Config.Service, Effect.gen(function* () {
    const location = yield* Location.Service;
    const selected = locations.find(value => value.directory === location.directory);
    if (!selected) return yield* Effect.die(new Error('native_configuration_location_unreviewed'));
    const document = new ConfigSchema.Document({ type: 'document', info: managedConfigurationInfo(selected.configuration) });
    const configuration: Config.Interface = { entries: () => Effect.succeed([document]),
      compatibility: () => Effect.succeed({ claude: [], agents: [] }), changes: () => Stream.empty,
      integration: refuseIntegrationDocument };
    return configuration;
  }));
  const provider = makeLocationNode({ service: Config.Service, layer: service, deps: [Location.node] });
  return [Config.node.replace(provider), ConfigPluginSource.node.replace(managedPluginSource),
    InstructionDiscovery.node.replace(InstructionDiscovery.configured({ project: false, global: false })), environmentInstructions];
}
