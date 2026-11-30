// A fake scheduler process for the process candidate's self-test
// (process-candidate.test.mjs): it speaks the protocol of process-candidate.mjs
// and does one thing by its argument: `refuse` refuses every case at its first
// input; `version` answers the hello with another version; `exit` ends at its
// first input without an answer; `garbage` answers its first input with a line
// that is no JSON; `symbol-named` reads an option keyed by a symbol named by its
// description (protocol version 2's tag `y`) at its first input, then refuses;
// `symbol-unnamed` reads one keyed by a symbol the tag cannot name.
import { createInterface } from 'node:readline';

const mode = process.argv[2];
const VERSION = 3;
let asked = false;
const send = (message) => { process.stdout.write(`${JSON.stringify(message)}\n`); };
const lines = createInterface({ input: process.stdin });
lines.on('line', (line) => {
  const message = JSON.parse(line);
  if (message.t === 'hello') { send({ r: { protocol: 'devryan-scheduler-candidate', version: mode === 'version' ? VERSION - 1 : VERSION, members: [] } }); return; }
  if (message.t === 'sync') { send({ r: [] }); return; }
  if (message.r !== undefined) { send({ q: 'refuse', c: 0, detail: `the fake read an option keyed by a symbol: ${JSON.stringify(message.r)}` }); return; }
  if ((mode === 'symbol-named' || mode === 'symbol-unnamed') && message.t === 'construct' && !asked) {
    asked = true;
    const options = message.args?.[0];
    send({ q: 'get', c: message.c, h: options?.id, key: mode === 'symbol-named' ? { $: 'y', description: 'fake-key' } : { $: 'y' } });
    return;
  }
  if (mode === 'exit') process.exit(3);
  if (mode === 'garbage') { process.stdout.write('not json\n'); return; }
  send({ q: 'refuse', c: message.c ?? 0, detail: 'anything: the fake refuses every case' });
});
