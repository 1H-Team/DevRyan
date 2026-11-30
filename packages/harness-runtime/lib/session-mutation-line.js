// The text form of the messages that cross the session mutation seam when the
// ledger is a process of its own (session-mutation-native.js): one JSON text
// per line (research file 28, section 2). Inside one process those messages
// travel by structured clone; over a pipe every value structured clone carries
// and JSON cannot is tagged, as the dual-run harness's codec tags it
// (scripts/ledger-dual-run/dual-run-codec.mjs, which the native ledger was
// proven against), so decode(encode(v)) is deep-equal to v:
//   { "$dr": "bytes", "base64": "..." }      Buffer / Uint8Array (decoded as Buffer)
//   { "$dr": "undefined" }                    undefined (array slot or member)
//   { "$dr": "number", "value": "NaN" }       NaN, Infinity, -Infinity, -0
//   { "$dr": "bigint" | "date" | "map" | "set", ... }   never at the seam; the native ledger refuses them (mutation_wire_type)
//   { "$dr": "escape", "value": {...} }       a plain object that itself has a "$dr" key
import { StringDecoder } from 'node:string_decoder';

const TAG = '$dr';
/** The longest line either side accepts; past it the stream is corrupt (the native ledger exits 70). */
export const MAX_LINE_CHARACTERS = 256 * 1024 * 1024;

export function encodeLineValue(value) {
  const visit = (item) => {
    if (item === undefined) return { [TAG]: 'undefined' };
    if (typeof item === 'number') {
      if (Number.isNaN(item) || !Number.isFinite(item) || Object.is(item, -0)) return { [TAG]: 'number', value: Object.is(item, -0) ? '-0' : String(item) };
      return item;
    }
    if (typeof item === 'bigint') return { [TAG]: 'bigint', value: item.toString() };
    if (item === null || typeof item !== 'object') {
      if (typeof item === 'function' || typeof item === 'symbol') throw Object.assign(new TypeError(`mutation_wire_type: a ${typeof item}`), { code: 'mutation_wire_type' });
      return item;
    }
    if (item instanceof Uint8Array) return { [TAG]: 'bytes', base64: Buffer.from(item.buffer, item.byteOffset, item.byteLength).toString('base64') };
    if (ArrayBuffer.isView(item) || item instanceof ArrayBuffer) throw Object.assign(new TypeError('mutation_wire_type: a typed array other than Uint8Array'), { code: 'mutation_wire_type' });
    if (item instanceof Date) return { [TAG]: 'date', value: item.getTime() };
    if (item instanceof Map) return { [TAG]: 'map', entries: [...item].map(([key, entry]) => [visit(key), visit(entry)]) };
    if (item instanceof Set) return { [TAG]: 'set', values: [...item].map(visit) };
    if (Array.isArray(item)) return Array.from(item, visit);
    const out = {};
    for (const [key, entry] of Object.entries(item)) out[key] = visit(entry);
    return Object.hasOwn(item, TAG) ? { [TAG]: 'escape', value: out } : out;
  };
  return visit(value);
}

export function decodeLineValue(value) {
  const visit = (item) => {
    if (item === null || typeof item !== 'object') return item;
    if (Array.isArray(item)) return item.map(visit);
    switch (item[TAG]) {
      case undefined: return Object.fromEntries(Object.entries(item).map(([key, entry]) => [key, visit(entry)]));
      case 'undefined': return undefined;
      case 'number': return item.value === '-0' ? -0 : Number(item.value);
      case 'bigint': return BigInt(item.value);
      case 'bytes': return Buffer.from(item.base64, 'base64');
      case 'date': return new Date(item.value);
      case 'map': return new Map(item.entries.map(([key, entry]) => [visit(key), visit(entry)]));
      case 'set': return new Set(item.values.map(visit));
      case 'escape': return Object.fromEntries(Object.entries(item.value).map(([key, entry]) => [key, visit(entry)]));
      default: throw Object.assign(new TypeError(`mutation_wire_type: unknown tag ${String(item[TAG])}`), { code: 'mutation_wire_type' });
    }
  };
  return visit(value);
}

/** One message as one line of text. */
export const encodeLine = (message) => `${JSON.stringify(encodeLineValue(message))}\n`;
export const decodeLine = (line) => decodeLineValue(JSON.parse(line));

/**
 * Splits a byte stream into lines: `onLine` gets each complete, non-empty
 * line without its newline; `onCorrupt` is called once if a line grows past
 * MAX_LINE_CHARACTERS, and nothing is delivered after it. Only the new text
 * of each chunk is searched, so a long line costs its length, not its square.
 */
export function lineReader(onLine, onCorrupt, maxCharacters = MAX_LINE_CHARACTERS) {
  const decoder = new StringDecoder('utf8');
  let pieces = [], pending = 0, corrupt = false;
  return (chunk) => {
    if (corrupt) return;
    let text = decoder.write(chunk);
    for (let index = text.indexOf('\n'); index !== -1; index = text.indexOf('\n')) {
      pieces.push(text.slice(0, index));
      text = text.slice(index + 1);
      const line = pieces.length === 1 ? pieces[0] : pieces.join('');
      pieces = [];
      pending = 0;
      if (line) onLine(line);
      if (corrupt) return;
    }
    if (!text) return;
    pending += text.length;
    if (pending > maxCharacters) { corrupt = true; pieces = []; onCorrupt?.(); return; }
    pieces.push(text);
  };
}
