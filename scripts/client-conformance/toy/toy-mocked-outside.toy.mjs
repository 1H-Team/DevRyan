// Toy fixture of the mock-module layer (package C0c2): family code that calls
// a mocked module's export with no engine chain (the scheduler toy's closure,
// handed out through an unmapped module's call and called by the test itself;
// package C34: its timer, used before, now fires as part of that call) records nothing for
// the call, but the outside-chain detector still sees the family's frame, so the
// case is unrecordable (`outside-chain`). The self-test corpus of the client
// conformance harness records it; TOY_UNRECORDABLE lists it.
import { expect, mock, test } from 'bun:test';

test('family code that calls a mocked export with no chain is flagged', async () => {
  mock.module('./toy-sink.mjs', () => ({ sink: { write: (items) => items.length * 10 } }));
  const { hostSinkWriter } = await import('./toy-host.mjs');
  const { sinkTo } = await import('./toy-sched.mjs');
  expect(sinkTo(['own'])).toBe(10);
  const write = hostSinkWriter();
  expect(write()).toBe(10);
});
