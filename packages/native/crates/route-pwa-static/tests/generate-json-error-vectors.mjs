#!/usr/bin/env node
// Writes json-error-vectors.json beside it: texts JSON.parse refuses (and some it takes), each with the message of the
// SyntaxError Electron's Node's V8 throws (null when it parses; from any other Node this script runs itself again
// under Electron's Node, the server's runtime: scripts/ledger-native/reference-runtime.mjs), for tests/json_error_vectors.rs (src/json_error.rs). The
// texts are deterministic: hand-picked ones, then every one-unit deletion and cut of a few seeds, and insertions and replacements at every fourth unit.
//
//   node packages/native/crates/route-pwa-static/tests/generate-json-error-vectors.mjs
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { electronNodeRelaunch } from '../../../../../scripts/ledger-native/reference-runtime.mjs';

const relaunched = electronNodeRelaunch(fileURLToPath(import.meta.url));
if (relaunched !== null) process.exit(relaunched);

const HERE = path.dirname(fileURLToPath(import.meta.url));
const OUT = path.join(HERE, 'json-error-vectors.json');

const HAND = [
  '', '  \n', '{', '[', '{"a"', '{"a":', '[1,', '[1,]', 'tru', 'nul', 'falsey', 'tr"', 'nul1', 'f-', 'tr ue', '-', '-0', '-01', '-0.', '-0e', '01', '0x', '00', '1e+', '1E-5', '1.5e3x', '-Infinity',
  'undefined', 'NaN', 'Infinity', '[object Object]', ' NaN', 'NaN ', 'Undefined', '"\\', '"\\u', '"\\u12', '"\\u12G4"', '"\\x"', '"a\u0001b"', '"a\u001fb"', '"a\u007fb"', '"\ud800"', '"abc',
  ' {}', '{} ', '﻿{}', '😀', '"😀', 'x😀yyyyyyyyyyyyyyyyyyyyyyyyyy', 'yyyyyyyyyyyyyyyyyyyyyyyyyy😀x', '{"a":"b","c":"d","e":"f","g":"h"}z', ' [ 1 , 2 ] 3', '[-]', '[1e5.2]', '{"a" : 1, }',
  '\t\r\n x', '{"__proto__":1,,}', '[1,\r\n\r2 3]', '{\r\n"a":x}', '\r\r\n\n\r{"a" 1}', '{"version": 1, "icons": [] # comment here and more words}', '{"version": 1, "icons": [], "x": tru}',
  '{\n  "version": 1,\n  "icons": [\n    oops\n  ]\n}', '{"name": "é€😀", "version": 1, oops}', '[[[[[[[[[[1]]]]]]]]]', '[[[[[[[[[[1]]]]]]]]', '{"a":{"b":{"c":[}}}', '123456789012', '1234567890.', '12345678901e',
  '"\\uD83D\\uDE00"', '"\\uzzzz"', '{"a":1}}', '[1]]', '{"a"  :  1  ,  "b"  2}', '[1 , 2 ,]', '[,1]', '{,}', '{"a",1}', '{:1}', '{"a"::1}', ']', '}', ':', ',', '"\n"', '"\t"', '""""',
  `{"long":"${'x'.repeat(40)}"`, `{"long":"${'x'.repeat(40)}"}}`, `[${'1,'.repeat(30)}]`, 'abcdefghijklmnopqrstu', 'abcdefghijklmnopqrst', 'aaaaaaaaaabaaaaaaaaaa', 'aaaaaaaaaaabbbbbbbbbbbz',
];
const SEEDS = [
  '{"version": 1, "icons": [{"projectId": "p", "updatedAt": -1.5e+3, "ok": true, "no": false, "nil": null}]}',
  '[1, -0.5, 2e10, "s\\n\\u00e9", {"a": []}, {}]',
  '{"x":"\\"y\\\\","z":[true,false,null]}',
];
const INSERTS = ['x', ' ', '"', '\\', ',', ':', '}', ']', '{', '[', '-', '0', '.', 'e', '+', '\n', '\r', '\u0001', 'é', '\ud83d'];
const cases = new Set(HAND);
for (const seed of SEEDS) {
  cases.add(seed);
  for (let at = 0; at <= seed.length; at += 1) {
    if (at < seed.length) cases.add(seed.slice(0, at) + seed.slice(at + 1));
    cases.add(seed.slice(0, at));
    if (at % 4 !== 0) continue;
    for (const insert of INSERTS) {
      cases.add(seed.slice(0, at) + insert + seed.slice(at));
      if (at < seed.length) cases.add(seed.slice(0, at) + insert + seed.slice(at + 1));
    }
  }
}
const vectors = [...cases].map((text) => {
  try { JSON.parse(text); return [text, null]; } catch (error) { return [text, error.message]; }
});
fs.writeFileSync(OUT, `${JSON.stringify({ node: process.version, vectors })}\n`);
console.log(`${vectors.length} vectors (${vectors.filter(([, message]) => message !== null).length} refused) for ${process.version}`);
