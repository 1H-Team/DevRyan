// The settings of a project are somebody else's data: they cannot bring the program of a model provider.
// A project uses a provider package that is in our runtime or that the host's own settings name. A provider
// that names another one is left out, with a sentence, and the project opens normally. The rule is applied
// where the settings are merged (`readConfigLayers`) and once more on what is handed to OpenCode
// (`native-configuration-snapshot.js`).

const isRecord = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);

// The published names OpenCode replaces by its own built-in providers (`AISDKNative` in `@opencode/core`).
const REPLACED_PACKAGES = new Set([
  '@ai-sdk/alibaba', '@ai-sdk/amazon-bedrock', '@ai-sdk/anthropic', '@ai-sdk/azure', '@ai-sdk/cerebras', '@ai-sdk/cohere',
  '@ai-sdk/deepinfra', '@ai-sdk/gateway', '@ai-sdk/google', '@ai-sdk/google-vertex', '@ai-sdk/google-vertex/anthropic',
  '@ai-sdk/groq', '@ai-sdk/mistral', '@ai-sdk/openai', '@ai-sdk/openai-compatible', '@ai-sdk/togetherai', '@ai-sdk/xai',
  '@openrouter/ai-sdk-provider', 'ai-gateway-provider', 'venice-ai-sdk-provider',
]);
const BUILT_IN_PACKAGE = /^@opencode\/ai\/providers\/[a-z0-9-]+(?:\/[a-z0-9-]+){0,3}$/;
const packageName = (value) => (value.startsWith('aisdk:') ? value.slice('aisdk:'.length) : value);
const isRuntimePackage = (value) => REPLACED_PACKAGES.has(packageName(value)) || BUILT_IN_PACKAGE.test(value);

const ownPackages = (entry) => [entry.npm, entry.package, entry.provider?.npm, entry.provider?.package].filter((value) => value !== undefined);
const packagesOf = (provider) => (isRecord(provider)
  ? [provider, ...Object.values(isRecord(provider.models) ? provider.models : {}).filter(isRecord)].flatMap(ownPackages)
  : []);
const providersOf = (config) => ['provider', 'providers'].flatMap((key) => (isRecord(config?.[key]) ? Object.entries(config[key]) : []));

/** The provider packages that settings name, in either form, without the `aisdk:` in front. */
export const namedProviderPackages = (...configs) => new Set(configs.flatMap(providersOf)
  .flatMap(([, provider]) => packagesOf(provider)).filter((value) => typeof value === 'string').map(packageName));

const shown = (value) => JSON.stringify(String(value).slice(0, 120));
const notice = (id, name) => `The provider ${shown(id)} is left out. This project names the package ${shown(name)} for it, and a project can only use provider packages that come with DevRyan or that the host's own settings name. An administrator can add the provider to the host's settings.`;

/** `config` without the providers that name a package the project may not bring, and one sentence for each. */
export function acceptProviderPackages(config, hostPackages = new Set()) {
  const notices = [];
  if (!isRecord(config)) return { config, notices };
  const result = { ...config };
  for (const key of ['provider', 'providers']) {
    if (!isRecord(config[key])) continue;
    const before = notices.length;
    result[key] = Object.fromEntries(Object.entries(config[key]).filter(([id, provider]) => {
      const foreign = packagesOf(provider).find((value) => typeof value !== 'string' || !isRuntimePackage(value) && !hostPackages.has(packageName(value)));
      if (foreign !== undefined) notices.push(notice(id, foreign));
      return foreign === undefined;
    }));
    if (notices.length > before && Object.keys(result[key]).length === 0) delete result[key];
  }
  return { config: result, notices };
}
