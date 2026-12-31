// The modules of core's claude-agent provider that the shared login check uses, imported from the chunks the
// provider itself loads. Their public paths are re-export files that no released build has loaded: loading them
// changes the core digest, and then the same OpenCode version needs a cloned database instead of new artifacts
// on the same one. The names are core's build output; at an OpenCode upgrade take the new ones from
// `dist/plugin/provider/claude-agent/{provider,claude/probe,claude/query-options,claude/sessions}.js`.
declare module '@opencode/core/chunks/environments-3xnp61rf' {
  export const exports_provider2: typeof import('@opencode/core/plugin/provider/claude-agent/provider');
}
declare module '@opencode/core/chunks/environments-dw4hmjam' {
  export const exports_probe: typeof import('@opencode/core/plugin/provider/claude-agent/claude/probe');
}
declare module '@opencode/core/chunks/environments-jrczfj4r' {
  export const exports_query_options: typeof import('@opencode/core/plugin/provider/claude-agent/claude/query-options');
}
declare module '@opencode/core/chunks/environments-f6jqarah' {
  export const exports_sessions: typeof import('@opencode/core/plugin/provider/claude-agent/claude/sessions');
}
