// The X6a measurement's session and streams (docs/TESTING.md, "The client engine as WebAssembly"): the S1 spike's
// 5,000-message session, regenerated here byte for byte (`fixture::generate(0x5EED0001, 5000)` of the transcript
// spike, SplitMix64; the JSON's SHA-256 is checked against the spike's), replayed as events the way the S9 spike's
// `make-large.ts` did (`message.updated`, then `message.part.updated` per part, oldest first), and three streamed
// turns into the loaded session at a given rate (busy, the user message and its part, the assistant message, an empty
// text part, then word-sized deltas of at most 8 code units from the session's own text, the final snapshot,
// completion, idle).
import { createHash } from 'node:crypto';

export const FIXTURE_SHA256 = '7700600929587dee7f6079e16b1c3665bc69a4732cf11f8fc6387f91623f363d';
export const DEFAULT_SEED = 0x5EED0001n;
export const DEFAULT_MESSAGES = 5000;
const SESSION_ID = 'ses_spike_fixture';
const BASE_TIME_MS = 1_762_000_000_000;
const MASK = (1n << 64n) - 1n;

/** SplitMix64, as the spike's `Rng`. */
class Rng {
  constructor(seed) { this.state = BigInt.asUintN(64, seed); }
  next() {
    this.state = (this.state + 0x9E3779B97F4A7C15n) & MASK;
    let z = this.state;
    z = ((z ^ (z >> 30n)) * 0xBF58476D1CE4E5B9n) & MASK;
    z = ((z ^ (z >> 27n)) * 0x94D049BB133111EBn) & MASK;
    return z ^ (z >> 31n);
  }
  range(lo, hi) { return lo + Number(this.next() % BigInt(hi - lo + 1)); }
  chance(p) { return Number(this.next() >> 11n) / 2 ** 53 < p; }
  pick(items) { return items[this.range(0, items.length - 1)]; }
}

const WORDS = ['the', 'session', 'server', 'client', 'stream', 'event', 'buffer', 'request', 'handler', 'returns', 'updates', 'state', 'message', 'part', 'tool', 'file', 'path', 'config', 'cache', 'value', 'error', 'result', 'list', 'index', 'range', 'token', 'frame', 'layout', 'render', 'should', 'because', 'when', 'after', 'before', 'then', 'which', 'every', 'only', 'still', 'test', 'build', 'worker', 'queue', 'timeout', 'retry', 'socket', 'store', 'reducer', 'view', 'a', 'an', 'and', 'or', 'of', 'to', 'in', 'for', 'with', 'on', 'is', 'are', 'this', 'that', 'it', 'we', 'can', 'now', 'not', 'also', 'first', 'next', 'last', 'new', 'old', 'same'];
const IDENTS = ['sessionId', 'messageId', 'partId', 'applyDelta', 'flushQueue', 'readConfig', 'parseLine', 'next_token', 'row_height', 'follow_tail', 'ListState', 'TextView', 'useChatAutoFollow', 'MessageList', 'toolRenderers', 'syncEngine', 'ledger', 'snapshot', 'replay', 'cursor'];
const PATHS = ['packages/ui/src/components/chat/MessageList.tsx', 'packages/ui/src/sync/session-message-loader.ts', 'packages/web/server/lib/opencode/runtime.js', 'packages/ui/src/components/chat/message/parts/ToolPart.tsx', 'packages/native/crates/transcript/src/view.rs', 'packages/native/crates/client/src/lib.rs', 'scripts/qa/run-root.mjs', 'packages/ui/src/hooks/useChatAutoFollow.ts', 'packages/web/server/lib/session/mutation-host.py', 'packages/runtime/cmd/host/main.go', 'packages/ui/package.json'];
const LANGS = ['rust', 'typescript', 'python', 'bash', 'json', 'go'];
const COMMANDS = ['bun run test -- sync', 'git status --short', 'cargo test -p devryan-transcript', 'rg -n "followTail" packages/ui/src', 'ls -la packages/native/crates', 'bun scripts/opencode-upgrade-report.mjs', 'git diff --stat HEAD~1', 'node --version && bun --version'];

function languageForPath(path) {
  const extension = path.split('.').pop();
  return { rs: 'rust', ts: 'typescript', tsx: 'typescript', js: 'javascript', mjs: 'javascript', jsx: 'javascript', py: 'python', go: 'go', json: 'json', sh: 'bash', md: 'markdown', toml: 'toml' }[extension] ?? 'text';
}

const words = (rng, n) => Array.from({ length: n }, () => rng.pick(WORDS)).join(' ');
const wordsIn = (rng, lo, hi) => words(rng, rng.range(lo, hi));
const codeIn = (rng, lang, lo, hi) => code(rng, lang, rng.range(lo, hi));
/** `str::lines().count()` of text that ends with a newline or is empty. */
const lineCount = (text) => (text === '' ? 0 : text.replace(/\n$/, '').split('\n').length);

function sentence(rng) {
  const n = rng.range(6, 18);
  let out = '';
  for (let i = 0; i < n; i += 1) {
    if (i > 0) out += ' ';
    const roll = rng.range(0, 99);
    if (roll < 5) out += `\`${rng.pick(IDENTS)}\``;
    else if (roll < 8) out += `**${wordsIn(rng, 1, 3)}**`;
    else if (roll < 11) out += `*${wordsIn(rng, 1, 2)}*`;
    else if (roll < 13) { const word = rng.pick(WORDS); out += `[${word} docs](https://example.com/docs/${word})`; }
    else out += rng.pick(WORDS);
  }
  return `${out.length > 0 ? out[0].toUpperCase() : 'A'}${out.slice(1)}.`;
}

function paragraph(rng) {
  const n = rng.range(1, 5);
  return Array.from({ length: n }, () => sentence(rng)).join(' ');
}

function codeLine(rng, lang, depth) {
  const indent = '    '.repeat(depth);
  const a = rng.pick(IDENTS);
  const b = rng.pick(IDENTS);
  const n = rng.range(0, 999);
  const arm = rng.range(0, 5);
  let line;
  switch (lang) {
    case 'rust': line = [() => `// ${words(rng, 6)}`, () => `let ${a} = ${b}.get(${n}).unwrap_or_default();`, () => `if ${a}.len() > ${n} { return Err("${words(rng, 3)}".into()); }`, () => `pub fn ${a.toLowerCase()}(&mut self, ${b}: usize) -> Option<u64> { None }`][arm]?.() ?? `self.${a.toLowerCase()}.push(${b} + ${n});`; break;
    case 'typescript': line = [() => `// ${words(rng, 6)}`, () => `const ${a} = await ${b}(${n});`, () => `if (!${a}) { throw new Error('${words(rng, 3)}'); }`, () => `export function ${a}(${b}: string): number { return ${n}; }`][arm]?.() ?? `${a}.set('${b}', { count: ${n}, ok: true });`; break;
    case 'python': line = [() => `# ${words(rng, 6)}`, () => `${a.toLowerCase()} = ${b.toLowerCase()}(${n})`, () => `if not ${a.toLowerCase()}: raise ValueError("${words(rng, 3)}")`, () => `def ${a.toLowerCase()}(self, ${b.toLowerCase()}): return None`][arm]?.() ?? `for item in ${a.toLowerCase()}: yield item * ${n}`; break;
    case 'bash': line = [() => `# ${words(rng, 6)}`, () => `export ${a.toUpperCase()}="${n}"`, () => `if [ -f "$HOME/${b}" ]; then echo "${words(rng, 2)}"; fi`][arm]?.() ?? `bun run ${b.toLowerCase()} --filter ${a.toLowerCase()}`; break;
    case 'json': line = `"${a}": { "${b}": ${n}, "enabled": true },`; break;
    case 'go': line = [() => `// ${words(rng, 6)}`, () => `${a} := ${b}(${n})`, () => `if err != nil { return fmt.Errorf("${words(rng, 3)}: %w", err) }`][arm]?.() ?? `func ${a}(ctx context.Context) error { return nil }`; break;
    default: line = words(rng, 8);
  }
  return `${indent}${line}`;
}

function code(rng, lang, lines) {
  let out = '';
  let depth = 0;
  for (let i = 0; i < lines; i += 1) {
    out += `${codeLine(rng, lang, depth)}\n`;
    const move = rng.range(0, 9);
    if (move === 0 && depth < 3) depth += 1;
    else if (move === 1 && depth > 0) depth -= 1;
  }
  return out;
}

function table(rng) {
  const cols = rng.range(2, 4);
  const rows = rng.range(2, 6);
  let out = '|';
  for (let c = 0; c < cols; c += 1) out += ` ${rng.pick(IDENTS)} |`;
  out += '\n|';
  for (let c = 0; c < cols; c += 1) out += ' --- |';
  for (let r = 0; r < rows; r += 1) {
    out += '\n|';
    for (let c = 0; c < cols; c += 1) out += c === 0 ? ` \`${rng.pick(IDENTS)}\` |` : ` ${rng.range(0, 9999)} |`;
  }
  return `${out}\n`;
}

function assistantMarkdown(rng) {
  const blocks = rng.range(1, 6);
  const out = [];
  for (let b = 0; b < blocks; b += 1) {
    const roll = rng.range(0, 99);
    if (b > 0 && roll < 15) {
      const level = rng.chance(0.5) ? '##' : '###';
      out.push(`${level} ${wordsIn(rng, 2, 5)}`);
      out.push(paragraph(rng));
    } else if (roll < 35) {
      const ordered = rng.chance(0.3);
      const items = rng.range(2, 6);
      out.push(Array.from({ length: items }, (_, i) => `${ordered ? `${i + 1}.` : '-'} ${sentence(rng)}`).join('\n'));
    } else if (roll < 40) {
      out.push(table(rng));
    } else if (roll < 62) {
      const lang = rng.pick(LANGS);
      const lines = rng.chance(0.05) ? rng.range(150, 400) : rng.range(3, 30);
      out.push(`\`\`\`${lang}\n${code(rng, lang, lines)}\`\`\``);
    } else {
      out.push(paragraph(rng));
    }
  }
  return out.join('\n\n');
}

function unifiedDiff(rng, path, lang) {
  const context = codeIn(rng, lang, 2, 4);
  const old = codeIn(rng, lang, 1, 8);
  const next = codeIn(rng, lang, 1, 12);
  const start = rng.range(1, 400);
  const lines = (text) => (text === '' ? [] : text.replace(/\n$/, '').split('\n'));
  let diff = `--- a/${path}\n+++ b/${path}\n@@ -${start},${lineCount(context) + lineCount(old)} +${start},${lineCount(context) + lineCount(next)} @@\n`;
  for (const line of lines(context)) diff += ` ${line}\n`;
  for (const line of lines(old)) diff += `-${line}\n`;
  for (const line of lines(next)) diff += `+${line}\n`;
  return { old, next, diff };
}

function toolPart(rng, ids, sessionID, messageID, now) {
  const roll = rng.range(0, 99);
  const time = { start: now, end: now + rng.range(20, 9000) };
  let tool;
  let state;
  if (roll < 40) {
    const path = rng.pick(PATHS);
    const lines = rng.chance(0.05) ? rng.range(200, 600) : rng.range(10, 120);
    const output = code(rng, languageForPath(path), lines);
    tool = 'read';
    // The spike's `json!` objects keep their members in the order written (serde_json's preserve_order).
    state = { status: 'completed', input: { filePath: path, offset: 0, limit: lines }, output, title: path, metadata: { preview: '' }, time };
  } else if (roll < 75) {
    const command = rng.pick(COMMANDS);
    const lines = rng.range(1, 60);
    let output = '';
    for (let i = 0; i < lines; i += 1) {
      if (rng.chance(0.3)) {
        const path = rng.pick(PATHS);
        const at = rng.range(1, 900);
        output += `${path}:${at}: ${words(rng, 5)}\n`;
      } else {
        output += `${wordsIn(rng, 2, 10)}\n`;
      }
    }
    const exit = rng.chance(0.1) ? 1 : 0;
    const description = words(rng, 4);
    tool = 'bash';
    state = { status: 'completed', input: { command, description }, output, title: command, metadata: { output, exit, description: '' }, time };
  } else {
    const path = rng.pick(PATHS);
    const { old, next, diff } = unifiedDiff(rng, path, languageForPath(path));
    tool = 'edit';
    state = { status: 'completed', input: { filePath: path, oldString: old, newString: next }, output: '', title: path, metadata: { diff, filediff: { file: path, additions: lineCount(next), deletions: lineCount(old) } }, time };
  }
  return { type: 'tool', id: ids.next('prt'), sessionID, messageID, callID: ids.next('call'), tool, state };
}

/** `fixture::generate(seed, messages)`: the session `{ id, title, messages: [{ info, parts }] }`. */
export function generateSession(seed = DEFAULT_SEED, messages = DEFAULT_MESSAGES) {
  const rng = new Rng(seed);
  let counter = 0;
  const ids = { next: (prefix) => `${prefix}_${String((counter += 1)).padStart(8, '0')}` };
  const out = [];
  let now = BASE_TIME_MS;
  const sid = SESSION_ID;
  while (out.length < messages) {
    const userID = ids.next('msg');
    let prompt = paragraph(rng);
    if (rng.chance(0.3)) prompt += ` See @${rng.pick(PATHS)}.`;
    if (rng.chance(0.1)) {
      const lang = rng.pick(LANGS);
      prompt += `\n\n\`\`\`${lang}\n${codeIn(rng, lang, 2, 12)}\`\`\``;
    }
    out.push({
      info: { role: 'user', id: userID, sessionID: sid, time: { created: now }, agent: 'build', model: { providerID: 'loopback', modelID: 'deterministic' } },
      parts: [{ type: 'text', id: ids.next('prt'), sessionID: sid, messageID: userID, text: prompt }],
    });
    now += rng.range(2_000, 60_000);
    const steps = rng.range(1, 5);
    for (let step = 0; step < steps; step += 1) {
      if (out.length >= messages) break;
      const mid = ids.next('msg');
      const parts = [];
      if (rng.chance(0.15)) {
        const count = rng.range(1, 3);
        const text = Array.from({ length: count }, () => paragraph(rng)).join('\n\n');
        parts.push({ type: 'reasoning', id: ids.next('prt'), sessionID: sid, messageID: mid, text, time: { start: now, end: now + 1500 } });
      }
      const last = step + 1 === steps;
      const tools = last ? 0 : rng.range(1, 3);
      if (!last && rng.chance(0.4)) {
        const text = sentence(rng);
        parts.push({ type: 'text', id: ids.next('prt'), sessionID: sid, messageID: mid, text, time: { start: now, end: now + 300 } });
      }
      for (let i = 0; i < tools; i += 1) parts.push(toolPart(rng, ids, sid, mid, now));
      if (last || rng.chance(0.3)) {
        const text = assistantMarkdown(rng);
        parts.push({ type: 'text', id: ids.next('prt'), sessionID: sid, messageID: mid, text, time: { start: now, end: now + 4000 } });
      }
      out.push({
        info: { role: 'assistant', id: mid, sessionID: sid, time: { created: now, completed: now + 5000 }, parentID: userID, modelID: 'deterministic', providerID: 'loopback', mode: 'build', agent: 'build', cost: 0 },
        parts,
      });
      now += rng.range(1_000, 20_000);
    }
  }
  return { id: sid, title: 'Spike fixture session', messages: out };
}

/** The session's JSON as the spike wrote it (serde_json writes the f64 `cost` as `0.0`), and its SHA-256. */
export function sessionDigest(session) {
  const text = JSON.stringify(session).replaceAll('"cost":0}', '"cost":0.0}');
  return createHash('sha256').update(text).digest('hex');
}

/** The session replayed as events, oldest first. */
export function replayEvents(session) {
  const events = [];
  for (const { info, parts } of session.messages) {
    events.push({ type: 'message.updated', properties: { info } });
    for (const part of parts) events.push({ type: 'message.part.updated', properties: { part } });
  }
  return events;
}

/** Word-sized tokens of at most 8 code units from the session's own text (`make-large.ts`'s `tokens`). */
function tokens(session, count) {
  const source = session.messages.flatMap((entry) => entry.parts.filter((part) => part.type === 'text').map((part) => part.text)).join('\n\n');
  const out = [];
  const pattern = /\s*\S+/g;
  let cursor = 0;
  while (out.length < count) {
    pattern.lastIndex = cursor;
    const match = pattern.exec(source);
    if (!match) { cursor = 0; continue; }
    cursor = pattern.lastIndex;
    let word = match[0];
    while (word.length > 8 && out.length < count) { out.push(word.slice(0, 8)); word = word.slice(8); }
    if (word.length > 0 && out.length < count) out.push(word);
  }
  return out;
}

/** A turn streamed into the loaded session: `{ setup, deltas, finish }` events (`make-large.ts`'s stream). */
export function streamEvents(session, rate, seconds) {
  const sessionID = session.id;
  const last = session.messages.at(-1).info;
  const base = last.time.created + 60_000;
  const toks = tokens(session, rate * seconds);
  const userID = 'msg_zz_stream_user';
  const assistantID = 'msg_zz_stream_assistant';
  const partID = 'prt_zz_stream_text';
  const setup = [
    { type: 'session.status', properties: { sessionID, status: { type: 'busy' } } },
    { type: 'message.updated', properties: { info: { id: userID, sessionID, role: 'user', time: { created: base } } } },
    { type: 'message.part.updated', properties: { part: { id: 'prt_zz_stream_user', sessionID, messageID: userID, type: 'text', text: 'Stream a long reply.' } } },
    { type: 'message.updated', properties: { info: { id: assistantID, sessionID, role: 'assistant', parentID: userID, time: { created: base + 500 } } } },
    { type: 'message.part.updated', properties: { part: { id: partID, sessionID, messageID: assistantID, type: 'text', text: '', time: { start: base + 600 } } } },
  ];
  const deltas = toks.map((delta) => ({ type: 'message.part.delta', properties: { sessionID, messageID: assistantID, partID, field: 'text', delta } }));
  const full = toks.join('');
  const finish = [
    { type: 'message.part.updated', properties: { part: { id: partID, sessionID, messageID: assistantID, type: 'text', text: full, time: { start: base + 600, end: base + 600 + seconds * 1000 } } } },
    { type: 'message.updated', properties: { info: { id: assistantID, sessionID, role: 'assistant', parentID: userID, finish: 'stop', time: { created: base + 500, completed: base + 700 + seconds * 1000 } } } },
    { type: 'session.idle', properties: { sessionID } },
  ];
  return { setup, deltas, finish, textUnits: full.length };
}
