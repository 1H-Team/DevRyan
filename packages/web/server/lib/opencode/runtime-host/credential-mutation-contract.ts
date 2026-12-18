import { Context, Effect } from 'effect';
import type { Credential } from '@opencode/core/credential';
import type { OperationPermit } from './native-admission-contract.js';
import { isCatalogProviderIntegration } from './native-provider-integrations.js';

/** Any catalog provider integration (see `native-provider-integrations.js`). */
export type OwnedProviderIntegration = string;
export const isOwnedProviderIntegration = (value: string): value is OwnedProviderIntegration => isCatalogProviderIntegration(value);

/** Opaque original-caller authorization, privately captured before async OAuth. */
export const CredentialAuthorizationRef = Context.Reference<string | undefined>('DevRyan/CredentialAuthorization', { defaultValue: () => undefined });
/** Issued only inside the queued original action; rereads must not outlive its grant. */
export const CredentialMutationReauthorizeRef = Context.Reference<Effect.Effect<void> | undefined>('DevRyan/CredentialMutationReauthorize', { defaultValue: () => undefined });

export interface CredentialResolutionScope { readonly sessionID: string; readonly directory: string; readonly permit: OperationPermit; active: boolean }
export const CredentialResolutionScopeRef = Context.Reference<CredentialResolutionScope | undefined>('DevRyan/ProviderCredentialResolution', { defaultValue: () => undefined });

/** Private constructor contract; fingerprints bind payloads, never confer grants. */
export type CredentialMutationBinding = {
  readonly directory: string;
  readonly controllerInstanceID: string;
  readonly integrationID: string;
  readonly operation: 'create' | 'update' | 'activate' | 'remove';
  readonly credentialID?: string;
  readonly expectedFingerprint?: string;
  readonly requestedFingerprint: string;
} & ({ readonly valueType: 'key' } | { readonly valueType: 'oauth'; readonly methodID: string })
  & ({ readonly kind: 'openai' } | { readonly kind: 'cursor'; readonly valueType: 'key' } | { readonly kind: 'mcp'; readonly server: string;
    readonly configurationDigest: string; readonly acquisitionID: string }
    | { readonly kind: 'provider'; readonly integrationID: OwnedProviderIntegration });

/** Actual model-resolution scope, not a settings grant or a physical-request claim. */
export type CredentialResolutionBinding = {
  readonly controllerInstanceID: string; readonly directory: string;
  readonly acquisitionID: string; readonly configurationDigest: string;
  readonly sessionID: string; readonly permit: OperationPermit;
  readonly credentialID: string; readonly expectedFingerprint: string;
} & ({ readonly kind: 'provider'; readonly integrationID: OwnedProviderIntegration; readonly valueType: 'key'; readonly methodID?: never }
  | { readonly kind: 'provider'; readonly valueType: 'oauth'; readonly integrationID: OwnedProviderIntegration; readonly methodID: string }
  | { readonly kind: 'openai'; readonly valueType: 'oauth'; readonly integrationID: 'openai'; readonly methodID: 'chatgpt-token-sharing' | 'chatgpt-browser' });

export type WithCredentialMutation = <A, E, R>(binding: CredentialMutationBinding,
  action: Effect.Effect<A, E, R>) => Effect.Effect<A, E, R>;
export type WithCredentialResolution = <A, E, R>(binding: CredentialResolutionBinding,
  reauthorize: Effect.Effect<void>, action: Effect.Effect<A, E, R>) => Effect.Effect<A, E, R>;

const RefreshSaving = Context.Reference<boolean>('DevRyan/CredentialRefreshSaving', { defaultValue: () => false });
/**
 * 2.6's Credential.refresh (Integration, MCP OAuth, identity and provider plugins) saves through core's own
 * update, past every decorator; 2.2.6 saved through Credential.update. The outermost decorator using this keeps
 * core's per-credential lock and stale check and saves the refreshed value through its decorated update once:
 * core then finds the row changed and returns the stored value without writing again (it logs "credential refresh
 * discarded", reason changed_meanwhile: expected on every refresh saved here). If the provider returns the same
 * tokens (only `expires` changes) core sees no change and writes that same value again past the decorators.
 * Decorators inside it pass the refresh through. A refused update fails the refresh before anything is saved.
 */
export const refreshThroughUpdate = (inner: Credential.Interface, update: () => Credential.Interface['update']): Credential.Interface['refresh'] =>
  (id, input) => Effect.gen(function* () {
    if (yield* RefreshSaving) return yield* inner.refresh(id, input);
    return yield* inner.refresh(id, { stale: input.stale,
      refresh: current => input.refresh(current).pipe(Effect.tap(value => update()(id, { value }))) }).pipe(Effect.provideService(RefreshSaving, true));
  });
