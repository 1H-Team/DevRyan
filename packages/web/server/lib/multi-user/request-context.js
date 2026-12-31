import { AsyncLocalStorage } from 'node:async_hooks';

import { isLimitedPrincipal } from './path-translation.js';
import { canEditSettingsPage } from './policy.js';

const requestPrincipalStorage = new AsyncLocalStorage();

export const runWithRequestPrincipal = (principal, callback, context = {}) => (
  requestPrincipalStorage.run({ principal: principal || null, ...context }, callback)
);

export const getRequestPrincipal = () => requestPrincipalStorage.getStore()?.principal || null;

/** The person of a request, when they are limited to their own projects and sessions; null for anybody else. */
export const getLimitedPrincipal = (req) => [req.principal, getRequestPrincipal()].find(isLimitedPrincipal) ?? null;

/** For handlers that only an administrator or local access may use, whatever a gate in front let through. */
export const requireUnlimitedAccess = (req, res, next) => (
  getLimitedPrincipal(req)
    ? res.status(403).json({ error: 'Administrator access required' })
    : next()
);

/** For handlers behind a settings page: an administrator, local access, or a limited person with edit access to that page. */
export const requireSettingsPageEdit = (page) => (req, res, next) => (
  [req.principal, getRequestPrincipal()].some((principal) => isLimitedPrincipal(principal) && !canEditSettingsPage(principal, page))
    ? res.status(403).json({ error: `Edit access to ${page} settings is disabled by policy` })
    : next()
);

export const getRequestAssignment = () => requestPrincipalStorage.getStore()?.assignment || null;
