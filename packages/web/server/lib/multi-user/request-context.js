import { AsyncLocalStorage } from 'node:async_hooks';

import { isLimitedPrincipal } from './path-translation.js';

const requestPrincipalStorage = new AsyncLocalStorage();

export const runWithRequestPrincipal = (principal, callback, context = {}) => (
  requestPrincipalStorage.run({ principal: principal || null, ...context }, callback)
);

export const getRequestPrincipal = () => requestPrincipalStorage.getStore()?.principal || null;

/** For handlers that only an administrator or local access may use, whatever a gate in front let through. */
export const requireUnlimitedAccess = (req, res, next) => (
  [req.principal, getRequestPrincipal()].some(isLimitedPrincipal)
    ? res.status(403).json({ error: 'Administrator access required' })
    : next()
);

export const getRequestAssignment = () => requestPrincipalStorage.getStore()?.assignment || null;
