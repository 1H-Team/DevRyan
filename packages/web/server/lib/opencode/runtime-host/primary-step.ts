import {QueuedInputWitnesses,type QueuedInputWitness} from './native-queued-input.js';
import { Bus } from '@opencode/core/bus';
import { SessionEvent } from '@opencode/schema/session-event';
import { SessionMessage } from '@opencode/core/session/message';
import { StepFailedError } from '@opencode/core/session/error';
import { MAX_RUNNER_CONTINUATION_ROW } from '@devryan/harness-runtime/lib/objective-identity.js';
import type { LayerNode } from '@opencode/util/effect/layer-node';
import { Effect, Exit, Layer, Schema, type Scope } from 'effect';
import { OperationPermitRef, PublishingBus } from './native-admission-contract.js';
import { HostRefusal, refuseHost } from './host-refusal.js';
import type { ExecutionRpc } from './worker-protocol.js';
import {RecoveredCancellationWitnesses,type RecoveredCancellationWitness} from './native-input-cancellation-receipt.js';
import {isNativeCursorIngress} from './native-cursor-ingress.js';
import {currentNativeAttemptIdentity,nativeSpanAmong} from './native-observation.js';

/** Constructor callback disposition only; never execution or wire authority. */
export interface PrimaryStepPublication { readonly primaryStep: 'interrupted-cleanup' }
const interruptedCleanup: PrimaryStepPublication = Object.freeze({primaryStep:'interrupted-cleanup'});

/** Native Step.Started commits the exact assistant identity before tool dispatch. */
export function primaryStepOverride(rpc: ExecutionRpc,
  captureBus?: (inner: Bus.Interface) => Effect.Effect<Bus.Interface, never, Scope.Scope>,
  onPublished?: (event:unknown, disposition?:PrimaryStepPublication)=>Effect.Effect<void>,
  beforePublish?: (events:readonly {readonly type:string;readonly data:unknown}[])=>Effect.Effect<readonly RecoveredCancellationWitness[]|void>,
  commitCancellation?: (event:typeof SessionEvent.InboxCancelled.Type)=>Effect.Effect<void>,
  dropCancellationReceipts?: (event:typeof SessionEvent.Deleted.Type)=>Effect.Effect<void>,
  assertHelperTitle?: (event:typeof SessionEvent.Renamed.Type)=>Effect.Effect<void>,
  prepareQueued?: (events:readonly {readonly type:string;readonly data:unknown}[])=>Effect.Effect<readonly QueuedInputWitness[]>,
  assertQueued?: (event:typeof SessionEvent.InboxEnqueued.Type|typeof SessionEvent.InboxDelivered.Type)=>Effect.Effect<void>,
  interruptStoppedHandoff?: (sessionID:string)=>Effect.Effect<void>,
  consumedNotices?: (sessionID:string,assistantMessageID:string)=>Effect.Effect<readonly string[]>): LayerNode.Replacement {
  return Bus.node.replace(Bus.node.mapLayer(layer => Layer.effect(Bus.Service, Effect.gen(function* () {
    const inner = yield* Bus.Service;
    if(assertQueued){yield* inner.project(SessionEvent.InboxEnqueued,assertQueued);yield* inner.project(SessionEvent.InboxDelivered,assertQueued);}
    if(assertHelperTitle)yield* inner.project(SessionEvent.Renamed,assertHelperTitle);
    if(dropCancellationReceipts)yield* inner.project(SessionEvent.Deleted,dropCancellationReceipts);
    if(commitCancellation)yield* inner.project(SessionEvent.InboxCancelled,commitCancellation);
    // Core continues a reply without visible output, or one cut at the output limit, inside its own turn:
    // a synthetic message, then another step under it. Only the runner's own span proves that message; its text could come from anywhere.
    const continuations=new Map<string,{readonly kind:'empty-response'|'output-limit';readonly userMessageID:string}>();
    // Core's own limit counts one reason at a time, so replies that are empty and cut in turn never reach it.
    // The primary's durable record has the count of the row and each step repeats it here; a subagent has only this one.
    const continued=new Map<string,number>();
    // Sessions whose last step ended: a step after it that continues nothing means that reply got somewhere, which ends the row.
    const ended=new Set<string>();
    const continuationSpan=nativeSpanAmong(['SessionRunner.continueEmptyResponse','SessionRunner.continueOutputLimit']);
    const limitContinuations=(type:string,data:unknown)=>Effect.gen(function*(){
      if(type!==SessionEvent.Synthetic.type||typeof data!=='object'||data===null||!('sessionID' in data)||typeof data.sessionID!=='string'
        ||(continued.get(data.sessionID)??0)<MAX_RUNNER_CONTINUATION_ROW)return;
      const span=yield* continuationSpan;if(!span)return;
      // Before the message exists, so nothing more is asked of the model. The turn ends as core ends its own limit.
      return yield* Effect.die(new StepFailedError({error:span==='SessionRunner.continueOutputLimit'
        ?{type:'output-limit',message:`Response still truncated or empty after ${MAX_RUNNER_CONTINUATION_ROW} continuations`}
        :{type:'empty-response',message:`Response remained empty or truncated after ${MAX_RUNNER_CONTINUATION_ROW} continuations`}}));
    });
    const noteContinuation=(event:unknown)=>Effect.gen(function*(){
      const span=yield* continuationSpan;if(!span)return;
      const synthetic=Schema.decodeUnknownSync(Schema.toType(SessionEvent.Synthetic))(event);
      continuations.set(synthetic.data.sessionID,{kind:span==='SessionRunner.continueOutputLimit'?'output-limit':'empty-response',userMessageID:SessionMessage.ID.fromEvent(synthetic.id)});
      continued.set(synthetic.data.sessionID,(continued.get(synthetic.data.sessionID)??0)+1);
    });
    const observe = (event: unknown) => Effect.gen(function* () {
      if(yield* isNativeCursorIngress())return;
      // Bus returns decoded values; optional fields may be present as undefined.
      const step = Schema.decodeUnknownSync(Schema.toType(SessionEvent.Step.Started))(event);
      // The native publisher lazily starts its assistant while finalizing an
      // interrupted stream. Preserve that cleanup event without admitting work.
      // Temporarily restoring interruptibility observes a delivered interruption
      // on this fiber; held permits and aborted provider signals are insufficient.
      const continuation=continuations.get(step.data.sessionID);continuations.delete(step.data.sessionID);
      const rowEnded=ended.delete(step.data.sessionID)&&!continuation;
      if(rowEnded)continued.delete(step.data.sessionID);
      const interrupted = Effect.uninterruptible(Effect.exit(Effect.interruptible(Effect.void))).pipe(Effect.map(Exit.hasInterrupts));
      if (yield* interrupted) return interruptedCleanup;
      const permit = yield* OperationPermitRef;
      if (!permit) return yield* refuseHost(new HostRefusal('native_primary_permit_required', 403, 'primary.step', step.data.sessionID));
      const attempt=yield* currentNativeAttemptIdentity;
      const consumed=consumedNotices?yield* consumedNotices(step.data.sessionID,step.data.assistantMessageID):[];
      return yield* Effect.tryPromise({ try: signal => rpc('native.primary-step', { permit, event: step, attempt,...(consumed.length?{consumed}:{}),
        ...(continuation?{continuation}:{}),...(rowEnded?{rowEnded}:{}) }, { signal }),
        catch: error => error }).pipe(Effect.catch(error => Effect.gen(function* () {
          // Stop can reach the native fiber while the handoff is awaiting its
          // reply. A normal rejected handoff still fails closed.
          if (yield* interrupted) return interruptedCleanup;
          const code=typeof error==='object'&&error!==null&&'code' in error&&typeof error.code==='string'
            &&['native_stream_continuation_fenced','native_continuation_fenced','provider_stream_interrupted'].includes(error.code)
            ?error.code:'native_primary_step_unavailable';
          return yield* refuseHost(new HostRefusal(code, code==='native_primary_step_unavailable'?503:409, 'primary.step', step.data.sessionID));
        })), Effect.flatMap(value=>{
          if(value===interruptedCleanup)return Effect.succeed(interruptedCleanup);
          if(typeof value==='object'&&value!==null&&'tracked' in value&&value.tracked===true){
            if('runnerContinuations' in value&&typeof value.runnerContinuations==='number')continued.set(step.data.sessionID,value.runnerContinuations);
            else continued.delete(step.data.sessionID);
          }
          if(typeof value==='object'&&value!==null&&'stop' in value){
            const stop=value.stop;
            if(Array.isArray(value)||!interruptStoppedHandoff||Object.keys(value).length!==2||!('tracked' in value)||value.tracked!==false
              ||Object.keys(value).some(key=>!['tracked','stop'].includes(key))
              ||typeof stop!=='object'||stop===null||Array.isArray(stop)||Object.keys(stop).length!==2
              ||Object.keys(stop).some(key=>!['sessionID','assistantMessageID'].includes(key))
              ||!('sessionID' in stop)||!('assistantMessageID' in stop)
              ||stop.sessionID!==step.data.sessionID||stop.assistantMessageID!==step.data.assistantMessageID){
              return refuseHost(new HostRefusal('native_primary_step_unavailable',503,'primary.step',step.data.sessionID));
            }
            return interruptStoppedHandoff(step.data.sessionID).pipe(Effect.andThen(Effect.interruptible(Effect.interrupt)));
          }
          return Effect.succeed(undefined);
        }));
    });
    const notify=(event:unknown,disposition?:PrimaryStepPublication)=>onPublished?onPublished(event,disposition).pipe(Effect.provideService(PublishingBus,decorated)):Effect.void;
    const forgetTurn=(event:unknown)=>Effect.sync(()=>{continued.delete(Schema.decodeUnknownSync(Schema.toType(SessionEvent.Execution.Started))(event).data.sessionID);});
    const noteEnded=(event:unknown)=>Effect.sync(()=>{ended.add(Schema.decodeUnknownSync(Schema.toType(SessionEvent.Step.Ended))(event).data.sessionID);});
    const published=(event:unknown,type:string)=> (type===SessionEvent.Execution.Started.type?forgetTurn(event).pipe(Effect.as(undefined))
      :type===SessionEvent.Step.Ended.type?noteEnded(event).pipe(Effect.as(undefined)):type===SessionEvent.Step.Started.type?observe(event):type===SessionEvent.Synthetic.type?noteContinuation(event).pipe(Effect.as(undefined)):Effect.succeed(undefined)).pipe(
      Effect.flatMap(disposition=>notify(event,disposition)));
    const prepare=(events:readonly {readonly type:string;readonly data:unknown}[])=>Effect.gen(function*(){
      const queued=prepareQueued?yield* prepareQueued(events):[];
      const cancelled=beforePublish?yield* beforePublish(events):[];
      return {queued,cancelled:cancelled??[]};
    });
    const decorated = Bus.Service.of({ ...inner,
      publish: (definition, data, options) => limitContinuations(definition.type,data).pipe(Effect.andThen(prepare([{type:definition.type,data}]).pipe(Effect.flatMap(witnesses=>inner.publish(definition,data,options).pipe(Effect.provideService(RecoveredCancellationWitnesses,witnesses.cancelled),Effect.provideService(QueuedInputWitnesses,witnesses.queued))),Effect.tap(event =>
        published(event,definition.type))))),
      publishAll: events => prepare(events.map(([definition,data])=>({type:definition.type,data}))).pipe(Effect.flatMap(witnesses=>inner.publishAll(events).pipe(Effect.provideService(RecoveredCancellationWitnesses,witnesses.cancelled),Effect.provideService(QueuedInputWitnesses,witnesses.queued))),Effect.tap(published =>
        Effect.forEach(published,event=>(typeof event==='object'&&event!==null&&'type' in event&&event.type===SessionEvent.Step.Started.type?observe(event):Effect.succeed(undefined)).pipe(
          Effect.flatMap(disposition=>notify(event,disposition))), { discard: true }))),
    });
    if (captureBus) yield* captureBus(decorated);
    return decorated;
  })).pipe(Layer.provide(layer))));
}
