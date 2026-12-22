// How the harness reads one exchange the tap recorded (BH16): who answered it, and whether what the reference's
// group saw at its entry is the principal envelope a candidate is given. Node built-ins only (none), so the comparer's
// planted copies (compare-plants.full.test.mjs, scripted-plants.full.test.mjs) can carry it beside compare.mjs.
//
//   exchangeKind(tap)       'group', 'edge' or 'tail'. The tap says `group` when the group was entered; a request the
//                           group entered and passed on (`next()`, as express.static does for a method or a path it does
//                           not serve) that the tail stand-in then answered is the tail's: its answer is not the group's.
//   envelopeProblems(...)   each field of the envelope (ENVELOPE_FIELDS) against what the reference's group saw: the
//                           tap's entry (principal, originalUrl) and the host's reading of the request's context
//                           (assignment, peer, authorizationActive). `authorizationActive` is a boolean, or null where no
//                           principal is attached (a path off /api: no authorisation check exists to ask).
//   stackPage(bytes)        the final handler's error page with its frames replaced (rule stack), or null.
//   finalPage(tap)          whether the group passed an error on (`next(err)`, as serve-static does for a range it
//                           cannot satisfy) and Express's final handler answered: the page is the group's answer, so
//                           its headers as the final handler left them are what a candidate must give (pageHeader).
//   exchangeRegistration(tap)  the group registration that took the exchange last: the tap's `layers` (every group
//                           layer the request was dispatched to, in order) end with it; a mount that passed the request
//                           on to a route (express.static before the manifest route) is not the route's registration.
//   inGroupPackage(...)     whether a stack frame's file is in a package the group mounts as its own middleware (the
//                           tap: a header such a package sets is the group's, as express.static's are).

/** Who answered an exchange: the tap's kind, except that an exchange the group passed on to the tail is the tail's. */
export const exchangeKind = (tap) => (tap?.kind === 'group' && tap.tail === true ? 'tail' : tap?.kind ?? null);

/** The group registration that took an exchange last (the tap's last dispatched group layer), or the entry's. */
export function exchangeRegistration(tap) {
  const layers = Array.isArray(tap?.layers) ? tap.layers : [];
  return layers.length > 0 ? layers[layers.length - 1] : tap?.entry?.registration ?? null;
}

export const ENVELOPE_FIELDS = Object.freeze(['principal', 'assignment', 'peer', 'authorizationActive', 'originalUrl']);

/** What the reference's group saw of each envelope field at its entry; `undefined` where the record does not say. */
export function envelopeSeen(entry) {
  const context = entry?.context ?? null;
  const active = context && Object.hasOwn(context, 'authorizationActive') ? context.authorizationActive : undefined;
  return {
    principal: entry ? entry.principal ?? null : undefined,
    assignment: context && Object.hasOwn(context, 'assignment') ? context.assignment : undefined,
    peer: context && Object.hasOwn(context, 'peer') ? context.peer : undefined,
    authorizationActive: typeof active === 'boolean' || active === null ? active : undefined,
    originalUrl: entry ? entry.originalUrl : undefined,
  };
}

/** The envelope problems of one exchange (texts; empty when the reference confirms every field), or none without an envelope. */
export function envelopeProblems(armSeq, expected, target, entry) {
  if (!expected) return [];
  const problems = [];
  const same = (left, right) => JSON.stringify(left) === JSON.stringify(right);
  const seen = envelopeSeen(entry);
  const wanted = { ...expected, originalUrl: target };
  for (const field of ENVELOPE_FIELDS) {
    if (seen[field] === undefined) problems.push(`exchange ${armSeq}: the reference does not confirm the envelope's ${field} (its record carries no ${field})`);
    else if (!same(seen[field], wanted[field])) problems.push(`exchange ${armSeq}: the group saw ${field} ${JSON.stringify(seen[field]).slice(0, 300)}, the envelope says ${JSON.stringify(wanted[field]).slice(0, 300)}`);
  }
  const context = entry?.context ?? null;
  if (context && context.storePrincipalIsRequestPrincipal !== true) problems.push(`exchange ${armSeq}: the request-context store does not hold the request's principal`);
  return problems;
}

// ------------------------------------------------------------------ group packages
/** The package a file is in (the last node_modules segment's package, scoped or not), or null. */
export function packageOfFile(file, sep = '/') {
  const marker = `${sep}node_modules${sep}`;
  const index = String(file).lastIndexOf(marker);
  if (index < 0) return null;
  const rest = String(file).slice(index + marker.length).split(sep);
  return rest[0].startsWith('@') ? `${rest[0]}/${rest[1]}` : rest[0];
}
/** Whether a file is in one of `packages`: the packages a group mounts as its own middleware (groups.mjs `groupPackages`). */
export const inGroupPackage = (file, packages, sep = '/') => packages.length > 0 && packages.includes(packageOfFile(file, sep));

// ------------------------------------------------------------------ rule stack
// Express's final handler answers an error a layer passed on (`next(err)`) with an HTML page of the error's stack
// (NODE_ENV is not production): the error's own line, then one line per frame. The frames say how the process composed
// its layers, which no candidate shares; the error's line, the page around it and that there is a stack are the answer.
// Rule stack (compare.mjs) compares such a page with its frames replaced by STACK_MARK on both sides; any other body
// that prints a stack stays `body-has-stack` (the driver: unrecordable).
const STACK_PAGE = /^(<!DOCTYPE html>\n<html lang="en">\n<head>\n<meta charset="utf-8">\n<title>Error<\/title>\n<\/head>\n<body>\n<pre>[^<]*)((?:<br> &nbsp; &nbsp;at [^<]*)+)(<\/pre>\n<\/body>\n<\/html>\n)$/;
export const STACK_MARK = '<br> &nbsp; &nbsp;at (the frames: rule stack)';
/** The final handler's stack page with its frames replaced by STACK_MARK, or null when `bytes` is not such a page. */
export function stackPage(bytes) {
  if (!bytes) return null;
  const found = STACK_PAGE.exec(Buffer.from(bytes).toString('latin1'));
  return found ? Buffer.from(`${found[1]}${STACK_MARK}${found[3]}`, 'latin1') : null;
}

// ------------------------------------------------------------------ the final handler's page
/** Whether the group was entered and Express's final handler answered (the group passed an error on). */
export const finalPage = (tap) => tap?.kind === 'group' && tap.tail !== true && tap.answeredBy?.owner === 'edge' && tap.answeredBy.module === 'finalhandler';
/**
 * On a final-handler page, a header of the answer: its final value when the group or the final handler wrote it last
 * (a header the final handler removed has none), or null for a header neither wrote last.
 */
export function pageHeader(summary) {
  const owner = summary?.owner;
  if (!owner || summary.value === null || summary.value === undefined) return null;
  return owner.owner === 'group' || (owner.owner === 'edge' && owner.module === 'finalhandler') ? summary.value : null;
}
