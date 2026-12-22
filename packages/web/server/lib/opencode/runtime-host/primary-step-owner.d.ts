import type {SessionEvent} from '@opencode/schema/session-event';
import type {PrimaryRecoveryHost} from '@devryan/harness-runtime';
import type {OperationPermit} from './native-admission-contract.js';
import type {NativeAdmissionOwner} from './native-admission-owner.js';
import type {NativeAttemptIdentity} from './native-observation.js';

/** Exact original private permit token, hashed only at the Node owner boundary. */
export function nativeStepPermitSha256(permit:Pick<OperationPermit,'token'>):string;
export function createNativePrimaryStepOwner(options:{
 readonly instanceID:string;
 readonly getInstanceID?:()=>string|undefined;
 /** Verified selected native artifact supports the finite Stop disposition. */
 readonly allowStopHandoff?:boolean;
 /** Awaited only for a canonically verified, non-compaction Designer child step. */
 readonly observeManagedStep?:(input:{sessionId:string;directory:string;messageId:string;userMessageId:string;createdAt:number|undefined})=>Promise<unknown>;
 readonly admissionOwner:Pick<NativeAdmissionOwner,'handleRpc'|'acknowledgeStartedContinuation'>;
 readonly openCodeClient:{readonly sessions:{
  readonly get:(sessionID:string)=>Promise<unknown>;
  readonly message:(sessionID:string,messageID:string,options:{directory:string})=>Promise<unknown>;
 }};
 readonly primaryRuntime:Pick<PrimaryRecoveryHost,'readRecord'|'helloNative'|'plugin'|'adoptOwnedNativeContinuation'>;
}):{
 (input:{readonly permit:OperationPermit;readonly event:typeof SessionEvent.Step.Started.Type;readonly attempt?:NativeAttemptIdentity|null;
  /** The message core's runner itself published to continue a reply that had no visible output or hit the output limit. */
  /** Background notices this step answers too, in order; the ledger proves each of them. */ readonly consumed?:readonly string[];
  readonly continuation?:{readonly kind:'empty-response'|'output-limit';readonly userMessageID:string};
  /** The step before ended and this one continues nothing: a row of such continuations is over. */ readonly rowEnded?:true}):Promise<{tracked:boolean;
  /** How many of those the turn has had in a row, from the durable record; absent for none. */ readonly runnerContinuations?:number;stop?:{readonly sessionID:string;readonly assistantMessageID:string}}>;
 readonly external:(scope:{readonly sessionID:string;readonly userMessageID:string;readonly assistantMessageID:string;readonly agent:string;readonly modelID:string},recheck:()=>Promise<void>)=>Promise<{tracked:boolean}>;
};
