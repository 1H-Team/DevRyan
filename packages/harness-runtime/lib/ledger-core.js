// The Rust ledger core, run as WebAssembly: the edit script of `mutationDiff`
// (session-mutation-text.js) for two byte strings, as flat (kind, byte
// length) pairs. It is the ledger's only text diff: a missing or altered
// module, a failed instantiation, a refused input, a trap or an error status
// throws an Error whose `code` is `ledger_core_<cause>`; nothing falls back.
// The JavaScript diff it replaced is the frozen reference
// (DOCUMENTATION.md, "Rust ledger core").
//
// Never load a native Rust module into this process instead: a fault there
// would end the process that hosts the server and every session.
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';

/** The ABI this loader speaks; the module's `ledger_core_abi_version` must match. */
export const LEDGER_CORE_ABI_VERSION = 1;
/** Pair kinds, as in the module: equal, delete, insert. */
export const LEDGER_CORE_KINDS = Object.freeze(['equal', 'delete', 'insert']);
/**
 * Why a call failed; the thrown error's `code` is `ledger_core_<cause>`.
 * `missing`, `provenance`, `hash`, `compile` and `abi` are found when the
 * module is first loaded and hold for the loader's life; the others are per
 * call (`budget` and `input` refuse what the core does not model: a budget
 * that is not a safe integer, a text that is not a latin1 byte string).
 */
export const LEDGER_CORE_ERROR_CAUSES = Object.freeze([
  'missing', 'provenance', 'hash', 'compile', 'abi', 'instantiate', 'budget', 'input', 'memory', 'trap', 'status', 'result',
]);
const EXPORTS = Object.freeze(['ledger_core_abi_version', 'ledger_core_alloc', 'ledger_core_free', 'ledger_core_diff', 'ledger_core_free_result']);
// A latin1 byte string holds only code units 0x00-0xff.
const NOT_A_BYTE_STRING = /[^\x00-\xff]/;

/** The error a failure of the core throws: message and `code` `ledger_core_<cause>`, status 500. */
export function ledgerCoreError(cause, origin) {
  const code = `ledger_core_${cause}`;
  return Object.assign(new Error(code, origin === undefined ? undefined : { cause: origin }), { code, status: 500 });
}

/**
 * WebAssembly memory never shrinks, so an instance whose memory is larger than
 * this after a call is dropped and the next call instantiates the compiled
 * module again. Measured (two edits, ASCII, the largest case): a 32 KiB file
 * leaves 1.4 MiB, 256 KiB 3.7 MiB, 1 MiB 11.2 MiB, 8 MiB 81 MiB (R0: about
 * 110 MiB). 8 MiB keeps one instance for edits up to a few hundred KiB, the
 * common case, and never retains what a 1 MiB or larger call grew to.
 */
export const LEDGER_CORE_RETAINED_MEMORY_BYTES = 8 * 1024 * 1024;

const DEFAULT_MODULE = new URL('./native/ledger-core.wasm', import.meta.url);
const DEFAULT_PROVENANCE = new URL('./native/ledger-core.json', import.meta.url);

/**
 * A loader with its own module and instance. Paths resolve relative to this
 * file, which in the packaged app sits in the unpacked harness-runtime folder.
 */
export function createLedgerCore({ moduleUrl = DEFAULT_MODULE, provenanceUrl = DEFAULT_PROVENANCE } = {}) {
  let compiled = null; // WebAssembly.Module once loaded
  let failed = null; // a permanent cause once loading failed
  let instance = null; // { exports, memory }
  let instances = 0;

  /** The compiled module, or a permanent cause. Loaded once, synchronously, after its hash check. */
  const load = () => {
    if (compiled || failed) return failed;
    let bytes;
    try { bytes = readFileSync(moduleUrl); } catch { return (failed = 'missing'); }
    let provenance;
    try { provenance = JSON.parse(readFileSync(provenanceUrl, 'utf8')); } catch { return (failed = 'provenance'); }
    if (provenance?.schemaVersion !== 1 || typeof provenance.sha256 !== 'string' || !/^[0-9a-f]{64}$/.test(provenance.sha256)) return (failed = 'provenance');
    if (bytes.length !== provenance.bytes || createHash('sha256').update(bytes).digest('hex') !== provenance.sha256) return (failed = 'hash');
    try { compiled = new WebAssembly.Module(bytes); } catch { return (failed = 'compile'); }
    const exported = new Map(WebAssembly.Module.exports(compiled).map((entry) => [entry.name, entry.kind]));
    if (exported.get('memory') !== 'memory' || EXPORTS.some((name) => exported.get(name) !== 'function')) { compiled = null; return (failed = 'abi'); }
    return null;
  };

  /** The live instance, or a cause. A fresh one shares only the compiled module. */
  const current = () => {
    if (instance) return instance;
    let created;
    try { created = new WebAssembly.Instance(compiled, {}); } catch { return 'instantiate'; }
    let version;
    try { version = created.exports.ledger_core_abi_version(); } catch { return 'abi'; }
    if (version !== LEDGER_CORE_ABI_VERSION) { compiled = null; failed = 'abi'; return 'abi'; }
    instances += 1;
    instance = { exports: created.exports, memory: created.exports.memory };
    return instance;
  };

  /**
   * The edit script `mutationDiff(before, after, { budget })` produces, as a
   * Uint32Array of [kind, bytes, kind, bytes, ...]. `before` and `after` are
   * latin1 byte strings and `budget` a safe integer; anything else, and any
   * failure of the module, throws `ledger_core_<cause>`.
   */
  function diff(before, after, budget) {
    if (!Number.isSafeInteger(budget)) throw ledgerCoreError('budget');
    if (typeof before !== 'string' || typeof after !== 'string' || NOT_A_BYTE_STRING.test(before) || NOT_A_BYTE_STRING.test(after)) {
      throw ledgerCoreError('input');
    }
    const permanent = load();
    if (permanent) throw ledgerCoreError(permanent);
    const live = current();
    if (typeof live === 'string') throw ledgerCoreError(live);
    const { exports, memory } = live;
    const n = before.length, m = after.length;
    let a = 0, b = 0, result = 0, trapped = false;
    try {
      try {
        a = exports.ledger_core_alloc(n);
        b = a ? exports.ledger_core_alloc(m) : 0;
      } catch (error) { trapped = true; throw ledgerCoreError('trap', error); }
      if (!a || !b) throw ledgerCoreError('memory');
      // Allocation may have grown the memory: take the view afterwards.
      const view = Buffer.from(memory.buffer);
      if (view.write(before, a, n, 'latin1') !== n || view.write(after, b, m, 'latin1') !== m) throw ledgerCoreError('memory');
      try { result = exports.ledger_core_diff(a, n, b, m, budget); } catch (error) { trapped = true; throw ledgerCoreError('trap', error); }
      const words = new Uint32Array(memory.buffer);
      const base = result >>> 2;
      if (!result || result % 4 !== 0 || base + 2 > words.length) throw ledgerCoreError('result');
      if (words[base] !== 0) throw ledgerCoreError('status');
      const count = words[base + 1];
      if (base + 2 + 2 * count > words.length) throw ledgerCoreError('result');
      const pairs = words.slice(base + 2, base + 2 + 2 * count);
      // A script that does not cover both texts exactly is not trusted.
      let x = 0, y = 0;
      for (let index = 0; index < pairs.length; index += 2) {
        const kind = pairs[index], bytes = pairs[index + 1];
        if (kind > 2 || bytes === 0) throw ledgerCoreError('result');
        if (kind !== 2) x += bytes;
        if (kind !== 1) y += bytes;
      }
      if (x !== n || y !== m) throw ledgerCoreError('result');
      return pairs;
    } finally {
      if (trapped) instance = null;
      else if (instance === live) {
        try {
          if (result) exports.ledger_core_free_result(result);
          if (b) exports.ledger_core_free(b, m);
          if (a) exports.ledger_core_free(a, n);
        } catch { instance = null; }
        // Memory never shrinks: drop an instance past the cap so its memory is released.
        if (memory.buffer.byteLength > LEDGER_CORE_RETAINED_MEMORY_BYTES) instance = null;
      }
    }
  }

  /** What the loader holds, for tests and diagnostics. */
  const inspect = () => ({ loaded: Boolean(compiled), failed, instances, memoryBytes: instance ? instance.memory.buffer.byteLength : 0 });
  return { diff, inspect };
}

/** The process's loader for this thread, over the package's own module. */
export const ledgerCore = createLedgerCore();
/** `ledgerCore.diff`: the edit script as pairs; throws `ledger_core_<cause>` on any failure. */
export const ledgerCoreDiff = (before, after, budget) => ledgerCore.diff(before, after, budget);
