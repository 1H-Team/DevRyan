import fs from 'node:fs/promises';
import path from 'node:path';

export const isPathContained = (root, candidate) => {
  const relative = path.relative(path.resolve(root), path.resolve(candidate));
  return relative === '' || (!relative.startsWith('..') && !path.isAbsolute(relative));
};

export const resolveAssignmentForValue = (principal, value, { allowInternal = true } = {}) => {
  const input = typeof value === 'string' ? value.trim() : '';
  if (!input) return null;
  const assignments = principal?.assignments || [];
  return assignments.find((entry) => (
    input === entry.publicDirectory
    || input.startsWith(`${entry.publicDirectory}/`)
    || (allowInternal && (
      input === entry.repositoryPath
      || (input.startsWith(`${entry.repositoryPath}${path.sep}`) && isPathContained(entry.repositoryPath, input))
      || input === entry.worktreeContainerPath
      || (entry.worktreeContainerPath
        && input.startsWith(`${entry.worktreeContainerPath}${path.sep}`)
        && isPathContained(entry.worktreeContainerPath, input))
    ))
  )) || null;
};

const resolveCanonicalPathFromNearestExistingAncestor = async (value) => {
  let current = path.resolve(value);
  const missing = [];
  while (true) {
    try {
      const canonicalAncestor = await fs.realpath(current);
      return path.join(canonicalAncestor, ...missing);
    } catch (error) {
      if (error?.code !== 'ENOENT') return null;
      const parent = path.dirname(current);
      if (parent === current) return null;
      missing.unshift(path.basename(current));
      current = parent;
    }
  }
};

const resolveCanonicalManagedPath = async (assignment, candidate) => {
  const lexicalCandidate = path.resolve(candidate);
  const lexicalRoot = [assignment.repositoryPath, assignment.worktreeContainerPath]
    .filter((value) => typeof value === 'string' && value.trim())
    .map((value) => path.resolve(value))
    .find((root) => isPathContained(root, lexicalCandidate));
  if (!lexicalRoot) return null;
  const canonicalRoot = await resolveCanonicalPathFromNearestExistingAncestor(lexicalRoot);
  if (!canonicalRoot) return null;
  const canonicalCandidate = await resolveCanonicalPathFromNearestExistingAncestor(lexicalCandidate);
  if (!canonicalCandidate) return null;
  return isPathContained(canonicalRoot, canonicalCandidate) ? canonicalCandidate : null;
};

/** A person confined to assigned projects. Administrators and local access are not. */
export const isLimitedPrincipal = (principal) => principal?.scope === 'managed' && principal.role !== 'admin';

/**
 * Whether the folder this text names now, links followed, lies in the person's
 * assignments. Ask it about the text that is used, after its last change.
 */
export const isDirectoryAllowed = async (principal, directory) => {
  if (!isLimitedPrincipal(principal)) return true;
  const target = await resolveCanonicalPathFromNearestExistingAncestor(directory);
  if (!target) return false;
  for (const assignment of principal.assignments || []) {
    for (const root of [assignment?.repositoryPath, assignment?.worktreeContainerPath]) {
      if (typeof root !== 'string' || !path.isAbsolute(root)) continue;
      const canonicalRoot = await resolveCanonicalPathFromNearestExistingAncestor(root);
      if (canonicalRoot && isPathContained(canonicalRoot, target)) return true;
    }
  }
  return false;
};

// Administrators retain host-wide path access: any absolute host path passes through,
// canonicalized best-effort against the nearest existing ancestor.
export const resolveAdminPassThroughPath = async (value) => {
  const input = typeof value === 'string' ? value.trim() : '';
  if (!input || !path.isAbsolute(input)) return null;
  return resolveCanonicalPathFromNearestExistingAncestor(input);
};

/** Whether nothing that trims this text later makes it name another place. */
const isTrimmed = (value) => typeof value === 'string' && value === value.trim();

/**
 * The real path of `value`, or null when the person has no right to it. Code
 * behind this check trims paths, and the trimmed text is another path that
 * nobody checked. So for a limited person neither the text that came nor the
 * path that is handed on may start or end with white space.
 */
export const translateDirectoryValue = async (principal, value) => {
  if (!isLimitedPrincipal(principal)) return translateDirectoryText(principal, value);
  const translated = isTrimmed(value) ? await translateDirectoryText(principal, value) : null;
  return isTrimmed(translated) ? translated : null;
};

const translateDirectoryText = async (principal, value) => {
  const assignment = resolveAssignmentForValue(principal, value);
  if (!assignment) {
    if (principal?.role === 'admin') return resolveAdminPassThroughPath(value);
    return null;
  }
  const input = String(value);
  let candidate;
  if (input === assignment.publicDirectory) {
    candidate = assignment.repositoryPath;
  } else if (input.startsWith(`${assignment.publicDirectory}/`)) {
    candidate = path.resolve(
      assignment.repositoryPath,
      input.slice(assignment.publicDirectory.length + 1).split('/').join(path.sep),
    );
  } else if (path.isAbsolute(input) && (
    isPathContained(assignment.repositoryPath, input)
    || (assignment.worktreeContainerPath && isPathContained(assignment.worktreeContainerPath, input))
  )) {
    candidate = input;
  } else {
    return null;
  }

  const translated = await resolveCanonicalManagedPath(assignment, candidate);
  if (translated) return translated;
  if (principal?.role === 'admin') return resolveAdminPassThroughPath(candidate);
  return null;
};

// The OpenCode SDK percent-encodes scoped directory headers. Preserve raw
// paths first so a legitimate directory containing percent sequences is not
// reinterpreted, then accept exactly one decoded form through the same
// canonical containment checks.
export const translateDirectoryHeaderValue = async (principal, value) => {
  const input = typeof value === 'string' ? value : '';
  if (!input) return null;

  let decoded = null;
  try {
    decoded = decodeURIComponent(input);
  } catch {
    // Not encoded: only the raw text can name a directory.
  }
  // Readers of the header decode it once more, so both forms must hold.
  if (isLimitedPrincipal(principal) && decoded !== null && !isTrimmed(decoded)) return null;

  const rawTranslation = await translateDirectoryValue(principal, input);
  if (rawTranslation) return rawTranslation;

  if (decoded === null || decoded === input) return null;
  return translateDirectoryValue(principal, decoded);
};

export const publicizeValue = (principal, value) => {
  if (typeof value === 'string') {
    for (const assignment of principal?.assignments || []) {
      if (value === assignment.repositoryPath) return assignment.publicDirectory;
      if (value.startsWith(`${assignment.repositoryPath}${path.sep}`)) {
        return `${assignment.publicDirectory}/${value.slice(assignment.repositoryPath.length + 1).split(path.sep).join('/')}`;
      }
    }
    return value;
  }
  if (Array.isArray(value)) return value.map((entry) => publicizeValue(principal, entry));
  if (value && typeof value === 'object') {
    const next = {};
    for (const [key, entry] of Object.entries(value)) {
      if (['repositoryPath', 'worktreeContainerPath'].includes(key)) continue;
      next[key] = publicizeValue(principal, entry);
    }
    return next;
  }
  return value;
};
