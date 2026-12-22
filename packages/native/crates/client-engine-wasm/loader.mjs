// The JavaScript side of the client engine's WebAssembly binding (packages/native/DOCUMENTATION.md, "client-engine-wasm"):
// it instantiates the module, writes inputs into the module's input buffer, and keeps the mirror, the state as the UI
// reads it, up to date from the patches the module answers (src/patch.rs has the layout). The mirror keeps every
// object the engine kept: an unchanged message, part or map is the same JavaScript object after a patch, so
// selectors that compare by identity see no change. Nothing in the product loads this yet; the X6a measurement does.
//
//   const engine = await loadClientEngine(wasmBytes);
//   let state = engine.init(JSON.stringify(initialState));
//   state = engine.applyFrame(JSON.stringify(events), Date.now()) ?? state;

const KEEP = 0;
const UNDEFINED = 1;
const NULL = 2;
const FALSE = 3;
const TRUE = 4;
const NUMBER = 5;
const STR = 6;
const APPEND = 7;
const OBJ = 8;
const OBJ_PATCH = 9;
const DELETE = 10;
const ARR = 11;
const ARR_PATCH = 12;
const RUN = 13;
const ITEM = 14;
const OBJ_EDIT = 15;
const ARR_EDIT = 16;
const NONE = 0xffffffff;
const SHORT_TEXT = 24;

/** What the module refused or what it threw, with the module's own text. */
export class ClientEngineError extends Error {
  constructor(message, code) {
    super(message);
    this.name = 'ClientEngineError';
    this.code = code;
  }
}

/**
 * Instantiates the module (`bytes`: its contents) and returns the binding. Each call that changes the state answers
 * the new mirror, or `undefined` when the state the UI reads did not change. `stableSlices` names top-level slices
 * (`part`) whose object the mirror keeps across patches, changing its members in place: a reader that selects the
 * whole slice by identity then misses a change, so it is only for readers that select members (the X6a measurement's
 * `wasm-records` arm, a proposal for X6b).
 */
export async function loadClientEngine(bytes, { timing = false, stableSlices = [] } = {}) {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const api = instance.exports;
  const memory = api.memory;
  const encoder = new TextEncoder();
  // `ignoreBOM`: a text that starts with U+FEFF keeps it.
  const decoder = new TextDecoder('utf-8', { ignoreBOM: true });
  let bytesView = new Uint8Array(memory.buffer);
  let dataView = new DataView(memory.buffer);
  let mirror;
  let partKeys = [];
  let broken;
  const stable = new Set(stableSlices);
  // With `timing`, the time spent writing inputs, in the module, and reading patches (ms), for the measurement.
  const spent = { write: 0, call: 0, patch: 0, calls: 0, patchBytes: 0, byEntry: {} };
  const clock = timing ? () => performance.now() : () => 0;

  const names = new Map(Object.entries(api).map(([name, value]) => [value, name]));
  const count = (entry, ms) => {
    spent.call += ms;
    spent.calls += 1;
    const name = names.get(entry);
    const row = (spent.byEntry[name] ??= { calls: 0, ms: 0 });
    row.calls += 1;
    row.ms += ms;
  };

  const views = () => {
    if (bytesView.buffer !== memory.buffer) {
      bytesView = new Uint8Array(memory.buffer);
      dataView = new DataView(memory.buffer);
    }
  };

  const textAt = (from, count) => {
    views();
    return decoder.decode(bytesView.subarray(from, from + count));
  };

  /** Writes `text` as UTF-8 into the input buffer; the byte count. JSON text is always well formed. */
  const write = (text) => {
    const began = clock();
    const most = text.length * 3;
    const at = (api.dr_input(most) >>> 0);
    views();
    const written = encoder.encodeInto(text, bytesView.subarray(at, at + most)).written;
    spent.write += clock() - began;
    return written;
  };

  const call = (entry, ...args) => {
    if (broken) throw broken;
    let code;
    const began = clock();
    try {
      code = entry(...args);
      if (timing) count(entry, clock() - began);
    } catch (error) {
      // A trap: the module panicked (its hook kept the text) or ran out of memory; it is not used again.
      const length = (api.dr_panic_len() >>> 0);
      broken = new ClientEngineError(`the client engine stopped: ${length > 0 ? textAt((api.dr_panic_ptr() >>> 0), length) : error.message}`, 'trap');
      throw broken;
    }
    if (code === 1 || code === 2) throw new ClientEngineError(textAt((api.dr_error_ptr() >>> 0), (api.dr_error_len() >>> 0)), code === 1 ? 'threw' : 'refused');
    return code;
  };

  // The patch reader. `at` moves through the output buffer.
  let at = 0;
  const u32 = () => {
    const value = dataView.getUint32(at, true);
    at += 4;
    return value;
  };
  const text = () => {
    const header = u32();
    const count = header >>> 1;
    if (header & 1) {
      // UTF-16 units: a lone surrogate the UTF-8 path cannot carry.
      let out = '';
      for (let index = 0; index < count; index += 1) out += String.fromCharCode(dataView.getUint16(at + 2 * index, true));
      at += 2 * count;
      return out;
    }
    const from = at;
    at += count;
    if (count <= SHORT_TEXT) {
      let out = '';
      for (let index = from; index < at; index += 1) {
        const byte = bytesView[index];
        if (byte >= 0x80) return decoder.decode(bytesView.subarray(from, at));
        out += String.fromCharCode(byte);
      }
      return out;
    }
    return decoder.decode(bytesView.subarray(from, at));
  };

  const value = (old, depth) => {
    const tag = bytesView[at];
    at += 1;
    switch (tag) {
      case KEEP: return old;
      case UNDEFINED: return undefined;
      case NULL: return null;
      case FALSE: return false;
      case TRUE: return true;
      case NUMBER: {
        const number = dataView.getFloat64(at, true);
        at += 8;
        return number;
      }
      case STR: return text();
      case APPEND: return old + text();
      case OBJ: {
        const count = u32();
        const object = {};
        const before = old !== null && typeof old === 'object' ? old : undefined;
        for (let index = 0; index < count; index += 1) {
          const key = text();
          object[key] = value(before?.[key], depth + 1);
        }
        return object;
      }
      case OBJ_PATCH:
      case OBJ_EDIT: {
        const count = u32();
        // OBJ_EDIT: the engine changed this object in place, so the mirror's object changes in place too.
        const object = tag === OBJ_EDIT ? old : { ...old };
        for (let index = 0; index < count; index += 1) {
          const key = text();
          if (depth === 1) partKeys.push(key);
          if (bytesView[at] === DELETE) {
            at += 1;
            delete object[key];
          } else {
            object[key] = value(old[key], depth + 1);
          }
        }
        return object;
      }
      case ARR: {
        const count = u32();
        const array = [];
        for (let index = 0; index < count; index += 1) array.push(value(undefined, depth + 1));
        return array;
      }
      case ARR_PATCH:
      case ARR_EDIT: {
        const count = u32();
        let array = [];
        while (array.length < count) {
          const kind = bytesView[at];
          at += 1;
          if (kind === RUN) {
            const start = u32();
            const length = u32();
            if (array.length === 0) array = old.slice(start, start + length);
            else for (let index = start; index < start + length; index += 1) array.push(old[index]);
          } else if (kind === ITEM) {
            const from = u32();
            array.push(value(from === NONE ? undefined : old[from], depth + 1));
          } else {
            throw new ClientEngineError(`patch tag ${kind} inside a list`, 'patch');
          }
        }
        if (tag === ARR_EDIT) {
          old.length = array.length;
          for (let index = 0; index < array.length; index += 1) old[index] = array[index];
          return old;
        }
        return array;
      }
      default: throw new ClientEngineError(`patch tag ${tag}`, 'patch');
    }
  };

  /** Applies the output buffer's patch to the mirror: the new mirror, or `undefined` for an empty patch. */
  const applyPatch = () => {
    const length = (api.dr_output_len() >>> 0);
    if (length === 0) return undefined;
    const began = clock();
    views();
    at = (api.dr_output_ptr() >>> 0);
    const end = at + length;
    partKeys = [];
    const previous = mirror;
    mirror = previous === undefined ? value(undefined, 2) : patchState(previous);
    if (at !== end) throw new ClientEngineError(`the patch was read to ${at - (end - length)} of ${length} bytes`, 'patch');
    spent.patch += clock() - began;
    spent.patchBytes += length;
    return mirror;
  };

  // The top level: only the `part` slice's changed keys are collected (the part-change hints).
  const patchState = (previous) => {
    const tag = bytesView[at];
    if (tag !== OBJ_PATCH) return value(previous, 2);
    at += 1;
    const count = u32();
    const next = { ...previous };
    for (let index = 0; index < count; index += 1) {
      const key = text();
      if (bytesView[at] === DELETE) {
        at += 1;
        delete next[key];
      } else {
        const depth = key === 'part' ? 1 : 2;
        next[key] = stable.has(key) && (bytesView[at] === OBJ_PATCH || bytesView[at] === OBJ_EDIT) ? patchInPlace(previous[key], depth) : value(previous[key], depth);
      }
    }
    return next;
  };

  // A stable slice keeps its object: its changed members are replaced (by new objects, as everywhere else), added or
  // deleted in place, and `changedKeys()` names them. Only a reader that selects a member sees the change.
  const patchInPlace = (object, depth) => {
    at += 1;
    const count = u32();
    for (let index = 0; index < count; index += 1) {
      const key = text();
      if (depth === 1) partKeys.push(key);
      if (bytesView[at] === DELETE) {
        at += 1;
        delete object[key];
      } else {
        object[key] = value(object[key], depth + 1);
      }
    }
    return object;
  };

  return {
    /** A new engine state from JSON text; the mirror to start from. */
    init(stateText) {
      mirror = undefined;
      call(api.dr_init, write(stateText));
      return applyPatch();
    },
    /** One event of a flush (its JSON text). */
    apply(eventText, now) {
      call(api.dr_apply, write(eventText), now);
      return applyPatch();
    },
    /** The flush ended. */
    end() {
      call(api.dr_end);
      return applyPatch();
    },
    /** A whole flush, the events as one JSON array text. */
    applyFrame(eventsText, now) {
      call(api.dr_apply_frame, write(eventsText), now);
      return applyPatch();
    },
    /** An arriving event into the module's queue: `{ streaming, flushNow }`. */
    enqueue(eventText) {
      if (broken) throw broken;
      const length = write(eventText);
      const began = clock();
      const code = api.dr_enqueue(length);
      if (timing) count(api.dr_enqueue, clock() - began);
      if (code < 0) throw new ClientEngineError(textAt((api.dr_error_ptr() >>> 0), (api.dr_error_len() >>> 0)), code === -1 ? 'threw' : 'refused');
      return { streaming: (code & 1) === 1, flushNow: (code & 2) === 2 };
    },
    /** The module queue's flush. */
    flush(now) {
      call(api.dr_flush, now);
      return applyPatch();
    },
    queueLength() {
      return api.dr_queue_len();
    },
    /** `coalescePartDeltaValue(field, previous, incoming)`. */
    coalesce(field, previous, incoming) {
      call(api.dr_coalesce, write(JSON.stringify([field, previous, incoming])));
      views();
      at = (api.dr_output_ptr() >>> 0);
      return value(undefined, 2);
    },
    /** The reducer's slices as the engine holds them, as JSON text. */
    stateJson() {
      call(api.dr_state_json);
      return textAt((api.dr_output_ptr() >>> 0), (api.dr_output_len() >>> 0));
    },
    /** The `part` keys the last patch set or deleted (the part-change hints). */
    changedPartKeys() {
      return partKeys;
    },
    mirror() {
      return mirror;
    },
    /** With `timing`: `{ write, call, patch }` ms so far, the calls and the patch bytes. */
    timings() {
      return { ...spent, byEntry: Object.fromEntries(Object.entries(spent.byEntry).map(([name, row]) => [name, { ...row }])) };
    },
    /** The module's linear memory in bytes (it never shrinks). */
    memoryBytes() {
      return memory.buffer.byteLength;
    },
    free() {
      api.dr_free();
      mirror = undefined;
    },
  };
}
