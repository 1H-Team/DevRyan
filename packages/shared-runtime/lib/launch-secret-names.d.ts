export const LAUNCH_SECRETS_VARIABLE: 'DEVRYAN_LAUNCH_SECRETS';
export function isLaunchSecret(name: string, value: string): boolean;
export function withoutLaunchSecrets(env: Record<string, string | undefined>, keep?: readonly string[]): Record<string, string>;
