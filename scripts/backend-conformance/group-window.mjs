// Where a group's window opens, what the reach check probes, and the application table of a group composed after
// the feature routes (BH16). Pure functions over census entries and table entries, so the self-test
// (scripted.test.mjs) can run them alone; reach.mjs and composition-drift.mjs use them. Node built-ins only.

/**
 * Where the group's window opens in the census order: the first of its routes and (BH16) its own mounts. A group can
 * mount layers of its own (express.static, `app.use(...)` in a group file): every layer before the window is the
 * edge's or another registrar's, every layer from it on is the group's.
 */
export const firstOrder = ({ routes, mounts = [] }) => Math.min(...routes.map((entry) => entry.order), ...mounts.map((entry) => entry.order));

/** Methods a group route answers: its own, and HEAD for GET (the router runs GET routes for HEAD). */
export const requestMethods = (method) => (method === 'GET' ? ['GET', 'HEAD'] : method === 'ALL' ? ['GET', 'POST', 'PUT', 'DELETE', 'PATCH', 'OPTIONS'] : [method]);

/**
 * The probe requests of a group (`concrete(pattern, values)` fills a route pattern's parameters): each route that has
 * a path pattern, and each of the group's `reachProbes`, for what a regular expression route or a mount of the group
 * answers (paths no route pattern spells). A regular expression route is probed through `reachProbes` only.
 */
export const probesOf = (group, groupRoutes, values, concrete) => [
  ...groupRoutes.filter((route) => !String(route.path).startsWith('regex:')).flatMap((route) => requestMethods(route.method).map((method) => ({ method, url: concrete(route.path, values), route }))),
  ...(group.reachProbes ?? []).flatMap((url) => requestMethods('GET').map((method) => ({ method, url, route: { method: 'GET', path: `${url} (a reach probe of the group)` } }))),
];

/**
 * The application table's entries for a group composed by a later call than the feature routes (`slot`, the callee
 * text of the statement that registers it). `make(cls, step, item, reason)` makes an entry like `item` with another
 * class, step and reason; `before(routes)` is the reason of a not-applicable statement before the group. The slot's
 * statement becomes the group step; the feature routes call (the other groups' slot) and every layer after it but
 * before the slot become not applicable before the group (the reach check proves it); statements that touch no
 * request keep their class. Throws when no statement calls the slot. A slot before the feature routes (BH18: a registrar
 * application.js calls itself) makes the feature routes call not applicable after the group (`after`, its reason);
 * `slotReason` is the slot statement's reason.
 */
export function slottedEntries(entries, slot, { make, before, after = null, slotReason = 'the group slot: the startup pipeline, whose span up to the group\'s own call is the second table' }) {
  const at = entries.findIndex((item) => item.text.includes(`${slot}(`));
  if (at < 0) throw new Error(`composition: no statement of application.js calls the slot ${slot}`);
  return entries.map((item, index) => {
    if (index === at) return make('composed', 'group', item, slotReason);
    // BH18: a slot before the feature routes (a registrar application.js calls itself): the feature routes come after it.
    if (item.class === 'composed' && item.step === 'group' && index > at) {
      if (after === null) throw new Error(`composition: the slot ${slot} comes before the feature routes, and no reason for a statement after the group was given`);
      return make('not-applicable', null, item, after);
    }
    if (item.class === 'composed' && item.step === 'group') return make('not-applicable', null, item, before('the feature routes'));
    if (index < at && item.class === 'not-applicable' && item.reason.startsWith('registered after the group')) return make('not-applicable', null, item, before('its preview routes'));
    if (index < at && item.class === 'no-request' && item.reason.includes('after the group')) return make('no-request', null, item, item.reason.replace('after the group', 'before the group'));
    return item;
  });
}
