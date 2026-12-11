import path from 'node:path';
import crypto from 'node:crypto';
import { changeError } from './session-changes-git.js';
import { changeKey } from './session-changes-store.js';
import { changedEntries, changeTreeEntries, equalEntry, makeChangeTree, safeChangePath } from './session-changes-snapshot.js';
import { sessionChangePatchFiles } from './session-changes-tools.js';

export const receiptPatchesKey = (id) => `receipt-patches/${id}`;
export const revisionSegmentsKey = (id, revision) => `segments/${changeKey(id)}/${revision}`;
export const revisionSegmentKey = (id, revision, file, index) =>
  `${revisionSegmentsKey(id, revision)}/${changeKey(file)}/${String(index).padStart(10, '0')}.json`;

const MODES = new Set(['100644', '100755', '120000']);
const byFile = (left, right) => left.file < right.file ? -1 : left.file > right.file ? 1 : 0;
const isObjectEntry = (value) => value !== null && typeof value === 'object'
  && /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(value.oid) && MODES.has(value.mode);

// Historical delivery can precede an earlier publication. Join only unique
// byte-and-mode boundaries; disconnected or branching histories stay segments.
export function foldSessionChange(previous, change, sessionID, publicationSequence) {
  const entry = previous ?? { chains: [], hasPatch: false, segmentCount: 0, sessions: new Set() };
  entry.sessions.add(sessionID); entry.segmentCount++;
  entry.hasPatch ||= Boolean(change.patchOID);
  if (!change.patchOID) {
    const left = entry.chains.filter(chain => equalEntry(chain.after, change.before)
      && !(publicationSequence !== undefined && chain.lastSequence !== undefined && chain.lastSequence >= publicationSequence));
    const right = entry.chains.filter(chain => equalEntry(chain.before, change.after)
      && !(publicationSequence !== undefined && chain.firstSequence !== undefined && chain.firstSequence <= publicationSequence));
    const joinsBackwards = left[0] && right[0] && left[0] !== right[0]
      && left[0].lastSequence !== undefined && right[0].firstSequence !== undefined
      && left[0].lastSequence >= right[0].firstSequence;
    if (left.length > 1 || right.length > 1 || joinsBackwards) entry.ambiguous = true;
    if (left.length <= 1 && right.length <= 1 && !joinsBackwards) {
      const before = left[0] ? left[0].before : change.before;
      const after = right[0] && right[0] !== left[0] ? right[0].after : change.after;
      entry.chains = entry.chains.filter(chain => chain !== left[0] && chain !== right[0]);
      entry.chains.push({ before, after, firstSequence: left[0]?.firstSequence ?? publicationSequence ?? right[0]?.firstSequence,
        lastSequence: right[0]?.lastSequence ?? publicationSequence ?? left[0]?.lastSequence });
    } else entry.chains.push({ before: change.before, after: change.after, firstSequence: publicationSequence, lastSequence: publicationSequence });
  }
  entry.reviewMode = entry.hasPatch || entry.ambiguous || entry.chains.length !== 1 ? 'segments' : 'net';
  entry.before = entry.reviewMode === 'net' ? entry.chains[0].before : previous ? previous.before : change.before;
  entry.after = entry.reviewMode === 'net' ? entry.chains[0].after : change.after;
  return entry;
}

// Most history replays repeat the same bounded array of native receipts. Hash
// their fields without creating a second serialized copy of the file contents
// so unchanged receipts do not launch Git processes or rewrite private trees.
export function receiptInputFingerprint(input) {
  if (!Array.isArray(input.files)) return null;
  const digest = crypto.createHash('sha256');
  const add = (value) => {
    if (typeof value?.byteStream?.[Symbol.asyncIterator] === 'function') digest.update(`stream:${value.sha256}:${value.mode}`);
    else if (Buffer.isBuffer(value?.bytes)) digest.update(`b${value.bytes.length}:${value.mode}:`).update(value.bytes);
    else if (typeof value === 'string') digest.update(`s${Buffer.byteLength(value)}:`).update(value);
    else digest.update(JSON.stringify(value ?? null));
    digest.update('\0');
  };
  add(input.complete !== false);
  if (input.publicationSequence !== undefined) { add('publicationSequence'); add(input.publicationSequence); }
  for (const file of input.files) {
    if (!file || typeof file !== 'object') return null;
    if (typeof file.path !== 'string' || typeof file.patch !== 'string'
      && (!Object.hasOwn(file, 'before') || !Object.hasOwn(file, 'after'))) return null;
    add(file.path); add(file.oldPath); add(file.patch); add(file.before); add(file.after);
  }
  return digest.digest('hex');
}

export function receiptPath(directory, inputDirectory, canonicalInputDirectory, file) {
  if (typeof file !== 'string' || !file || file.includes('\0')) throw changeError('unsupported_path');
  const absolute = path.isAbsolute(file) && file.startsWith(`${inputDirectory}${path.sep}`)
    ? path.resolve(canonicalInputDirectory, path.relative(inputDirectory, file)) : path.resolve(canonicalInputDirectory, file);
  const relative = path.relative(directory, absolute);
  if (!safeChangePath(relative)) throw changeError('unsupported_path');
  return relative;
}

/** Object entries are for trusted execution adapters that already stored raw
 * blobs. HTTP/tool metadata adapters supply only textual execution receipts. */
export async function storeSessionChangeReceipt(repo, input, existing, canonicalInputDirectory) {
  const beforeFiles = new Map(), afterFiles = new Map(), seen = new Set(), patches = [];
  const observations = { before: new Map(), after: new Map() };
  if (existing?.state === 'complete' && existing.evidence !== 'exact' && !existing.historical) {
    for (const side of ['before', 'after']) if (existing[side]) {
      for await (const [file, entry] of changeTreeEntries(repo, existing[side])) observations[side].set(file, entry);
    }
  }
  let explicitModes = true, matchesObservation = existing?.state === 'complete' && existing.evidence !== 'exact' && !existing.historical, count = 0;
  const content = async (value) => {
    if (value === null) return null;
    if (input.source === 'confined-execution' && typeof value?.byteStream?.[Symbol.asyncIterator] === 'function'
      && /^[a-f0-9]{64}$/.test(value.sha256 ?? '') && MODES.has(value.mode)) {
      return { oid: (await repo.run(['hash-object', '-w', '--stdin', '--no-filters'], { input: value.byteStream })).toString().trim(), mode: value.mode };
    }
    if (Buffer.isBuffer(value?.bytes) && MODES.has(value.mode) && input.source === 'confined-execution') {
      return { oid: (await repo.run(['hash-object', '-w', '--stdin', '--no-filters'], { input: value.bytes })).toString().trim(), mode: value.mode };
    }
    if (typeof value === 'string') {
      explicitModes = false;
      return { oid: (await repo.run(['hash-object', '-w', '--stdin', '--no-filters'], { input: value })).toString().trim(), mode: '100644' };
    }
    if (!isObjectEntry(value) || (await repo.run(['cat-file', '-t', value.oid])).toString().trim() !== 'blob') throw changeError('invalid_change_receipt', 400);
    return { oid: value.oid, mode: value.mode };
  };
  const resolve = (file) => receiptPath(repo.directory, input.directory, canonicalInputDirectory, file);
  for await (const file of input.files) {
    count++;
    const relative = resolve(file.path), oldPath = file.oldPath ? resolve(file.oldPath) : relative;
    if (seen.has(relative) || (oldPath !== relative && seen.has(oldPath))) throw changeError('invalid_change_receipt', 400);
    seen.add(relative); seen.add(oldPath);
    if (typeof file.patch === 'string') {
      const parsed = sessionChangePatchFiles(file.patch, file.path);
      if (parsed.length !== 1 || resolve(parsed[0].path) !== relative
        || (parsed[0].oldPath && resolve(parsed[0].oldPath) !== oldPath)) throw changeError('invalid_change_receipt', 400);
      const patchOID = (await repo.run(['hash-object', '-w', '--stdin', '--no-filters'], { input: file.patch })).toString().trim();
      const parsedOldPath = parsed[0].oldPath ? resolve(parsed[0].oldPath) : null;
      patches.push({ file: relative, oldPath: parsedOldPath, patchOID, additions: parsed[0].additions,
        deletions: parsed[0].deletions, status: parsed[0].status });
      explicitModes = false; matchesObservation = false;
      continue;
    }
    const before = await content(file.before), after = await content(file.after);
    if (!equalEntry(observations.before.get(oldPath), before) || !equalEntry(observations.after.get(relative), after)) matchesObservation = false;
    if (before) beforeFiles.set(oldPath, before);
    if (after) afterFiles.set(relative, after);
  }
  if (!count && input.source !== 'confined-execution') throw changeError('invalid_change_receipt', 400);
  let before = await makeChangeTree(repo, beforeFiles), after = await makeChangeTree(repo, afterFiles);
  const patchTree = patches.length ? await makeChangeTree(repo, patches.map((entry) => [`${changeKey(entry.file)}.patch`, { oid: entry.patchOID, mode: '100644' }])) : null;
  // UTF-16 code units, the same on every machine (decision D25; never the
  // locale's order, under which distinct names can compare equal).
  patches.sort(byFile);
  const complete = input.complete !== false;
  const publicationSequence = input.source === 'confined-execution' ? input.publicationSequence ?? existing?.publicationSequence : existing?.publicationSequence;
  if (publicationSequence !== undefined && (!Number.isSafeInteger(publicationSequence) || publicationSequence < 1)) throw changeError('invalid_change_receipt', 400);
  if (existing?.publicationSequence !== undefined && publicationSequence !== existing.publicationSequence) throw changeError('receipt_conflict', 409);
  if (existing?.evidence === 'exact') {
    const storedPatches = [];
    for await (const { value } of repo.db.entries(receiptPatchesKey(existing.id))) storedPatches.push(value);
    storedPatches.sort(byFile);
    // Compare content, including records written before completion was removed
    // from the fingerprint. A stale delivery must never downgrade evidence.
    const oldModesKnown = existing.restoreEvidence === true || existing.restoreVerified === true;
    const newModesKnown = explicitModes || matchesObservation;
    const sameBlobs = async (tree, files) => {
      let count = 0;
      for await (const [file, entry] of changeTreeEntries(repo, tree)) {
        if (files.get(file)?.oid !== entry.oid) return false;
        count++;
      }
      return count === files.size;
    };
    if (JSON.stringify(storedPatches) !== JSON.stringify(patches)
      || (existing.before !== before || existing.after !== after)
      && (oldModesKnown && newModesKnown || !await sameBlobs(existing.before, beforeFiles) || !await sameBlobs(existing.after, afterFiles))) {
      throw changeError('receipt_conflict', 409);
    }
    // Text receipts do not attest modes. A later trusted mode attestation may
    // strengthen the same bytes; subsequent textual replay preserves it.
    if (oldModesKnown || !newModesKnown) { before = existing.before; after = existing.after; }
    const receiptComplete = existing.receiptComplete !== false || complete;
    const restoreEvidence = oldModesKnown || newModesKnown;
    const restoreVerified = receiptComplete && !patches.length && restoreEvidence;
    if (existing.receiptComplete === receiptComplete && existing.restoreVerified === restoreVerified
      && oldModesKnown === restoreEvidence && existing.before === before && existing.after === after
      && existing.publicationSequence === publicationSequence) return null;
    return { ...existing, before, after, publicationSequence, hasChanges: before !== after || patches.some((entry) => entry.additions || entry.deletions || entry.status === 'renamed'),
      receiptFingerprint: changeKey(JSON.stringify({ before, after, patches })), receiptComplete, restoreEvidence, restoreVerified,
      receiptInputFingerprint: input.receiptInputFingerprint ?? null };
  }
  const id = changeKey(`${input.sessionID}\0${input.callID}`);
  for await (const { key } of repo.db.entries(receiptPatchesKey(id))) repo.db.remove(key);
  for (const entry of patches) repo.db.set(`${receiptPatchesKey(id)}/${changeKey(entry.file)}.json`, entry);
  return { ...existing, id, sessionID: input.sessionID, messageID: input.messageID, callID: input.callID,
    createdAt: existing?.createdAt ?? input.createdAt ?? Date.now(), state: 'complete', before, after, patchTree,
    hasChanges: before !== after || patches.some((entry) => entry.additions || entry.deletions || entry.status === 'renamed'),
    evidence: 'exact', publicationSequence, source: input.source ?? 'native-tool', tool: input.tool ?? null, receiptComplete: complete,
    receiptFingerprint: changeKey(JSON.stringify({ before, after, patches })), receiptInputFingerprint: input.receiptInputFingerprint ?? null,
    restoreEvidence: !patches.length && (explicitModes || matchesObservation),
    restoreVerified: complete && !patches.length && (explicitModes || matchesObservation),
    historical: input.historical === true, paths: null, errorCode: null };
}

export async function* exactSessionChanges(repo, op) {
  // Historical v1/v2 native receipts were already file-scoped, even when their
  // capture window overlapped. Snapshot-only records never acquire authority.
  if (op.evidence !== 'exact' && !op.historical) return;
  for await (const change of changedEntries(repo, op.before, op.after)) yield { ...change, beforeTree: op.before, afterTree: op.after };
  for await (const { value } of repo.db.entries(receiptPatchesKey(op.id))) yield { ...value, patchTree: op.patchTree };
}
