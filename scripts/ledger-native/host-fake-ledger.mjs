// A ledger process that fails its handshake one way, for the host's start
// tests (host-transport-differential.mjs):
//   node host-fake-ledger.mjs <mode> [build]
// `hang` reads init and never answers; `protocol` answers a `ready` of
// protocol 1 (a binary from before the change service, plan package X2d-2);
// `build` another build identity; `methods` no methods but one; `changes`
// every mutation method and every change method but the last; `corrupt`
// answers a line that is not JSON; `chatty` answers a message that is not
// `ready`. It exits when stdin ends.
import { encodeLine, lineReader } from '../../packages/harness-runtime/lib/session-mutation-line.js';
import { NATIVE_LEDGER_METHODS } from '../../packages/harness-runtime/lib/session-mutation-native.js';

const mode = process.argv[2];
const answers = {
  protocol: () => encodeLine({ type: 'ready', methods: NATIVE_LEDGER_METHODS, protocol: 1, build: 'ledger+fake' }),
  build: () => encodeLine({ type: 'ready', methods: NATIVE_LEDGER_METHODS, protocol: 2, build: 'ledger+another' }),
  methods: () => encodeLine({ type: 'ready', methods: ['projectDirectories'], protocol: 2, build: process.argv[3] }),
  changes: () => encodeLine({ type: 'ready', methods: NATIVE_LEDGER_METHODS.slice(0, -1), protocol: 2, build: process.argv[3] }),
  corrupt: () => 'this is not json\n',
  chatty: () => encodeLine({ type: 'progress', id: 1, waiting: false }),
};
process.stdin.on('data', lineReader(() => { if (answers[mode]) process.stdout.write(answers[mode]()); }));
process.stdin.on('end', () => process.exit(0));
