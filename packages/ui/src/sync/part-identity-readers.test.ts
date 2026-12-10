import { describe, expect, test } from 'bun:test';
import { readdirSync, readFileSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

// The store shell keeps one `part` table whose members change in place, so a
// consumer that compares part maps, or reads the previous state's part records,
// sees no change (design 37 §3.2). Consumers ask `changedPartMessages`
// (part-change-hints.ts) instead. This test fails on any such reader.

const SOURCE = join(dirname(fileURLToPath(import.meta.url)), '..');
const STATE = '(?:state|next|previous|prev|prevState|previousState|nextState|current|snapshot|before|after|old|oldState|newState|draft|s)';
const RULES: { name: string; pattern: RegExp }[] = [
  { name: 'part maps compared by identity', pattern: new RegExp(`\\b${STATE}\\.part\\s*[!=]==|[!=]==\\s*${STATE}\\.part(?![\\w[?.])`) },
  { name: "a previous state's part records read", pattern: /\b(?:previous|prev|prevState|previousState|oldState|old|before)\.part\s*(?:\[|\)|,)/ },
  { name: 'a part map kept to compare with later', pattern: /\bbefore\w*\s*=\s*[^;{\n]*\.part\s*;?$/m },
];
// The two files that own the comparison: the hint writer of the event draft
// (its own copy against the state it copied) and the changed-keys API.
const OWNERS = new Set(['sync/event-batch.ts', 'sync/part-change-hints.ts']);

function readers(text: string): string[] {
  const found: string[] = [];
  text.split('\n').forEach((line, index) => {
    for (const rule of RULES) if (rule.pattern.test(line)) found.push(`${index + 1}: ${rule.name}: ${line.trim()}`);
  });
  return found;
}

function sources(directory: string): string[] {
  return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) return entry.name === 'node_modules' ? [] : sources(path);
    return /\.(ts|tsx)$/.test(entry.name) && !/\.test\.(ts|tsx)$/.test(entry.name) && !entry.name.endsWith('.d.ts') ? [path] : [];
  });
}

describe('part identity readers', () => {
  test('the detector catches each reader the changed-keys API replaced, and passes record selectors', () => {
    for (const reader of [
      'const hintedMessages = next.part !== previous.part ? getPartChangeHints(next.part, previous.part) : undefined;',
      'if (state.message !== previous.message || state.part !== previous.part) {',
      '&& next.part[messageID] !== previous.part[messageID]) { partsChanged = true; break; }',
      'const beforeParts = store.getState().part',
      'if (state.part === current.part) return',
    ]) expect(readers(reader)).not.toEqual([]);
    for (const selector of [
      'const parts = useStore((s) => s.part[messageID])',
      'observedParts.every(({ messageID, parts }) => state.part[messageID] === parts)',
      '&& prev.part?.id === next.part?.id;',
      'return areRenderRelevantPartsEqual([prev.part], [next.part])',
      'entry.part === next[index]?.part && entry.messageId === next[index]?.messageId',
      'const beforeParts = { ...store.getState().part }',
      'if (changedPartMessages(state, previous).size > 0) notify()',
    ]) expect(readers(selector)).toEqual([]);
  });

  test('no consumer in packages/ui compares part by identity', () => {
    const found: string[] = [];
    for (const path of sources(SOURCE)) {
      const name = relative(SOURCE, path);
      if (OWNERS.has(name)) continue;
      for (const reader of readers(readFileSync(path, 'utf8'))) found.push(`${name}:${reader}`);
    }
    expect(found).toEqual([]);
  });
});
