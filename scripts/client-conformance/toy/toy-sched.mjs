// Harness-owned toy family that hands the caller's callbacks on (self-test
// corpus of the client conformance harness): to a timer, to a promise, to a
// loop. Called through the unmapped toy host, it is passed through, and the
// test's own callbacks must still be the test's (the caller rule).
// Product code never imports it.
import { log } from './toy-log.mjs';
import { applyEvent } from './toy-reducer.mjs';
import { sink } from './toy-sink.mjs';

export function after(callback) {
  setTimeout(callback, 0);
  return 'scheduled';
}

export function whenSettled(promise, callback) {
  promise.then(callback);
  return 'registered';
}

export function visit(list, callback) {
  const out = [];
  for (const item of list) out.push(callback(item));
  return out;
}

// Runs the caller's callback inside this family's chain; no injected port declares it (toy-unrecordable.toy.mjs).
export function withCallback(callback) {
  const got = callback(1);
  return { got };
}

// Engine code put on a timer by a call that is passed through fires as part of that call, a pass-through call again
// (package C34; before, it ran with no store at all and its port use flagged the case outside-chain).
export function later(draft) {
  setTimeout(() => { const changed = applyEvent(draft, { type: 'session.created', id: 'later', title: 'by a timer' }); const noted = log('later', String(changed)); draft.noted = noted; }, 0);
  return 'scheduled';
}

// A promise job a call that is passed through queues (package C19, kept by C34): it inherits the call's store, no
// longer active, so the port it uses there flags this family `outside-chain` (toy-unrecordable.toy.mjs).
export function soon(draft) {
  Promise.resolve().then(() => { const noted = log('soon', 'queued'); draft.noted = noted; });
  return 'queued';
}

// Another family's entry and a port, used inside this family's own code: when the call is passed through,
// both are counted as made inside a pass-through call.
export function seed(draft) {
  const changed = applyEvent(draft, { type: 'session.created', id: 'seeded', title: 'by the scheduler' });
  const noted = log('seed', String(changed));
  // A template, not `return noted`: Bun may make `const x = f(); return x` a tail call, which drops this frame.
  return `${noted}`;
}

// Writes to the sink module inside this family's chain: a method call on an object a test may mock.
export function sinkTo(items) {
  return sink.write(items);
}

// Writes to the sink on a timer: inside this family's chain when the test calls it, and as part of the pass-through
// call when an unmapped module's call of it is passed through (toy-host's hostSinkLater, package C34).
export function sinkLater() {
  return new Promise((resolve) => { setTimeout(() => { resolve(sink.write(['later'])); }, 0); });
}

// Hands out a closure that writes to the sink (package C34): handed out through an unmapped module's call (passed
// through, its answer not wrapped), the test calls it itself, so its family code runs with no chain at all.
export function sinkWriter() {
  // Not a tail call (the sum after it), so the closure's frame stays on the stack.
  return () => { const written = sink.write(['kept']); return written + 0; };
}
