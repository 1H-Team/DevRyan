export const NATIVE_SHARED_CONFIGURATION_CONTRACT: 'devryan.shared-configuration/1';
export function hasNativeSharedConfiguration(manifest: { readonly compiledContracts?: readonly string[] } | null | undefined): boolean;
export function readSharedConfiguration(shared: unknown, values: unknown): unknown[];
export interface SharedConfigurationEntry<T> { readonly written: unknown; readonly value: T; undo(): void }
export function createSharedConfiguration(): { readonly shared: readonly unknown[]; bytes(): number; add<T>(value: T): SharedConfigurationEntry<T> };
