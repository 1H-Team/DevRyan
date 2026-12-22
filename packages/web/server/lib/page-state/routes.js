import { isDirectLocalRequest } from '../security/direct-local-request.js';
import { createPageStateStore } from './store.js';

const OWNER_HEADER = 'X-DevRyan-State-Owner';
const REFUSALS = {
  invalid: [400, 'Not a page state item'],
  'too-large': [413, 'The item is too large'],
  full: [413, 'The copy is full'],
};

/**
 * The signed-in user's page state copies. The user is `req.principal`, set by authentication; nothing in a request can
 * name another one. A page names the user whose state it holds, only so that one left open while another user signed in
 * is refused. Failures are answered without detail, which could carry private text or a path.
 */
export const registerPageStateRoutes = (app, { path, devryanDataDir }) => {
  const store = createPageStateStore({ root: path.join(devryanDataDir, 'page-state') });

  const respond = (action) => async (req, res) => {
    res.set('Cache-Control', 'no-store');
    const userId = req.principal?.id;
    if (typeof userId !== 'string' || !userId) return res.status(401).json({ error: 'Authentication required' });
    if (req.get(OWNER_HEADER) !== encodeURIComponent(userId)) {
      return res.status(409).json({ code: 'state_owner_changed', error: 'This page belongs to another user' });
    }
    try {
      return await action(req, res, userId);
    } catch (error) {
      console.error('[page-state] Request failed:', error?.code || error?.name || 'unknown');
      return res.status(500).json({ error: 'Page state is not available' });
    }
  };

  app.get('/api/page-state', respond(async (_req, res, userId) => res.json({ profiles: await store.profiles(userId) })));

  app.get('/api/page-state/:profile', respond(async (req, res, userId) => (
    res.json(await store.list(userId, req.params.profile)))));

  app.get('/api/page-state/:profile/item', respond(async (req, res, userId) => {
    const item = await store.read(userId, req.params.profile, req.query.key);
    return item ? res.json({ key: req.query.key, ...item }) : res.status(404).json({ error: 'Item not found' });
  }));

  app.post('/api/page-state/:profile', respond(async (req, res, userId) => {
    const { key, value, missed, order, origin } = req.body ?? {};
    const { status, order: current } = await store.write(userId, req.params.profile, { key, value, missed, order },
      { origin, local: isDirectLocalRequest(req) });
    if (status === 'stale') return res.status(412).json({ code: status, order: current });
    const refusal = REFUSALS[status];
    return refusal ? res.status(refusal[0]).json({ code: status, error: refusal[1] }) : res.status(204).end();
  }));
};
