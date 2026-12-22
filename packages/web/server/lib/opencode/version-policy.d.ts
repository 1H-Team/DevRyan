export const TARGET_OPENCODE_VERSION: string;
export function isNativeOpenCodeVersion(version: unknown): boolean;
export function resolveQaTargetOpenCodeVersion(env?: Readonly<Record<string, string | undefined>>): { readonly version: string; readonly source: 'host-pin' | 'DEVRYAN_QA_OPENCODE_VERSION' };
