import { Cause, Deferred, Effect, Semaphore } from 'effect';
import { make as makeClaudeAgentPlugin } from '@opencode/core/plugin/provider/claude-agent/index';
// Chunks the provider loads anyway: claude-agent-core.d.ts says why not the public paths.
import { exports_provider2 as ClaudeProvider } from '@opencode/core/chunks/environments-3xnp61rf';
import type { ClaudeIO } from '@opencode/core/plugin/provider/claude-agent/claude/io';
import { exports_probe as ClaudeProbe } from '@opencode/core/chunks/environments-dw4hmjam';
import { exports_query_options as ClaudeQueryOptions } from '@opencode/core/chunks/environments-jrczfj4r';
import { exports_sessions as ClaudeSessions } from '@opencode/core/chunks/environments-f6jqarah';
import type { Result as ProbeResult } from '@opencode/core/plugin/provider/claude-agent/claude/probe';

/** Claude Code processes that only list models, at once, for all projects together. */
export const CLAUDE_PROBES_AT_ONCE = 2;
/** How long a complete answer serves projects that ask the same question a moment later. */
export const CLAUDE_ANSWER_KEPT_MS = 10_000;

type Answer = { readonly type: 'ready'; readonly probe: ProbeResult } | { readonly type: 'failed'; readonly message: string };
// A probe whose context discovery ran out of time lists models without their window.
const complete = (answer: Answer) => answer.type === 'ready' && (!ClaudeProbe.supportsContext(answer.probe.version)
  || !ClaudeProbe.isLoggedIn(answer.probe.account)
  || answer.probe.models.every(model => model.value === 'default' || model.contextWindow !== undefined));

/**
 * OpenCode's claude-agent plugin with one login check shared by every project that would
 * ask Claude Code the same question. Core starts a `claude` per project, all at once. The
 * check runs outside any project: it depends only on the provider's connection settings and
 * the active credential, whose ID changes at every connect. OpenCode stores the models it
 * lists for all projects, so an answer is kept here only for those that ask with it.
 */
export function createClaudeAgentPlugin(io: ClaudeIO.Interface, { opened = Promise.resolve(), keptMs = CLAUDE_ANSWER_KEPT_MS }: {
  /** Settles when the host can answer; core's 30 seconds must not run before that. */
  readonly opened?: Promise<void>; readonly keptMs?: number } = {}): ReturnType<typeof makeClaudeAgentPlugin> {
  const sessions = ClaudeSessions.registry();
  const slots = Semaphore.makeUnsafe(CLAUDE_PROBES_AT_ONCE);
  const answers = new Map<string, Deferred.Deferred<Answer>>();
  // The probe belongs to nobody: a project that closes neither ends it nor leaves the others waiting.
  const ask = (question: string, executable: string, connection: Readonly<Record<string, string>>) => Effect.uninterruptibleMask(restore => Effect.suspend(() => {
    const asked = answers.get(question);
    if (asked) return restore(Deferred.await(asked));
    const answer = Deferred.makeUnsafe<Answer>();
    answers.set(question, answer);
    const drop = () => { if (answers.get(question) === answer) answers.delete(question); };
    const start = io.spawn;
    let exited: Promise<unknown> = Promise.resolve();
    const spawn: ClaudeIO.Interface['spawn'] = start && (options => {
      const child = start(options);
      exited = new Promise(resolve => { child.once('exit', resolve); });
      return child;
    });
    return ClaudeProbe.run(ClaudeQueryOptions.base({ executable, io: { ...io, spawn }, connection })).pipe(
      Effect.map((probe): Answer => ({ type: 'ready', probe })),
      Effect.catchCause(failure => {
        const error = Cause.squash(failure), reason = error instanceof ClaudeProbe.ProbeError ? error.cause : error;
        return Effect.logWarning('Claude Code login check failed', { cause: reason }).pipe(Effect.as<Answer>({
          type: 'failed', message: reason instanceof Error ? reason.message : String(reason) }));
      }),
      Effect.flatMap(result => Effect.sync(() => {
        if (complete(result)) setTimeout(drop, keptMs).unref(); else drop();
        Deferred.doneUnsafe(answer, Effect.succeed(result));
      })),
      // The answer is out; the place is free only when the process has gone (the SDK ends one that lingers).
      Effect.andThen(Effect.promise(() => exited).pipe(Effect.timeoutOption('10 seconds'))),
      slots.withPermit, Effect.interruptible, Effect.forkDetach, Effect.andThen(restore(Deferred.await(answer))));
  }));
  const plugin = makeClaudeAgentPlugin(io, sessions);
  return { ...plugin, effect: ctx => makeClaudeAgentPlugin(io, { ...sessions, attach: input => {
    const one = Semaphore.makeUnsafe(1);
    const refresh = () => one.withPermit(Effect.gen(function* () {
      const executable = io.which();
      if (!executable) return yield* input.status.report({ type: 'missing' });
      yield* Effect.promise(() => opened);
      // A failed or incomplete answer is not the others' answer: whoever waited for it asks once more, together.
      for (const last of [false, true]) {
        const connection = ClaudeQueryOptions.withoutDefaultFolder(yield* ClaudeProvider.connection(ctx), io);
        const active = yield* ctx.integration.connection.active(ClaudeProvider.ID);
        const question = JSON.stringify([executable, Object.entries(connection).sort(([a], [b]) => a < b ? -1 : 1), active ?? null]);
        const answer = yield* ask(question, executable, connection);
        if (answer.type === 'ready') yield* input.status.report({ ...answer, configDir: connection.CLAUDE_CONFIG_DIR });
        else if (last) yield* input.status.report(answer);
        if (complete(answer)) return;
      }
    }));
    // Core registers its provider and its connection listener with this same status after attaching.
    Object.assign(input.status, { refresh });
    return sessions.attach(input);
  } }).effect(ctx) };
}
