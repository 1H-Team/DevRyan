// A ledger process that fails its handshake one way, for the host's start
// tests (host-transport-differential.mjs):
//   node host-fake-ledger.mjs <mode>
// `hang` reads init and never answers; `protocol`, `build`, `methods` answer
// a `ready` with protocol 2, another build identity or no methods; `corrupt`
// answers a line that is not JSON; `chatty` answers a message that is not
// `ready`. It exits when stdin ends.
import { encodeLine, lineReader } from '../../packages/harness-runtime/lib/session-mutation-line.js';

const mode = process.argv[2];
const answers = {
  protocol: () => encodeLine({ type: 'ready', methods: [], protocol: 2, build: 'ledger+fake' }),
  build: () => encodeLine({ type: 'ready', methods: [], protocol: 1, build: 'ledger+another' }),
  methods: () => encodeLine({ type: 'ready', methods: ['projectDirectories'], protocol: 1, build: process.argv[3] }),
  corrupt: () => 'this is not json\n',
  chatty: () => encodeLine({ type: 'progress', id: 1, waiting: false }),
};
process.stdin.on('data', lineReader(() => { if (answers[mode]) process.stdout.write(answers[mode]()); }));
process.stdin.on('end', () => process.exit(0));
