import crypto from 'node:crypto';
import { execFile, spawn } from 'node:child_process';
import { once } from 'node:events';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { createMultiUserRuntime as createMultiUserRuntimeNative } from './runtime.js';
import { normalizeRolePolicy } from './policy.js';
import express from 'express';
import request from '../../test-supertest.js';
import { registerConfigEntityRoutes } from '../opencode/config-entity-routes.js';
import { createNativeConsumerFixture } from '../opencode/test-native-consumer-client.js';
import { createSessionVault } from './vault.js';
import { createRecordStore } from '@devryan/harness-runtime';
import { registerGitRoutes } from '../git/routes.js';
import { configureWorktreeBootstrapRuntime, getOpenCodeDataPath, getRangeDiff } from '../git/service.js';
import { createDotenvVisibilityMiddleware } from './dotenv-visibility.js';
import { getRequestPrincipal, runWithRequestPrincipal } from './request-context.js';
import { createOpenCodeClient } from '../opencode/opencode-client/index.js';
import { registerQuestionRoutes } from '../opencode/question-routes.js';
import { registerAgentRuntimeWarmupRoute } from '../opencode/agent-runtime-warmup.js';
import { registerFsRoutes } from '../fs/routes.js';
import { registerManagedOrchestrationRoutes } from '../orchestration/routes.js';
import { createWebManagedOrchestrationRuntime } from '../orchestration/runtime.js';
import { createNativeAuthorization } from '../opencode/runtime-host/native-authorization.js';
import { createOpenCodeV2FacadeRouter } from '../opencode/v2/facade-routes.js';

const execFileAsync = promisify(execFile);

const git = async (cwd, ...args) => {
  await execFileAsync('git', args, { cwd });
};

const createGitRepo = async () => {
  const repoRoot = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-managed-repo-'));
  temporaryDirectories.push(repoRoot);
  await git(repoRoot, 'init', '-b', 'main');
  await git(repoRoot, 'config', 'user.name', 'DevRyan Test');
  await git(repoRoot, 'config', 'user.email', 'devryan@example.test');
  await fs.writeFile(path.join(repoRoot, 'README.md'), 'test\n');
  await git(repoRoot, 'add', 'README.md');
  await git(repoRoot, 'commit', '-m', 'test: init');
  return fs.realpath(repoRoot);
};

const createIntegrateWorktree = async (repoRoot) => {
  const worktreePath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-integrate-'));
  temporaryDirectories.push(worktreePath);
  await fs.rm(worktreePath, { recursive: true, force: true });
  await git(repoRoot, 'worktree', 'add', '--detach', worktreePath);
  return fs.realpath(worktreePath);
};

const registerAdminRoutes = (harness, extras = {}) => {
  const handlers = new Map();
  const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete', 'use'].map((method) => [
    method,
    (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
  ]));
  harness.runtime.registerRoutes(app, extras);
  return handlers;
};

const createMultiUserRuntime = async (options) => {
  const runtime = await createMultiUserRuntimeNative(options);
  const registerRoutes = runtime.registerRoutes;
  runtime.registerRoutes = (app, dependencies = {}) => registerRoutes({ ...app, use: app.use ?? (() => {}),
    get: (route, ...handlers) => {
      app.get(route, ...handlers);
      if (route === '/api/experimental/session') {
        // This existing route joins the registration-time reconciliation before
        // fixture deletion. dispose drains other owners, not this Git writer.
        fixtureReconciliationDrains.push(() => handlers.at(-1)({
          principal: { scope: 'managed', id: USER_IDS.developer }, query: {},
        }, makeResponse(), vi.fn()));
      }
    },
  }, {
    ...dependencies, openCodeClient: dependencies.openCodeClient ?? createNativeConsumerFixture({ readFixture: options.fetchImpl }),
  });
  return runtime;
};

const domainClient = (harness) => {
  const client = createNativeConsumerFixture({ readFixture: harness.fetchImpl });
  const list = client.sessions.list;
  client.sessions.list = async (query = {}, options) => (await list(query, options))
    .filter((session) => query.archived === undefined || Boolean(session.time?.archived) === query.archived);
  return client;
};

const USER_IDS = {
  developer: '11111111-1111-4111-8111-111111111111',
  admin: '22222222-2222-4222-8222-222222222222',
};

const fixtureProfile = (role, overrides = {}) => ({
  id: USER_IDS[role],
  email: `${role}@example.test`,
  display_name: role === 'developer' ? 'Test Developer' : 'Test Administrator',
  role,
  status: 'active',
  github_account_id: null,
  account_kind: 'agent_test',
  ...overrides,
});

const fixtureGitHubAccount = (accountId, login = accountId) => ({
  accountId,
  accessToken: `token-${accountId}`,
  scope: 'repo read:user',
  current: false,
  user: { login, id: accountId === 'account-a' ? 101 : 202, name: `${login} Name`, email: `${login}@example.test` },
});

const jsonResponse = (payload = [], status = 200) => new Response(JSON.stringify(payload), {
  status,
  headers: { 'Content-Type': 'application/json' },
});

const makeRequest = ({
  body = {},
  cookie = '',
  loopback = true,
  method = 'GET',
  path: requestPath = '/',
  csrf = false,
} = {}) => ({
  body,
  method,
  path: requestPath,
  url: requestPath,
  headers: {
    host: loopback ? '127.0.0.1:3000' : 'devryan.example',
    cookie,
    'user-agent': 'DevRyan auth test',
    ...(csrf ? { 'x-devryan-csrf': '1' } : {}),
  },
  ip: loopback ? '127.0.0.1' : '203.0.113.8',
  secure: false,
  socket: { remoteAddress: loopback ? '127.0.0.1' : '203.0.113.8' },
});

const makeResponse = () => {
  const headers = new Map();
  const listeners = new Map();
  return {
    statusCode: 200,
    payload: null,
    locals: {},
    status(code) {
      this.statusCode = code;
      return this;
    },
    json(payload) {
      this.payload = payload;
      for (const listener of listeners.get('finish') || []) listener();
      return this;
    },
    send(payload) {
      this.payload = payload;
      for (const listener of listeners.get('finish') || []) listener();
      return this;
    },
    getHeader(name) {
      return headers.get(String(name).toLowerCase());
    },
    setHeader(name, value) {
      headers.set(String(name).toLowerCase(), value);
    },
    once(event, listener) {
      const values = listeners.get(event) || [];
      values.push(listener);
      listeners.set(event, values);
      return this;
    },
  };
};

const sessionCookie = (response) => {
  const header = response.getHeader('set-cookie');
  const values = Array.isArray(header) ? header : [header];
  const value = values.find((entry) => String(entry).startsWith('oc_app_session='));
  return String(value || '').split(';')[0];
};

const deferred = () => {
  let resolve;
  const promise = new Promise((resolvePromise) => {
    resolve = resolvePromise;
  });
  return { promise, resolve };
};

const waitForCondition = async (predicate) => {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    if (predicate()) return;
    await new Promise((resolve) => setImmediate(resolve));
  }
  throw new Error('Timed out waiting for test condition');
};

const temporaryDirectories = [];
const activeRuntimes = [];
const fixtureReconciliationDrains = [];

afterEach(async () => {
  await Promise.all(fixtureReconciliationDrains.splice(0).map((drain) => drain()));
  vi.restoreAllMocks();
  await Promise.all(activeRuntimes.splice(0).map((runtime) => runtime.authController.dispose()));
  await Promise.all(temporaryDirectories.splice(0).map((directory) => (
    fs.rm(directory, { recursive: true, force: true })
  )));
});

const createHarness = async ({
  profiles = [fixtureProfile('developer'), fixtureProfile('admin')],
  signedInRole = 'developer',
  tokenExpiresAt = Math.floor(Date.now() / 1000) + 3600,
  projects = [],
  accessRows = [],
  branchRows = [],
  ownershipRows = [],
  openCodeSessions = [],
  activityRows = [],
  githubAccounts = [],
  userPolicies = [],
  githubUniqueViolationAccountId = null,
  missingGithubAccountColumn = false,
  missingGithubReassignmentFunction = false,
  missingAnalyticsRetentionFunctions = false,
  activityPurgeResult = { deletedCount: 0, protectedCount: 0 },
  userActivityPurgeResult = { complete: true, deletedCount: 0, remainingCount: 0 },
  dependencyUnavailableAtStartup = false,
  dependencyFailureStatusAtStartup = 0,
  localOwnershipRows = [],
  onManagedProjectMetadataChanged = vi.fn(),
  onManagedSessionOwnershipCommitted = vi.fn(),
  onScheduledTaskAccessChanged = vi.fn(),
  ownershipWriteFailures = 0,
  ownershipWriteGate = null,
  ownershipAnswersLost = 0,
  childOwnershipRetry = {},
} = {}) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-runtime-auth-'));
  temporaryDirectories.push(directory);
  await fs.writeFile(path.join(directory, 'supabase.json'), JSON.stringify({
    url: 'https://project.supabase.test',
    publishableKey: 'sb_publishable_public',
    secretKey: 'sb_secret_private',
  }), { mode: 0o600 });
  if (localOwnershipRows.length > 0) {
    const ownershipDirectory = path.join(directory, 'multi-user');
    await fs.mkdir(ownershipDirectory, { recursive: true, mode: 0o700 });
    await fs.writeFile(
      path.join(ownershipDirectory, 'session-ownership.json'),
      JSON.stringify({ version: 1, rows: localOwnershipRows }),
      { mode: 0o600 },
    );
  }

  const sessions = new Map();
  const auditEvents = [];
  let appSessionUnavailable = false;
  let refreshUnavailable = false;
  let ownershipArchiveUnavailable = false;
  let openCodeDeleteUnavailable = false;
  let dependencyUnavailable = dependencyUnavailableAtStartup;
  let remainingOwnershipWriteFailures = ownershipWriteFailures;
  let ownershipWriteAttemptCount = 0;
  let openCodeSessionCreateCount = 0;
  let mintedEmail = '';
  const authUserUpdates = [];
  const analyticsRetentionLocks = new Map();
  const openCodeDeleteRequests = [];
  const mutableProfiles = profiles.map((profile) => ({ ...profile }));
  const mutableOwnershipRows = ownershipRows.map((row) => ({ ...row }));
  const mutableOpenCodeSessions = openCodeSessions.map((session) => structuredClone(session));
  const mutableActivityRows = activityRows.map((row) => structuredClone(row));
  const mutableUserPolicies = userPolicies.map((row) => structuredClone(row));
  const mutableAccessRows = accessRows;
  const mutableBranchRows = branchRows;
  const projectsById = new Map(projects.map((project) => [project.id, { ...project }]));
  const githubAccountsById = new Map(githubAccounts.map((account) => [account.accountId, structuredClone(account)]));

  const profileById = (id) => mutableProfiles.find((profile) => profile.id === id) || null;
  const fetchImpl = vi.fn(async (input, init = {}) => {
    const url = new URL(String(input));
    const method = init.method || 'GET';
    const body = init.body ? JSON.parse(String(init.body)) : null;

    if (url.hostname === 'opencode.test') {
      if (url.pathname === '/session') {
        if (method === 'POST') {
          openCodeSessionCreateCount += 1;
          const session = {
            id: `created-session-${openCodeSessionCreateCount}`,
            title: body?.title || `New session - ${new Date().toISOString()}`,
            directory: url.searchParams.get('directory') || '',
            ...(body?.parentID ? { parentID: body.parentID } : {}),
            time: { created: Date.now(), updated: Date.now() },
          };
          mutableOpenCodeSessions.push(session);
          return jsonResponse(session);
        }
        return jsonResponse(mutableOpenCodeSessions);
      }
      if (url.pathname === '/experimental/session') {
        const archived = url.searchParams.get('archived') === 'true';
        const rawCursor = url.searchParams.get('cursor');
        const cursor = rawCursor === null ? null : Number(rawCursor);
        const limit = Math.max(1, Number(url.searchParams.get('limit') || 100));
        const filtered = mutableOpenCodeSessions
          .filter((session) => Boolean(session.time?.archived) === archived)
          .filter((session) => cursor === null || !Number.isFinite(cursor) || Number(session.time?.updated) < cursor)
          .sort((left, right) => Number(right.time?.updated || 0) - Number(left.time?.updated || 0));
        const page = filtered.slice(0, limit);
        const headers = { 'Content-Type': 'application/json' };
        if (filtered.length > page.length && page.length > 0) {
          headers['X-Next-Cursor'] = String(page[page.length - 1].time.updated);
        }
        return new Response(JSON.stringify(page), { status: 200, headers });
      }
      if (url.pathname === '/session/status') {
        return jsonResponse(Object.fromEntries(mutableOpenCodeSessions.map((session) => [
          session.id,
          session.status || { type: 'idle' },
        ])));
      }
      const forkMatch = url.pathname.match(/^\/session\/([^/]+)\/fork$/);
      if (forkMatch && method === 'POST') {
        const source = mutableOpenCodeSessions.find((session) => session.id === decodeURIComponent(forkMatch[1]));
        if (!source) return jsonResponse({ message: 'not found' }, 404);
        const fork = { ...structuredClone(source), id: `forked-${source.id}`, time: { created: Date.now(), updated: Date.now() } };
        mutableOpenCodeSessions.push(fork);
        return jsonResponse(fork);
      }
      const sessionMatch = url.pathname.match(/^\/session\/([^/]+)$/);
      if (sessionMatch) {
        const sessionId = decodeURIComponent(sessionMatch[1]);
        const index = mutableOpenCodeSessions.findIndex((session) => session.id === sessionId);
        if (method === 'DELETE') {
          openCodeDeleteRequests.push({ sessionId, url: url.toString() });
        }
        if (index < 0) return jsonResponse({ message: 'not found' }, 404);
        if (method === 'DELETE') {
          if (openCodeDeleteUnavailable) return jsonResponse({ message: 'delete unavailable' }, 503);
          mutableOpenCodeSessions.splice(index, 1);
          return jsonResponse(true);
        }
        if (method === 'PATCH') {
          mutableOpenCodeSessions[index] = {
            ...mutableOpenCodeSessions[index],
            ...body,
            time: { ...mutableOpenCodeSessions[index].time, ...body?.time },
          };
        }
        return jsonResponse(mutableOpenCodeSessions[index]);
      }
      return jsonResponse({ message: 'not found' }, 404);
    }

    if (dependencyUnavailable) {
      const error = new TypeError('fetch failed');
      error.cause = Object.assign(new Error(`getaddrinfo ENOTFOUND ${url.hostname}`), { code: 'ENOTFOUND' });
      throw error;
    }
    if (dependencyFailureStatusAtStartup > 0) {
      return jsonResponse({ message: 'invalid control-plane configuration' }, dependencyFailureStatusAtStartup);
    }

    if (url.pathname === '/auth/v1/token') {
      if (url.searchParams.get('grant_type') === 'refresh_token' && refreshUnavailable) {
        return jsonResponse({ message: 'identity temporarily unavailable' }, 503);
      }
      const profile = fixtureProfile(signedInRole);
      return jsonResponse({
        access_token: 'access-token',
        refresh_token: 'refresh-token',
        expires_at: tokenExpiresAt,
        user: { id: profile.id, email: profile.email },
      });
    }
    if (url.pathname === '/auth/v1/admin/generate_link') {
      mintedEmail = body.email;
      return jsonResponse({ properties: { hashed_token: 'agent-test-token' } });
    }
    if (url.pathname === '/auth/v1/verify') {
      const profile = profiles.find((candidate) => candidate.email === mintedEmail);
      return jsonResponse({
        access_token: 'agent-access-token',
        refresh_token: 'agent-refresh-token',
        expires_at: Math.floor(Date.now() / 1000) + 3600,
        user: { id: profile?.id, email: profile?.email },
      });
    }
    const authUserMatch = url.pathname.match(/^\/auth\/v1\/admin\/users\/([^/]+)$/);
    if (authUserMatch && method === 'PUT') {
      authUserUpdates.push({ userId: decodeURIComponent(authUserMatch[1]), changes: body });
      return jsonResponse({ id: decodeURIComponent(authUserMatch[1]) });
    }
    if (url.pathname === '/rest/v1/rpc/devryan_reassign_github_account') {
      if (missingGithubReassignmentFunction) {
        return jsonResponse({
          code: 'PGRST202',
          message: 'Could not find the function public.devryan_reassign_github_account in the schema cache',
        }, 404);
      }
      const accountId = body?.p_account_id;
      const targetUserId = body?.p_target_user_id || null;
      const previousProfile = mutableProfiles.find((profile) => profile.github_account_id === accountId) || null;
      const targetProfile = targetUserId ? profileById(targetUserId) : null;
      if (targetUserId && !targetProfile) {
        return jsonResponse({
          code: 'P0002',
          details: 'GITHUB_ASSIGNMENT_TARGET_NOT_FOUND',
          message: 'GitHub assignment target was not found',
        }, 404);
      }
      if (targetProfile?.github_account_id && targetProfile.github_account_id !== accountId) {
        return jsonResponse({
          code: 'P0001',
          details: 'GITHUB_ASSIGNMENT_TARGET_CONFLICT',
          message: 'GitHub assignment target already has another account',
        }, 400);
      }
      if (previousProfile && previousProfile.id !== targetUserId) previousProfile.github_account_id = null;
      if (targetProfile && previousProfile?.id !== targetUserId) targetProfile.github_account_id = accountId;
      for (const access of mutableAccessRows) {
        const profile = profileById(access.user_id);
        access.github_account_id = profile?.github_account_id || null;
      }
      const publicUser = (profile) => profile ? {
        id: profile.id,
        email: profile.email,
        displayName: profile.display_name,
      } : null;
      return jsonResponse({
        accountId,
        previousAssignedUser: publicUser(previousProfile),
        assignedUser: publicUser(targetProfile),
      });
    }
    if (url.pathname === '/rest/v1/rpc/devryan_lock_user_analytics_retention') {
      if (missingAnalyticsRetentionFunctions) {
        return jsonResponse({
          code: 'PGRST202',
          message: 'Could not find the function public.devryan_lock_user_analytics_retention in the schema cache',
        }, 404);
      }
      const profile = profileById(body?.p_user_id);
      const lockable = profile?.role === 'developer' || profile?.role === 'senior_developer';
      if (lockable && !analyticsRetentionLocks.has(profile.id)) {
        analyticsRetentionLocks.set(profile.id, new Date().toISOString());
      }
      return jsonResponse({
        locked: lockable,
        protectedAt: lockable ? analyticsRetentionLocks.get(profile.id) : null,
      });
    }
    if (url.pathname === '/rest/v1/rpc/devryan_purge_unprotected_activity_logs') {
      if (missingAnalyticsRetentionFunctions) {
        return jsonResponse({
          code: 'PGRST202',
          message: 'Could not find the function public.devryan_purge_unprotected_activity_logs in the schema cache',
        }, 404);
      }
      return jsonResponse(activityPurgeResult);
    }
    if (url.pathname === '/rest/v1/rpc/devryan_purge_user_activity_logs') {
      if (missingAnalyticsRetentionFunctions) {
        return jsonResponse({
          code: 'PGRST202',
          message: 'Could not find the function public.devryan_purge_user_activity_logs in the schema cache',
        }, 404);
      }
      return jsonResponse(userActivityPurgeResult);
    }
    if (!url.pathname.startsWith('/rest/v1/')) return jsonResponse({ message: 'not found' }, 404);

    const table = decodeURIComponent(url.pathname.slice('/rest/v1/'.length));
    if (table === 'opencode_session_ownership') {
      const sessionFilter = url.searchParams.get('session_id');
      const matching = mutableOwnershipRows.filter((row) => (
        !sessionFilter || (sessionFilter.startsWith('gt.')
          ? row.session_id > sessionFilter.slice(3)
          : row.session_id === sessionFilter.replace(/^eq\./, ''))
      ));
      if (method === 'POST') {
        ownershipWriteAttemptCount += 1;
        if (ownershipWriteGate) await ownershipWriteGate.promise;
        if (remainingOwnershipWriteFailures > 0) {
          remainingOwnershipWriteFailures -= 1;
          const error = new Error('Session ownership request timed out');
          error.name = 'TimeoutError';
          throw error;
        }
        const existing = mutableOwnershipRows.find((row) => row.session_id === body.session_id);
        const prefer = new Headers(init.headers).get('prefer') || '';
        if (existing && prefer.includes('resolution=merge-duplicates')) Object.assign(existing, body);
        if (!existing) mutableOwnershipRows.push({ ...body, archived_at: body.archived_at || null });
        if (ownershipAnswersLost > 0) {
          ownershipAnswersLost -= 1;
          throw Object.assign(new Error('Session ownership answer was lost'), { name: 'TimeoutError' });
        }
        return jsonResponse(prefer.includes('return=representation') && !existing ? [body] : []);
      }
      if (method === 'DELETE') {
        const userIdFilter = url.searchParams.get('user_id');
        for (let index = mutableOwnershipRows.length - 1; index >= 0; index -= 1) {
          if ((!sessionFilter || mutableOwnershipRows[index].session_id === sessionFilter.replace(/^eq\./, ''))
            && (!userIdFilter || mutableOwnershipRows[index].user_id === userIdFilter.replace(/^eq\./, ''))) {
            mutableOwnershipRows.splice(index, 1);
          }
        }
        return jsonResponse([]);
      }
      if (method === 'PATCH') {
        if (ownershipArchiveUnavailable && body?.archived_at) {
          return jsonResponse({ message: 'ownership temporarily unavailable' }, 503);
        }
        const userIdFilter = url.searchParams.get('user_id');
        const projectIdFilter = url.searchParams.get('project_id');
        const archivedFilter = url.searchParams.get('archived_at');
        for (const row of mutableOwnershipRows) {
          const sessionMatches = !sessionFilter || row.session_id === sessionFilter.replace(/^eq\./, '');
          const userMatches = !userIdFilter || row.user_id === userIdFilter.replace(/^eq\./, '');
          const projectMatches = !projectIdFilter || row.project_id === projectIdFilter.replace(/^eq\./, '');
          const archivedMatches = archivedFilter !== 'is.null' || !row.archived_at;
          if (sessionMatches && userMatches && projectMatches && archivedMatches) Object.assign(row, body);
        }
        return jsonResponse([]);
      }
      if (url.searchParams.get('order') === 'session_id.asc') {
        matching.sort((left, right) => left.session_id < right.session_id ? -1 : left.session_id > right.session_id ? 1 : 0);
      }
      const limit = Number(url.searchParams.get('limit')) || 1_000;
      return jsonResponse(matching.slice(0, Math.min(limit, 1_000)));
    }
    if (table === 'activity_logs') {
      if (body) auditEvents.push(body);
      if (method === 'GET') {
        let rows = [...mutableActivityRows];
        const eventIdFilter = url.searchParams.get('event_id');
        if (eventIdFilter?.startsWith('eq.')) {
          rows = rows.filter((row) => row.event_id === eventIdFilter.slice(3));
        } else if (eventIdFilter?.startsWith('in.(') && eventIdFilter.endsWith(')')) {
          const eventIds = new Set(eventIdFilter.slice(4, -1).split(','));
          rows = rows.filter((row) => eventIds.has(row.event_id));
        }
        const actionFilter = url.searchParams.get('action');
        if (actionFilter?.startsWith('eq.')) rows = rows.filter((row) => row.action === actionFilter.slice(3));
        const actorOrTarget = url.searchParams.get('or')?.match(/actor_user_id\.eq\.([^,)]+),target_user_id\.eq\.([^,)]+)/);
        if (actorOrTarget) {
          rows = rows.filter((row) => row.actor_user_id === actorOrTarget[1] || row.target_user_id === actorOrTarget[2]);
        }
        const offset = Math.max(0, Number(url.searchParams.get('offset') || 0));
        const limit = Math.max(1, Number(url.searchParams.get('limit') || 1_000));
        const select = url.searchParams.get('select');
        const selectedRows = select
          ? rows.map((row) => Object.fromEntries(select.split(',').map((field) => [field, row[field]])))
          : rows;
        return jsonResponse(selectedRows.slice(offset, offset + limit));
      }
      return jsonResponse([]);
    }
    if (table === 'user_profiles') {
      if (missingGithubAccountColumn && url.searchParams.has('github_account_id')) {
        return jsonResponse({ message: 'column user_profiles.github_account_id does not exist' }, 400);
      }
      if (url.searchParams.has('account_kind')) return jsonResponse(mutableProfiles);
      const idFilter = url.searchParams.get('id');
      if (idFilter?.startsWith('eq.')) {
        const profile = profileById(idFilter.slice(3));
        if (method === 'PATCH' && profile) {
          if (githubUniqueViolationAccountId && body?.github_account_id === githubUniqueViolationAccountId) {
            return jsonResponse({
              code: '23505',
              constraint: 'user_profiles_github_account_id_idx',
              message: 'duplicate key value violates unique constraint',
            }, 409);
          }
          Object.assign(profile, body);
        }
        return jsonResponse(profile ? [profile] : []);
      }
      const githubAccountFilter = url.searchParams.get('github_account_id');
      if (githubAccountFilter === 'not.is.null') {
        return jsonResponse(mutableProfiles.filter((profile) => profile.github_account_id));
      }
      if (githubAccountFilter?.startsWith('eq.')) {
        const accountId = githubAccountFilter.slice(3);
        return jsonResponse(mutableProfiles.filter((profile) => profile.github_account_id === accountId));
      }
      if (url.searchParams.get('select') === 'id') return jsonResponse(mutableProfiles.slice(0, 1).map(({ id }) => ({ id })));
      return jsonResponse(mutableProfiles);
    }
    if (table === 'managed_projects') {
      const idFilter = url.searchParams.get('id');
      const statusFilter = url.searchParams.get('status');
      const pathFilter = url.searchParams.get('repository_path');
      const matching = [...projectsById.values()].filter((project) => {
        if (idFilter?.startsWith('eq.') && project.id !== idFilter.slice(3)) return false;
        if (idFilter?.startsWith('in.(') && !idFilter.slice(4, -1).split(',').includes(project.id)) return false;
        if (statusFilter?.startsWith('eq.') && project.status !== statusFilter.slice(3)) return false;
        if (pathFilter?.startsWith('eq.') && project.repository_path !== pathFilter.slice(3)) return false;
        return true;
      });
      if (method === 'POST') {
        const project = {
          id: body?.id || crypto.randomUUID(),
          status: 'active',
          remote_url: null,
          ...body,
        };
        projectsById.set(project.id, project);
        return jsonResponse([project]);
      }
      if (method === 'PATCH') {
        const project = matching[0];
        if (!project) return jsonResponse([]);
        Object.assign(project, body);
        projectsById.set(project.id, project);
        return jsonResponse([project]);
      }
      return jsonResponse(matching);
    }
    if (table === 'user_project_access') {
      const userId = url.searchParams.get('user_id')?.replace(/^eq\./, '');
      const projectId = url.searchParams.get('project_id')?.replace(/^eq\./, '');
      const defaultFilter = url.searchParams.get('is_default');
      const matching = mutableAccessRows.filter((row) => (
        (!userId || row.user_id === userId)
        && (!projectId || row.project_id === projectId)
        && (defaultFilter !== 'eq.true' || row.is_default === true)
      ));
      if (method === 'POST') {
        const index = mutableAccessRows.findIndex((row) => (
          row.user_id === body.user_id && row.project_id === body.project_id
        ));
        if (index >= 0) mutableAccessRows[index] = { ...mutableAccessRows[index], ...body };
        else mutableAccessRows.push({ ...body });
        return jsonResponse([]);
      }
      if (method === 'PATCH') {
        for (const row of matching) Object.assign(row, body);
        return jsonResponse([]);
      }
      if (method === 'DELETE') {
        for (let index = mutableAccessRows.length - 1; index >= 0; index -= 1) {
          const row = mutableAccessRows[index];
          if ((!userId || row.user_id === userId) && (!projectId || row.project_id === projectId)) {
            mutableAccessRows.splice(index, 1);
            for (let branchIndex = mutableBranchRows.length - 1; branchIndex >= 0; branchIndex -= 1) {
              const branch = mutableBranchRows[branchIndex];
              if (branch.user_id === row.user_id && branch.project_id === row.project_id) {
                mutableBranchRows.splice(branchIndex, 1);
              }
            }
          }
        }
        return jsonResponse([]);
      }
      return jsonResponse(matching);
    }
    if (table === 'user_project_branches') {
      const userId = url.searchParams.get('user_id')?.replace(/^eq\./, '');
      const projectId = url.searchParams.get('project_id')?.replace(/^eq\./, '');
      const branchName = url.searchParams.get('branch_name');
      const defaultFilter = url.searchParams.get('is_default');
      const matching = mutableBranchRows.filter((row) => {
        if (userId && row.user_id !== userId) return false;
        if (projectId && row.project_id !== projectId) return false;
        if (defaultFilter === 'eq.true' && row.is_default !== true) return false;
        if (branchName?.startsWith('eq.') && row.branch_name !== branchName.slice(3)) return false;
        if (branchName?.startsWith('in.(') && !branchName.slice(4, -1).split(',').includes(row.branch_name)) return false;
        return true;
      });
      if (method === 'POST') {
        const index = mutableBranchRows.findIndex((row) => (
          row.user_id === body.user_id
          && row.project_id === body.project_id
          && row.branch_name === body.branch_name
        ));
        if (index >= 0) mutableBranchRows[index] = { ...mutableBranchRows[index], ...body };
        else mutableBranchRows.push({ ...body });
        return jsonResponse([]);
      }
      if (method === 'PATCH') {
        for (const row of matching) Object.assign(row, body);
        return jsonResponse([]);
      }
      if (method === 'DELETE') {
        for (let index = mutableBranchRows.length - 1; index >= 0; index -= 1) {
          const row = mutableBranchRows[index];
          const keep = matching.every((match) => (
            match.user_id !== row.user_id
            || match.project_id !== row.project_id
            || match.branch_name !== row.branch_name
          ));
          if (!keep) mutableBranchRows.splice(index, 1);
        }
        return jsonResponse([]);
      }
      return jsonResponse(matching);
    }
    if (table === 'user_policies') {
      const userId = url.searchParams.get('user_id')?.replace(/^eq\./, '');
      if (method === 'POST') {
        const index = mutableUserPolicies.findIndex((row) => row.user_id === body.user_id);
        if (index >= 0) mutableUserPolicies[index] = { ...mutableUserPolicies[index], ...body };
        else mutableUserPolicies.push({ ...body });
        return jsonResponse([]);
      }
      return jsonResponse(mutableUserPolicies.filter((row) => !userId || row.user_id === userId));
    }
    if (table === 'role_policies') {
      return jsonResponse([]);
    }
    if (table === 'app_sessions') {
      if (method === 'GET' && appSessionUnavailable) {
        return jsonResponse({ message: 'identity temporarily unavailable' }, 503);
      }
      if (method === 'POST') {
        sessions.set(body.id, { ...body, revoked_at: null });
        return jsonResponse([]);
      }
      const tokenHashFilter = url.searchParams.get('session_token_hash');
      const idFilter = url.searchParams.get('id');
      if (method === 'PATCH') {
        const id = idFilter?.startsWith('eq.') ? idFilter.slice(3) : '';
        const userIdFilter = url.searchParams.get('user_id');
        for (const [sessionId, existing] of sessions) {
          const idMatches = !id || sessionId === id;
          const userMatches = !userIdFilter || existing.user_id === userIdFilter.replace(/^eq\./, '');
          if (idMatches && userMatches) sessions.set(sessionId, { ...existing, ...body });
        }
        return jsonResponse([]);
      }
      const match = [...sessions.values()].find((session) => (
        (!tokenHashFilter || session.session_token_hash === tokenHashFilter.replace(/^eq\./, ''))
        && (!idFilter || session.id === idFilter.replace(/^eq\./, ''))
        && (!url.searchParams.has('user_id') || session.user_id === url.searchParams.get('user_id').replace(/^eq\./, ''))
        && (!url.searchParams.has('expires_at') || Date.parse(session.expires_at) > Date.parse(url.searchParams.get('expires_at').replace(/^gt\./, '')))
      ));
      return jsonResponse(match && !match.revoked_at ? [match] : []);
    }
    return jsonResponse([]);
  });

  const runtime = await createMultiUserRuntime({
    dataDirectory: directory,
    fetchImpl,
    logger: { warn: vi.fn(), error: vi.fn() },
    onManagedProjectMetadataChanged,
    onManagedSessionOwnershipCommitted,
    onScheduledTaskAccessChanged,
    sessionOwnershipRetryOptions: {
      attempts: 4,
      timeoutMs: 5,
      delaysMs: [0, 0, 0],
      ...childOwnershipRetry,
    },
    githubAuthStore: {
      getGitHubAuthById: (accountId) => githubAccountsById.get(accountId) || null,
      getAllGitHubAuthAccounts: () => [...githubAccountsById.values()].map((account) => ({
        id: account.accountId,
        user: account.user,
        scope: account.scope || '',
        current: Boolean(account.current),
      })),
      clearGitHubAuthById: (accountId) => githubAccountsById.delete(accountId),
    },
  });
  activeRuntimes.push(runtime);

  return {
    auditEvents,
    analyticsRetentionLocks,
    directory,
    fetchImpl,
    getMintedEmail: () => mintedEmail,
    getAuthUserUpdates: () => authUserUpdates.map((entry) => structuredClone(entry)),
    getOpenCodeSessionCreateCount: () => openCodeSessionCreateCount,
    getOwnershipWriteAttemptCount: () => ownershipWriteAttemptCount,
    getProfile: (userId) => profileById(userId),
    addOwnership: (row) => { mutableOwnershipRows.push({ ...row }); },
    getOwnership: (sessionId) => mutableOwnershipRows.find((row) => row.session_id === sessionId) || null,
    getAppSession: (sessionId) => sessions.get(sessionId),
    getOpenCodeSession: (sessionId) => mutableOpenCodeSessions.find((session) => session.id === sessionId) || null,
    getGitHubAccount: (accountId) => githubAccountsById.get(accountId) || null,
    runtime,
    onManagedProjectMetadataChanged,
    onManagedSessionOwnershipCommitted,
    onScheduledTaskAccessChanged,
    openCodeDeleteRequests,
    projectsById,
    getAccessRows: () => mutableAccessRows.map((row) => ({ ...row })),
    getBranchRows: () => mutableBranchRows.map((row) => ({ ...row })),
    suspend: (role) => { profileById(USER_IDS[role]).status = 'suspended'; },
    getUserPolicy: (userId) => mutableUserPolicies.find((row) => row.user_id === userId) || null,
    setAppSessionUnavailable(value) { appSessionUnavailable = value; },
    setOwnershipArchiveUnavailable(value) { ownershipArchiveUnavailable = value; },
    setOpenCodeDeleteUnavailable(value) { openCodeDeleteUnavailable = value; },
    setRefreshUnavailable(value) { refreshUnavailable = value; },
    setDependencyUnavailable(value) { dependencyUnavailable = value; },
  };
};

const passwordLogin = async (harness, { role = 'developer', trustDevice = false } = {}) => {
  const response = makeResponse();
  await harness.runtime.authController.handleSessionCreate(makeRequest({
    method: 'POST',
    body: { email: `${role}@example.test`, password: 'correct-password', trustDevice },
  }), response);
  expect(response.statusCode).toBe(200);
  return { response, cookie: sessionCookie(response), principal: response.payload.principal };
};

const waitForAudit = async (harness, action, targetId = null) => {
  try {
    return await vi.waitFor(() => {
      const event = harness.auditEvents.find((candidate) => (
        candidate.action === action && (!targetId || candidate.target_id === targetId)
      ));
      if (!event) throw new Error(`audit ${action} not recorded`);
      return event;
    }, { timeout: 1000, interval: 2 });
  } catch {
    return null;
  }
};

describe('Git routes behind the access gate', () => {
  afterEach(() => vi.unstubAllEnvs());

  // A project with its own remote, a stranger's repository beside it, and the
  // Git routes behind the gate as the server mounts them.
  const createGitHarness = async (role, userPolicy = null, folder = '') => {
    const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-gated-git-')));
    temporaryDirectories.push(root);
    for (const [name, folder] of [
      ['HOME', 'home'], ['XDG_CONFIG_HOME', 'config'], ['XDG_DATA_HOME', 'data'],
      ['XDG_CACHE_HOME', 'cache'], ['XDG_STATE_HOME', 'state'],
    ]) {
      await fs.mkdir(path.join(root, folder));
      vi.stubEnv(name, path.join(root, folder));
    }
    const repositoryPath = await createGitRepo();
    for (const name of ['origin.git', 'fork.git']) {
      await git(root, 'init', '-q', '--bare', name);
      await git(repositoryPath, 'push', '-q', path.join(root, name), 'main:main', 'main:topic');
    }
    await git(repositoryPath, 'remote', 'add', 'origin', path.join(root, 'origin.git'));
    await git(repositoryPath, 'fetch', '-q', 'origin');
    await fs.writeFile(path.join(root, 'outside.txt'), 'elsewhere\n');
    await fs.symlink(root, path.join(repositoryPath, 'link'));
    await fs.symlink('.env', path.join(repositoryPath, 'settings'));
    await fs.symlink('.git', path.join(repositoryPath, 'data-link'));
    await fs.writeFile(path.join(repositoryPath, '.env'), 'elsewhere\n');

    const projectPath = path.join(repositoryPath, folder);
    await fs.mkdir(projectPath, { recursive: true });
    const projectId = '63333333-3333-4333-8333-333333333333';
    const userId = USER_IDS.developer;
    const harness = await createHarness({
      profiles: [fixtureProfile('developer', { role })],
      projects: [{ id: projectId, label: 'Project', repository_path: projectPath, remote_url: 'https://github.com/example/project.git', default_branch: 'main', status: 'active' }],
      accessRows: [{ user_id: userId, project_id: projectId, is_default: true, github_account_id: null }],
      branchRows: ['main', 'topic'].map((branch_name) => ({
        user_id: userId, project_id: projectId, branch_name, workspace_path: projectPath, is_default: branch_name === 'main',
      })),
      userPolicies: userPolicy ? [{ user_id: userId, ...userPolicy }] : [],
    });
    const { cookie } = await passwordLogin(harness);
    const app = express();
    app.use(express.json());
    app.use('/api', (req, res, next) => harness.runtime.authController.requireAuth(req, res, next));
    app.use('/api', createDotenvVisibilityMiddleware());
    registerGitRoutes(app);
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const send = (method, route, values) => {
      const call = request(app)[method](`/api/git/${route}`).set('Cookie', cookie).set('X-DevRyan-CSRF', '1');
      return method === 'get'
        ? call.query({ directory: projectPath, ...values })
        : call.query({ directory: projectPath }).send(values);
    };
    const remotes = async () => (await execFileAsync('git', ['config', '--get-regexp', '^remote\\..*\\.url$'], { cwd: repositoryPath })).stdout.trim();
    return { root, repositoryPath, send, remotes };
  };

  it.each(['developer', 'senior_developer'])('keeps the paths of a %s inside the project', async (role) => {
    const { root, repositoryPath, send } = await createGitHarness(role);
    expect((await send('get', 'file-diff', { path: 'README.md' })).body).toMatchObject({ modified: 'test\n' });
    for (const file of [
      path.join('..', path.basename(root), 'outside.txt'), path.join(root, 'outside.txt'), 'link/outside.txt', '.git/config',
    ]) {
      for (const route of ['file-diff', 'diff', 'log']) {
        const response = await send('get', route, route === 'log' ? { file } : { path: file });
        expect(response.status, `${route} ${file}`).toBe(400);
        expect(response.text).not.toMatch(/elsewhere|\[remote/);
      }
      expect((await send('post', 'revert', { path: file })).status).toBe(400);
    }
    for (const folder of ['.git', '.GIT', '.git/refs', 'data-link']) {
      const directory = path.join(repositoryPath, folder);
      for (const file of ['config', '../config', 'heads/main']) {
        const response = await send('get', 'file-diff', { directory, path: file });
        // The gate may refuse the folder before the route does.
        expect([400, 403], `${folder} ${file}`).toContain(response.status);
        expect(response.text).not.toContain('[remote');
      }
    }
    for (const file of ['.env/.', 'settings']) {
      expect((await send('get', 'file-diff', { path: file })).text, file).not.toContain('elsewhere');
      expect((await send('get', 'diff', { path: file })).text, file).not.toContain('elsewhere');
    }
    expect(await fs.readFile(path.join(root, 'outside.txt'), 'utf8')).toBe('elsewhere\n');
  });

  it.each([['developer', false], ['senior_developer', false], ['admin', true]])('shows a project in a folder of a repository to a %s', async (role, whole) => {
    const { repositoryPath, send } = await createGitHarness(role, null, 'app');
    // Signing in wrote the project's id there, although the folder is no repository.
    expect(await fs.readdir(path.join(repositoryPath, 'app', '.git'))).toEqual(['opencode']);
    const commit = async (name) => {
      await fs.mkdir(path.join(repositoryPath, 'other'), { recursive: true });
      await fs.writeFile(path.join(repositoryPath, 'app', 'mine.txt'), `mine ${name}\n`);
      await fs.writeFile(path.join(repositoryPath, 'other', 'theirs.txt'), `theirs ${name}\n`);
      await git(repositoryPath, 'add', 'app/mine.txt', 'other/theirs.txt');
      await git(repositoryPath, 'commit', '-qm', name);
    };
    await commit('first');
    await git(repositoryPath, 'checkout', '-qb', 'side');
    await commit('side');
    await git(repositoryPath, 'checkout', '-q', 'main');
    await commit('main');
    await fs.writeFile(path.join(repositoryPath, 'app', 'mine.txt'), 'mine now\n');
    await fs.writeFile(path.join(repositoryPath, 'other', 'theirs.txt'), 'theirs now\n');
    const check = (response, mine = 'mine') => {
      expect(response.status, response.text).toBe(200);
      expect(response.text).toContain(mine);
      expect(response.text.includes('theirs')).toBe(whole);
      return response.body;
    };
    const diff = await send('get', 'diff', { path: '.' });
    expect(diff.text).toContain('mine now');
    expect(diff.text).not.toContain('theirs');
    check(await send('get', 'commit-files', { hash: 'HEAD' }));
    check(await send('get', 'conflict-details'));
    expect((await send('get', 'log')).body.total).toBe(whole ? 3 : 2);
    expect((await send('get', 'branches')).body.all).toContain('side');
    expect((await send('get', 'worktrees')).status).toBe(200);
    const plan = await send('post', 'integrate/plan', { sourceBranch: 'side', targetBranch: 'main' });
    const { state } = check(await send('post', 'integrate/start', { plan: plan.body }));
    check(await send('post', 'integrate/conflict-details', { state }));
    expect((await send('post', 'integrate/abort', { state })).status).toBe(200);
  });

  it.each(['developer', 'senior_developer'])('accepts only the remote of the project for a worktree of a %s', async (role) => {
    const { root, repositoryPath, send, remotes } = await createGitHarness(role, { capabilities: { createWorktrees: true, createBranches: true } });
    const runtime = configureWorktreeBootstrapRuntime({ store: createRecordStore({ directory: path.join(root, 'operations') }) });
    const before = await remotes();
    const fork = path.join(root, 'fork.git');
    for (const values of [
      { startRef: 'remotes/origin/topic', ensureRemoteName: 'origin', ensureRemoteUrl: fork },
      { startRef: 'remotes/pr-someone/topic', ensureRemoteName: 'pr-someone', ensureRemoteUrl: fork },
      { startRef: 'remotes/pr-someone/topic' },
      { startRef: 'remotes/origin/topic', setUpstream: true, upstreamRemote: 'pr-someone', upstreamBranch: 'topic' },
    ]) {
      const request = { mode: 'new', branchName: 'next', ...values };
      const validated = await send('post', 'worktrees/validate', request);
      expect(validated.body).toMatchObject({ ok: false, errors: [{ message: expect.stringContaining('own remote') }] });
      const created = await send('post', 'worktrees', request);
      expect(created.status, created.text).toBe(400);
      expect(created.body.error).toContain('own remote');
    }
    expect(await remotes()).toBe(before);
    expect(await runtime.listActive()).toEqual([]);

    // Both addresses of the project's own remote: the stored and the assigned one.
    for (const [branchName, ensureRemoteUrl] of [
      ['next', path.join(root, 'origin.git')], ['again', 'https://github.com/example/project.git'],
    ]) {
      const created = await send('post', 'worktrees', {
        mode: 'new', branchName, startRef: 'remotes/origin/topic', ensureRemoteName: 'origin', ensureRemoteUrl,
      });
      expect(created.status, created.text).toBe(200);
      await runtime.queue(created.body.operationId);
      await runtime.drain();
      expect(await remotes()).toBe(before);
      await git(repositoryPath, 'worktree', 'remove', '--force', created.body.path);
    }
  }, 30_000);

  it.each(['developer', 'senior_developer', 'admin'])('shows a %s the worktree operations of assigned projects', async (role) => {
    const { root, repositoryPath, send } = await createGitHarness(role, { capabilities: { createWorktrees: true, createBranches: true } });
    const runtime = configureWorktreeBootstrapRuntime({ store: createRecordStore({ directory: path.join(root, 'operations') }) });
    const begin = async (name, values) => {
      const { receipt } = await runtime.beginOperation({
        idempotencyKey: name, fingerprint: name, ownerId: 'someone-else', ...values,
        metadata: { mode: 'existing', managedOwner: true, projectRemoteOnly: true, ...values.metadata },
      });
      return receipt.operationId;
    };
    const add = (name, branch) => ({
      directory: path.join(repositoryPath, name),
      metadata: { primaryWorktree: repositoryPath, worktreeAddArgs: ['worktree', 'add', '--no-checkout', path.join(repositoryPath, name), branch] },
    });
    const outside = await begin('elsewhere', { directory: path.join(root, 'elsewhere', 'worktree'), metadata: { primaryWorktree: path.join(root, 'elsewhere') } });
    const granted = await begin('granted', add('granted', 'topic'));
    const other = await begin('other', add('other', 'not-assigned'));
    const command = add('command', 'topic');
    const administrators = await begin('command', { ...command, metadata: { ...command.metadata, projectRemoteOnly: false, startCommand: 'exit 0' } });
    const limited = role !== 'admin';

    const listed = (await send('get', 'worktrees/operations', {})).body.operations.map((entry) => entry.operationId);
    expect(listed.includes(outside)).toBe(!limited);
    expect(listed).toEqual(expect.arrayContaining([granted, other, administrators]));

    const missing = [await send('get', 'worktrees/operations/none', {}), await send('post', 'worktrees/operations/none/retry', {})];
    for (const id of [outside, granted, other, administrators]) await runtime.fail(id, new Error('stopped'));
    const found = [await send('get', `worktrees/operations/${outside}`, {}), await send('post', `worktrees/operations/${outside}/retry`, {})];
    found.forEach((response, index) => {
      if (limited) expect([response.status, response.body]).toEqual([404, missing[index].body]);
      else expect(response.status).toBe(200);
    });
    expect((await send('get', `worktrees/operations/${other}`, {})).status).toBe(200);

    // Trying again needs what starting it needs.
    const retry = async (id) => (await send('post', `worktrees/operations/${id}/retry`, {})).status;
    expect(await retry(other)).toBe(limited ? 403 : 200);
    expect(await retry(administrators)).toBe(limited ? 403 : 200);
    expect(await retry(granted)).toBe(200);
    await runtime.drain();
    if (limited) expect((await runtime.getReceipt(outside)).attempt).toBe(1);
  }, 30_000);

  it.each([['developer', 403], ['senior_developer', 403], ['admin', 200]])('checks both folders of a worktree for a %s', async (role, elsewhere) => {
    const { root, repositoryPath, send } = await createGitHarness(role);
    const check = (values) => send('post', 'validate-directory', values);
    expect((await check({ directory: repositoryPath, worktreeRoot: repositoryPath })).status).toBe(200);
    for (const folder of [root, path.join(repositoryPath, '..', path.basename(root))]) {
      expect((await check({ directory: repositoryPath, worktreeRoot: folder })).status, folder).toBe(elsewhere);
      expect((await check({ directory: folder, worktreeRoot: repositoryPath })).status, folder).toBe(elsewhere);
    }
  });

  it.each([['developer', false], ['senior_developer', false], ['admin', true]])('shows a %s the environment files in a diff: %s', async (role, shown) => {
    const { repositoryPath, send } = await createGitHarness(role);
    await fs.mkdir(path.join(repositoryPath, 'folder'));
    const files = ['.env', 'folder/.env', 'folder/.ENV.local'];
    for (const file of files) await fs.writeFile(path.join(repositoryPath, file), 'NAME=before\n');
    await fs.writeFile(path.join(repositoryPath, 'folder/plain.txt'), 'before\n');
    await git(repositoryPath, 'add', '-f', ...files, 'folder/plain.txt');
    await git(repositoryPath, '-c', 'user.name=T', '-c', 'user.email=t@example.test', 'commit', '-qm', 'files');
    for (const file of files) await fs.writeFile(path.join(repositoryPath, file), 'NAME=made-up-value\n');
    await fs.writeFile(path.join(repositoryPath, 'folder/plain.txt'), 'after\n');
    const read = async (staged) => {
      for (const file of ['folder', '.']) {
        const response = await send('get', 'diff', { path: file, staged });
        expect(response.status, response.text).toBe(200);
        expect(response.text).toContain('after');
        expect(response.text.includes('made-up-value'), file).toBe(shown);
      }
      const details = await send('get', 'conflict-details', {});
      expect(details.status, details.text).toBe(200);
      expect(details.body.statusPorcelain).toContain('plain.txt');
      expect(/\.env/i.test(details.body.statusPorcelain)).toBe(shown);
      expect(details.body.diff.includes('made-up-value')).toBe(shown && !staged);
    };
    await read(false);
    await git(repositoryPath, 'add', '-A');
    await read(true);
    await git(repositoryPath, '-c', 'user.name=T', '-c', 'user.email=t@example.test', 'commit', '-qm', 'more');
    const principal = role === 'admin' ? null : { id: 'someone', role, scope: 'managed' };
    const range = await runWithRequestPrincipal(principal, () => getRangeDiff(repositoryPath, { base: 'HEAD~1', head: 'HEAD' }));
    expect(range).toContain('after');
    expect(range.includes('made-up-value')).toBe(shown);
  });

  it.each(['developer', 'admin'])('shows a %s remote addresses without their user part', async (role) => {
    const { root, repositoryPath, send, remotes } = await createGitHarness(role, { capabilities: { createWorktrees: true, createBranches: true } });
    configureWorktreeBootstrapRuntime({ store: createRecordStore({ directory: path.join(root, 'operations') }) });
    // Nothing answers on this port.
    const address = (user) => `http://${user}127.0.0.1:9/example/project.git`;
    for (const user of ['test-token-value@', 'someone:test-token-value@']) {
      await git(repositoryPath, 'config', 'remote.origin.url', address(user));
      const before = await remotes();
      expect((await send('get', 'remotes')).body).toEqual([{ name: 'origin', fetchUrl: address(''), pushUrl: address('') }]);
      expect((await send('get', 'remote-url')).body).toEqual({ url: address('') });
      const request = {
        mode: 'new', branchName: 'next', startRef: 'remotes/origin/topic', ensureRemoteName: 'origin', ensureRemoteUrl: address(''),
      };
      // The page's address is the stored one: the host is asked, not refused.
      const validated = await send('post', 'worktrees/validate', request);
      expect(validated.body).toMatchObject({ ok: false, errors: [{ code: 'remote_unreachable' }] });
      const created = await send('post', 'worktrees', request);
      expect(created.status, created.text).toBe(500);
      expect(created.body.bootstrap.status).toBe('failed');
      expect(created.text).not.toContain('test-token-value');
      for (const route of ['worktrees/operations', `worktrees/operations/${created.body.operationId}`]) {
        const response = await send('get', route);
        expect(response.status).toBe(200);
        expect(response.text).not.toContain('test-token-value');
      }
      const fetched = await send('post', 'fetch', { remote: 'origin' });
      expect(fetched.status).toBeGreaterThanOrEqual(400);
      expect(fetched.text).not.toContain('test-token-value');
      expect(await remotes()).toBe(before);
    }
  }, 30_000);
});

describe('paths of a request behind the access gate', () => {
  afterEach(() => vi.restoreAllMocks());

  // Every path field that the server's routes read, and who checks it. A field that is new here needs a decision:
  // the gate checks it (`rewriteUrlQuery`, `rewriteBodyPaths`), or the reason stands next to its name.
  const PATH_FIELDS = {
    directory: 'gate', cwd: 'gate', root: 'gate', workingDirectory: 'gate', path: 'gate', oldPath: 'gate', newPath: 'gate',
    projectPath: 'gate, body', worktreeRoot: 'gate, body',
    workspace: 'the question routes ask isDirectoryAllowed; the facade refuses it',
    destinationPath: 'clone is for administrators',
    file: 'Git resolves it inside the checked project; evidence is for administrators',
    files: 'Git resolves each inside the checked project', selectedFiles: 'Git resolves each inside the checked project',
    filePath: 'read only to hide environment files',
    expanded: 'relative to the checked directory, never through a link', selected: 'relative to the checked directory, never through a link',
    subpath: 'inside a remote skill repository', configPath: 'tunnel settings are for administrators',
    repositoryPath: 'project management is for administrators',
  };
  const isPathName = (name) => name !== 'allowOutsideWorkspace'
    && /(?:path|dir|directory|folder|root|cwd|(?<!pro)files?|workspace|worktree|location|expanded|selected)$/i.test(name);

  const readPathFields = async () => {
    const server = path.resolve(import.meta.dirname, '../..');
    const names = new Set(['root', 'workingDirectory', 'projectPath']);
    for (const entry of await fs.readdir(server, { recursive: true, withFileTypes: true })) {
      if (!entry.isFile() || !/\.m?js$/.test(entry.name) || /\.test\.|^test-|fixture/.test(entry.name)) continue;
      const file = path.join(entry.parentPath, entry.name);
      // The bodies that DevRyan itself sends to OpenCode and its host.
      if (/node_modules|opencode-client|route-policy\.js|native-process-protocol\.js/.test(file)) continue;
      const text = await fs.readFile(file, 'utf8');
      for (const [, name] of text.matchAll(/\b(?:(?:req|request)\??\.(?:query|body|params)|body|submitted|query|params)\??\.(\w+)/g)) names.add(name);
      for (const [, name] of text.matchAll(/(?<!eaders)\.(?:get|getAll|has)\(\s*['"](\w+)['"]/g)) if (/earchParams|URL\(/.test(text)) names.add(name);
      for (const [, list] of text.matchAll(/\{([^{}]*)\}\s*=\s*(?:req|request)\??\.(?:query|body)\b/g)) {
        for (const part of list.split(',')) names.add(part.trim().split(/[:=\s]/)[0]);
      }
    }
    return [...names].filter(isPathName).sort();
  };

  const FAMILIES = {
    fs: [['get', 'fs/list', 'path'], ['get', 'fs/read', 'path'], ['get', 'fs/raw', 'path'], ['get', 'fs/stat', 'path'], ['get', 'fs/watch', 'directory'],
      ['post', 'fs/mkdir', 'path'], ['post', 'fs/write', 'path'], ['post', 'fs/delete', 'path'], ['post', 'fs/rename', 'oldPath'], ['post', 'fs/rename', 'newPath'],
      ['post', 'fs/reveal', 'path'], ['post', 'fs/exec', 'cwd']],
    find: [['get', 'find/file', 'directory'], ['get', 'file/content', 'path']],
    git: [...['status', 'branches', 'log', 'diff', 'file-diff', 'worktrees', 'worktree-type'].map((route) => ['get', `git/${route}`, 'directory']),
      ...['commit', 'stage', 'revert', 'checkout', 'pull', 'push', 'fetch'].map((route) => ['post', `git/${route}`, 'directory', 'query']),
      ['post', 'git/validate-directory', 'directory'], ['post', 'git/validate-directory', 'worktreeRoot']],
    github: [['get', 'github/pr/status', 'directory'], ['post', 'github/pr/create', 'directory']],
    evidence: [['get', 'evidence/project', 'directory'], ['put', 'evidence/project', 'directory']],
    diagnostics: [['post', 'diagnostics/harness', 'directory']],
    orchestration: [['get', 'orchestration/objective/verification', 'directory']],
    terminal: [['post', 'terminal/create', 'cwd'], ['post', 'terminal/x/restart', 'cwd']],
    preview: [['get', 'preview/instances', 'directory'], ['post', 'preview/targets', 'directory'], ['post', 'preview/instances/register', 'directory']],
    session: [['get', 'session', 'directory'], ['get', 'permission', 'directory'], ['post', 'session/x/plan-revisions/y', 'directory']],
  };
  const PADS = { space: ' ', tab: '\t', 'line break': '\n', 'no-break space': '\u00a0' };

  /** The real accounts edge, then the real file, Git and warm-up routes; `passed` is every request the edge let through. */
  const createPathHarness = async (role) => {
    const mine = await createGitRepo(), other = await createGitRepo();
    await fs.writeFile(path.join(other, 'secret.txt'), 'elsewhere\n');
    await fs.symlink(other, path.join(mine, 'link'));
    await fs.mkdir(path.join(mine, 'sub'));
    // A real folder whose name ends in a space, next to a link with the same name without it.
    await fs.mkdir(path.join(mine, 'twin '));
    await fs.symlink(other, path.join(mine, 'twin'));
    await fs.symlink(path.join(mine, 'twin '), path.join(mine, 'to-twin'));
    const projectId = '63333333-3333-4333-8333-333333333333', userId = USER_IDS[role];
    const harness = await createHarness({
      profiles: [fixtureProfile(role)], signedInRole: role,
      projects: [{ id: projectId, label: 'Project', repository_path: mine, remote_url: 'https://github.com/example/project.git', default_branch: 'main', status: 'active' }],
      accessRows: [{ user_id: userId, project_id: projectId, is_default: true, github_account_id: null }],
      branchRows: [{ user_id: userId, project_id: projectId, branch_name: 'main', workspace_path: mine, is_default: true }],
      userPolicies: role === 'admin' ? [] : [{ user_id: userId, capabilities: { files: true, terminal: true, browser: true, manageGit: true, push: true, github: true } }],
    });
    const { cookie } = await passwordLogin(harness, { role });
    const passed = [], warmed = [];
    const app = express();
    app.use('/api/startup', (_req, _res, next) => next());
    app.use((req, res, next) => (req.path.startsWith('/api/startup') ? next() : express.json()(req, res, next)));
    app.use('/api', (req, res, next) => harness.runtime.authController.requireAuth(req, res, next));
    app.use('/api', (req, _res, next) => { passed.push(req.originalUrl); next(); });
    registerFsRoutes(app, {
      os: { ...os, homedir: () => other }, path, fsPromises: fs, spawn: vi.fn(() => { throw new Error('no program in this test'); }), crypto,
      normalizeDirectoryPath: (value) => (typeof value === 'string' ? value.trim() : value),
      resolveProjectDirectory: async () => ({ directory: mine }), buildAugmentedPath: () => process.env.PATH,
      resolveGitBinaryForSpawn: () => 'git', devryanUserConfigRoot: path.join(mine, '.config'), authorizeImageAssetGrant: async () => null,
    });
    registerGitRoutes(app);
    registerAgentRuntimeWarmupRoute(app, { warm: async ({ directory }) => { warmed.push(directory); return { status: 'ready' }; } });
    app.use('/api', (_req, res) => res.status(501).json({ error: 'not in this test' }));
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const ask = async (method, route, { query = {}, body, header } = {}) => {
      passed.length = 0;
      let call = request(app)[method](`/api/${route}`).query(query).set('Cookie', cookie).set('X-DevRyan-CSRF', '1');
      if (header !== undefined) call = call.set('x-opencode-directory', header);
      const { status, text } = method === 'get' ? await call : await call.send(body ?? {});
      return { status, text, passed: passed.length };
    };
    const outside = async () => ({
      files: (await fs.readdir(other, { recursive: true })).filter((name) => !name.startsWith('.git')).sort(),
      secret: await fs.readFile(path.join(other, 'secret.txt'), 'utf8'),
      head: (await execFileAsync('git', ['rev-parse', 'HEAD'], { cwd: other })).stdout,
    });
    return { mine, other, ask, warmed, outside };
  };

  it('knows every path field that a route reads', async () => {
    const found = await readPathFields();
    expect(found).toEqual(Object.keys(PATH_FIELDS).sort());
    const { other, ask } = await createPathHarness('developer');
    for (const [name, who] of Object.entries(PATH_FIELDS)) {
      const inQuery = await ask('get', 'page-state/probe', { query: { [name]: other } });
      const inBody = await ask('post', 'page-state/probe', { body: { [name]: other } });
      expect([inQuery.passed, inBody.passed], name).toEqual(who === 'gate' ? [0, 0] : who === 'gate, body' ? [1, 0] : [1, 1]);
    }
  });

  /** The real accounts edge and orchestration routes over a real task ledger, with one task of each person. */
  const createTaskHarness = async (role, { ownsSession } = {}) => {
    const directory = await createGitRepo();
    const projectId = '64444444-4444-4444-8444-444444444444';
    const sessions = { own: 'ses_own', theirs: 'ses_theirs' };
    const row = (session_id, user_id) => ({ session_id, user_id, project_id: projectId, branch_name: 'main', archived_at: null });
    const harness = await createHarness({
      profiles: [fixtureProfile(role)], signedInRole: role,
      projects: [{ id: projectId, label: 'Project', repository_path: directory, remote_url: 'https://github.com/example/project.git', default_branch: 'main', status: 'active' }],
      accessRows: [{ user_id: USER_IDS[role], project_id: projectId, is_default: true, github_account_id: null }],
      branchRows: [{ user_id: USER_IDS[role], project_id: projectId, branch_name: 'main', workspace_path: directory, is_default: true }],
      ownershipRows: [row(sessions.own, USER_IDS[role]), row(sessions.theirs, '99999999-9999-4999-8999-999999999999')],
    });
    const { cookie } = await passwordLogin(harness, { role });
    let ledger = null;
    const runtime = createWebManagedOrchestrationRuntime({
      readAgentCatalog: async () => [{ name: 'explorer', mode: 'all' }], validateAgentExecution: async () => true,
      persistence: { load: async () => ledger, save: async (next) => { ledger = next; }, getDiagnostics: () => ({ recoveryWarning: 'quarantined: ses_theirs' }) },
      executor: { start: () => new Promise(() => {}), abort: async () => true, stop: async () => true, reconcile: async () => ({ state: 'running' }) },
    });
    await runtime.initialize();
    const tasks = {};
    for (const [who, rootSessionId] of Object.entries(sessions)) {
      const made = await runtime.handleRpc({ method: 'submit', params: {
        idempotencyKey: who, rootSessionId, parentTaskId: null, directory, mode: 'orchestrator', providerId: 'github-copilot',
        modelId: 'gpt-4.1', agent: 'explorer', variant: null, label: `label of ${who}`, prompt: `prompt of ${who}`,
      } });
      tasks[who] = (made.task ?? made).taskId;
    }
    const app = express();
    app.use('/api', (req, res, next) => harness.runtime.authController.requireAuth(req, res, next));
    registerManagedOrchestrationRoutes(app, { runtime, express, ownsSession: ownsSession === undefined ? harness.runtime.ownsSession : ownsSession });
    const ask = async (method, route, values = {}) => {
      const call = request(app)[method](`/api/orchestration/${route}`).set('Cookie', cookie).set('X-DevRyan-CSRF', '1');
      const { status, body } = await (method === 'get' ? call.query(values) : call.send(values));
      return { status, body };
    };
    const state = async (who) => (await runtime.getSnapshot({ rootSessionId: sessions[who] }));
    return { sessions, tasks, ask, state };
  };
  it('starts a child session for a limited person only below a session of their own', async () => {
    for (const role of ['developer', 'admin']) {
      const directory = await createGitRepo();
      const projectId = '65555555-5555-4555-8555-555555555555';
      const row = (session_id, user_id, archived_at = null) => ({ session_id, user_id, project_id: projectId, branch_name: 'main', archived_at });
      const harness = await createHarness({
        profiles: [fixtureProfile(role)], signedInRole: role,
        projects: [{ id: projectId, label: 'Project', repository_path: directory, remote_url: 'https://github.com/example/project.git', default_branch: 'main', status: 'active' }],
        accessRows: [{ user_id: USER_IDS[role], project_id: projectId, is_default: true, github_account_id: null }],
        branchRows: [{ user_id: USER_IDS[role], project_id: projectId, branch_name: 'main', workspace_path: directory, is_default: true }],
        ownershipRows: [row('ses_own', USER_IDS[role]), row('ses_theirs', '99999999-9999-4999-8999-999999999999')],
      });
      const { cookie } = await passwordLogin(harness, { role });
      const openCodeClient = domainClient(harness);
      const create = vi.fn(async ({ parentID }) => ({ id: `ses_new_${create.mock.calls.length}`, directory, title: 'New', parentID, time: { created: 1, updated: 1 } }));
      openCodeClient.sessions.create = create;
      const handlers = registerAdminRoutes(harness, { openCodeClient });
      const app = express();
      app.use(express.json());
      app.use('/api', (req, res, next) => harness.runtime.authController.requireAuth(req, res, next));
      app.post('/api/session', handlers.get('POST /api/session'));
      const start = async (body) => {
        create.mockClear();
        const { status, body: answer } = await request(app).post('/api/session').set('Cookie', cookie).set('X-DevRyan-CSRF', '1').send(body);
        return { status, answer, sent: create.mock.calls.map(([input]) => input.parentID) };
      };
      expect(await start({ title: 'New' }), role).toMatchObject({ status: 200, sent: [undefined] });
      expect(await start({ title: 'New', parentID: 'ses_own' }), role).toMatchObject({ status: 200, sent: ['ses_own'] });
      if (role === 'admin') {
        expect(await start({ title: 'New', parentID: 'ses_theirs' })).toMatchObject({ status: 200, sent: ['ses_theirs'] });
        continue;
      }
      const refused = await start({ title: 'New', parentID: 'ses_theirs' });
      expect(refused).toEqual({ status: 404, answer: expect.objectContaining({ error: 'Session not found' }), sent: [] });
      for (const parentID of ['ses_unknown', ' ses_own', '', null, 7, ['ses_own'], { id: 'ses_own' }]) {
        expect(await start({ title: 'New', parentID }), JSON.stringify(parentID)).toEqual(refused);
      }
    }
  }, 60_000);

  describe('the owner of a session that exists', () => {
    const OTHER = '99999999-9999-4999-8999-999999999999';
    const OWN_PROJECT = '65555555-5555-4555-8555-555555555555';
    const OTHER_PROJECT = '67777777-7777-4777-8777-777777777777';

    const createOwnedHarness = async ({ role = 'developer', project = OWN_PROJECT, known = true, ...options } = {}) => {
      const directory = await createGitRepo();
      const otherDirectory = project === OWN_PROJECT ? directory : await createGitRepo();
      const projectRow = (id, repository_path) => ({ id, label: id, repository_path, remote_url: 'https://github.com/example/project.git', default_branch: 'main', status: 'active' });
      const theirs = { session_id: 'ses_theirs', user_id: OTHER, project_id: project, branch_name: 'main', public_directory: '/projects/theirs/main', archived_at: null };
      const harness = await createHarness({
        profiles: [fixtureProfile(role)], signedInRole: role,
        projects: [projectRow(OWN_PROJECT, directory), ...(project === OWN_PROJECT ? [] : [projectRow(project, otherDirectory)])],
        accessRows: [{ user_id: USER_IDS[role], project_id: OWN_PROJECT, is_default: true, github_account_id: null }],
        branchRows: [{ user_id: USER_IDS[role], project_id: OWN_PROJECT, branch_name: 'main', workspace_path: directory, is_default: true }],
        ownershipRows: known ? [theirs] : [],
        ...options,
      });
      const { cookie } = await passwordLogin(harness, { role });
      const openCodeClient = domainClient(harness);
      let answeredId = null;
      // OpenCode answers a known id with the session that has it.
      const create = vi.fn(async ({ id }) => {
        const session = id ?? answeredId ?? 'ses_new';
        return { id: session, directory: session === 'ses_theirs' ? otherDirectory : directory, title: 'T', time: { created: 1, updated: 1 } };
      });
      const remove = vi.fn(async () => true);
      const fork = vi.fn();
      Object.assign(openCodeClient.sessions, { create, remove, fork });
      const handlers = registerAdminRoutes(harness, { openCodeClient });
      const app = express();
      app.use(express.json());
      app.use('/api', (req, res, next) => harness.runtime.authController.requireAuth(req, res, next));
      for (const route of ['/api/session', '/api/session/:sessionID/fork']) app.post(route, handlers.get(`POST ${route}`));
      const theirPrincipal = { scope: 'managed', role: 'developer', id: OTHER, assignments: [{
        projectId: project, branchName: 'main', publicDirectory: '/projects/theirs/main', repositoryPath: otherDirectory, isDefault: true }] };
      return {
        harness, create, remove, fork, theirs,
        answerWith: (id) => { answeredId = id; },
        start: (body, route = '') => request(app).post(`/api/session${route && `/${route}`}`).set('Cookie', cookie).set('X-DevRyan-CSRF', '1').send(body),
        expectUntouched: async ({ local = true } = {}) => {
          expect.soft(harness.getOwnership('ses_theirs')).toMatchObject(theirs);
          expect.soft(remove).not.toHaveBeenCalled();
          if (local) expect.soft(await harness.runtime.ownsSession(theirPrincipal, 'ses_theirs')).toBe(true);
        },
      };
    };

    const CASES = [
      ['in the same project', {}], ['in another project', { project: OTHER_PROJECT }],
      ['when the owner cannot be written', { ownershipWriteFailures: 4 }],
    ];

    it.each(CASES.flatMap(([name, options]) => ['developer', 'admin'].map((role) => [role, name, { ...options, role }])))(
      'refuses a new session with an id from a %s %s', async (_role, _name, options) => {
        const { create, start, expectUntouched } = await createOwnedHarness(options);
        for (const id of ['ses_theirs', 'ses_unused', null, '']) {
          const answer = await start({ title: 'New', id });
          expect.soft(answer.status, String(id)).toBe(400);
        }
        expect.soft(create).not.toHaveBeenCalled();
        await expectUntouched();
      }, 60_000);

    it.each(CASES)('keeps the owner when the server answers with a session that exists, %s', async (_name, options) => {
      const { harness, start, answerWith, expectUntouched } = await createOwnedHarness(options);
      answerWith('ses_theirs');
      expect.soft((await start({ title: 'New' })).status).toBe(502);
      await expectUntouched();
      expect.soft(harness.onManagedSessionOwnershipCommitted).not.toHaveBeenCalled();
    }, 60_000);

    it.each([['the write is refused', {}], ['the owner cannot be written', { ownershipWriteFailures: 4 }]])(
      'keeps an owner only the accounts service knows when %s', async (_name, options) => {
        const { harness, theirs, start, answerWith, expectUntouched } = await createOwnedHarness({ known: false, ...options });
        harness.addOwnership(theirs);
        answerWith('ses_theirs');
        expect.soft((await start({ title: 'New' })).status).toBeGreaterThanOrEqual(500);
        await expectUntouched({ local: false });
      }, 60_000);

    it('records the owner once when the answer to the first write is lost', async () => {
      const { harness, start, remove } = await createOwnedHarness({ ownershipAnswersLost: 1 });
      expect((await start({ title: 'New' })).status).toBe(200);
      expect(harness.getOwnership('ses_new')).toMatchObject({ user_id: USER_IDS.developer });
      expect(remove).not.toHaveBeenCalled();
    }, 60_000);

    it('neither takes over nor deletes a session that a fork answers with', async () => {
      const { harness, start, fork, expectUntouched } = await createOwnedHarness();
      expect((await start({ title: 'New' })).status).toBe(200);
      fork.mockResolvedValue({ id: 'ses_theirs', title: 'T', time: { created: 1, updated: 1 } });
      expect.soft((await start({}, 'ses_new/fork')).status).toBe(502);
      expect(fork).toHaveBeenCalledTimes(1);
      await expectUntouched();
      expect(harness.getOwnership('ses_new')).toMatchObject({ user_id: USER_IDS.developer });
    }, 60_000);
  });

  const TASK_CALLS = [
    ['get', '', {}], ['post', '/cancel', {}], ['post', '/auto-resume', { enabled: false }],
    ['post', '/acknowledge', { action: 'abandon', idempotencyKey: 'ack-1' }],
    ['post', '/verification/waive', { checks: [], reason: 'none' }],
  ];
  const HANDOFF = { fromMode: 'orchestrator', toMode: 'builder', confirm: true, idempotencyKey: 'handoff-1' };

  const expectNothingOfOthers = async ({ sessions, tasks, ask, state }) => {
    const before = await state('theirs');
    expect(before.tasks).toHaveLength(1);
    const unknown = 'dvr_task_unknown';
    for (const [method, route, values] of TASK_CALLS) {
      for (const rootSessionId of [sessions.theirs, sessions.own, undefined]) {
        const theirs = await ask(method, `task/${tasks.theirs}${route}`, { ...values, rootSessionId });
        const missing = await ask(method, `task/${unknown}${route}`, { ...values, rootSessionId });
        expect.soft(theirs.status, `${method} ${route} ${rootSessionId}`).toBe(404);
        expect.soft(JSON.stringify(theirs).replaceAll(tasks.theirs, unknown)).toBe(JSON.stringify(missing));
      }
    }
    expect.soft(await ask('post', 'handoff', { ...HANDOFF, rootSessionId: sessions.theirs }))
      .toEqual(await ask('post', 'handoff', { ...HANDOFF, rootSessionId: 'ses_unknown' }));
    expect.soft((await ask('post', 'handoff', { ...HANDOFF, rootSessionId: sessions.theirs })).status).toBe(404);
    expect.soft(await ask('get', 'snapshot', { rootSessionId: sessions.theirs })).toEqual(await ask('get', 'snapshot', { rootSessionId: 'ses_unknown' }));
    const all = await ask('get', 'snapshot');
    expect(all.status).toBe(200);
    expect.soft(JSON.stringify(all.body)).not.toContain('theirs');
    expect.soft(await state('theirs')).toEqual(before);
    return all.body;
  };

  it('shows and changes a limited person only the managed tasks of their own sessions', async () => {
    const harness = await createTaskHarness('developer');
    const { sessions, tasks, ask, state } = harness;
    const seen = await expectNothingOfOthers(harness);
    expect(seen.tasks.map((task) => task.taskId)).toEqual([tasks.own]);
    const own = (method, route, values) => ask(method, `task/${tasks.own}${route}`, { ...values, rootSessionId: sessions.own });
    expect((await ask('get', 'snapshot', { rootSessionId: sessions.own })).body.tasks).toHaveLength(1);
    expect((await own('get', '')).status).toBe(200);
    expect((await own('post', '/cancel')).status).toBe(200);
    expect((await state('own')).tasks[0].status).not.toBe('running');
    // Both reach the task itself: its own rules answer, not the owner check.
    expect((await own('post', '/auto-resume', { enabled: false })).status).not.toBe(404);
    expect((await own('post', '/acknowledge', { action: 'abandon', idempotencyKey: 'ack-1' })).status).not.toBe(404);
    expect(await ask('post', 'handoff', { ...HANDOFF, rootSessionId: sessions.own })).toMatchObject({ status: 200, body: { state: 'clear' } });
  }, 60_000);

  it.each([['missing', null], ['failing', async () => { throw new Error('not reachable'); }], ['unclear', async () => 'yes']])(
    'shows a limited person no managed task when the owner check is %s', async (_name, ownsSession) => {
      const harness = await createTaskHarness('developer', { ownsSession });
      expect((await expectNothingOfOthers(harness)).tasks).toEqual([]);
      expect((await harness.ask('get', `task/${harness.tasks.own}`, { rootSessionId: harness.sessions.own })).status).toBe(404);
    }, 60_000);

  it('leaves an administrator every managed task, without an owner check', async () => {
    const { sessions, tasks, ask } = await createTaskHarness('admin', { ownsSession: async () => false });
    expect((await ask('get', 'snapshot')).body.tasks.map((task) => task.taskId).sort()).toEqual(Object.values(tasks).sort());
    expect((await ask('get', `task/${tasks.theirs}`, { rootSessionId: sessions.theirs })).status).toBe(200);
    expect((await ask('post', `task/${tasks.theirs}/cancel`, { rootSessionId: sessions.theirs })).status).toBe(200);
    expect((await ask('post', 'handoff', { ...HANDOFF, rootSessionId: sessions.theirs })).status).toBe(200);
  }, 60_000);

  it('names the project as a limited person\'s home, and nothing of the host', async () => {
    const limited = await createPathHarness('developer');
    const answer = await limited.ask('get', 'fs/home');
    expect(JSON.parse(answer.text)).toEqual({ home: limited.mine, configDirectory: null });
    expect(answer.text).not.toContain(limited.other);
    const administrator = await createPathHarness('admin');
    expect(JSON.parse((await administrator.ask('get', 'fs/home')).text)).toEqual({
      home: administrator.other, configDirectory: path.join(administrator.mine, '.config'),
    });
  });

  it('lets a limited person reach no other project on any kind of route', async () => {
    const { mine, ask, outside } = await createPathHarness('developer');
    const before = await outside();
    const link = path.join(mine, 'link');
    const places = [link, path.join(mine, 'to-twin'), path.join(mine, 'twin '),
      ...Object.values(PADS).flatMap((pad) => [`${link}${pad}`, `${pad}${link}`, `${link}/${pad}`, `${mine}/sub/../link${pad}`])];
    for (const [family, routes] of Object.entries(FAMILIES)) {
      for (const [method, route, field, where = method === 'get' ? 'query' : 'body'] of routes) {
        for (const place of places) {
          const answer = await ask(method, route, { [where]: { [field]: place } });
          const label = `${family}: ${method} ${route} ${field}=${JSON.stringify(place.slice(mine.length))}`;
          expect([400, 403, 404], label).toContain(answer.status);
          expect(answer.passed, label).toBe(0);
          expect(answer.text, label).not.toMatch(/secret|elsewhere/);
        }
      }
    }
    // The header, as it is and encoded once.
    for (const place of places) {
      for (const header of [encodeURIComponent(place), ...(/^[\x21-\x7e][\x20-\x7e]*[\x21-\x7e]$/.test(place) ? [place] : [])]) {
        for (const route of ['fs/list', 'git/status', 'permission']) {
          expect(await ask('get', route, { header }), `${route} ${JSON.stringify(header.slice(-14))}`).toMatchObject({ status: 403, passed: 0 });
        }
      }
    }
    expect(await outside()).toEqual(before);
  }, 60_000);

  it('follows no folder that Git names to another project', async () => {
    const { mine, other, ask, outside } = await createPathHarness('developer');
    const before = await outside();
    // A worktree and a repository in folders whose names end in a space, each next to a link without it.
    await git(mine, 'worktree', 'add', '-q', '-b', 'topic', path.join(mine, 'tree '));
    await git(mine, 'init', '-q', path.join(mine, 'twin '));
    await fs.symlink(other, path.join(mine, 'tree'));
    await fs.mkdir(path.join(mine, 'twin ', 'inner'));
    for (const directory of [mine, path.join(mine, 'twin ', 'inner'), path.join(mine, 'tree ', '.git')]) {
      for (const route of ['worktrees', 'status', 'branches', 'worktree-type', 'worktree-root', 'log']) {
        expect((await ask('get', `git/${route}`, { query: { directory } })).text, `${route} ${directory}`).not.toMatch(/secret/);
      }
      for (const [route, body] of [['branches', { name: 'new' }], ['checkout', { branch: 'topic' }], ['pull', {}], ['fetch', {}]]) {
        await ask('post', `git/${route}`, { query: { directory }, body });
      }
    }
    const { status } = await runWithRequestPrincipal({ scope: 'managed', role: 'developer', assignments: [{ repositoryPath: mine }] },
      () => getRangeDiff(path.join(mine, 'tree '), { base: 'main', head: 'topic', path: 'README.md' }).then(() => ({}), (error) => ({ status: error.statusCode })));
    expect(status).toBe(403);
    expect(await outside()).toEqual(before);
  }, 30_000);

  it('takes a path from a limited person only as text, and starts no list outside the project', async () => {
    const { mine, other, ask, warmed } = await createPathHarness('developer');
    for (const value of [[other], { href: `file://${other}`, protocol: 'file:', pathname: other }, 1]) {
      for (const [route, field] of [['terminal/create', 'cwd'], ['fs/write', 'path'], ['git/validate-directory', 'directory']]) {
        expect(await ask('post', route, { body: { [field]: value } }), `${route} ${JSON.stringify(value)}`).toMatchObject({ status: 403, passed: 0 });
      }
    }
    expect((await ask('post', 'page-state/probe', { body: { directory: null } })).passed).toBe(1);
    const home = await ask('get', 'fs/list');
    expect(home.status).toBe(200);
    expect(JSON.parse(home.text).path).toBe(mine);
    // This body is read behind the gate.
    for (const directory of [other, path.join(mine, 'link'), `${path.join(mine, 'link')} `, `\u00a0${path.join(mine, 'link')}`]) {
      expect((await ask('post', 'startup/agent-runtime-warmup', { body: { directory } })).status, directory).toBe(403);
    }
    expect(warmed).toEqual([]);
    for (const body of [{ directory: mine }, {}]) expect((await ask('post', 'startup/agent-runtime-warmup', { body })).status).toBe(200);
    expect(warmed).toEqual([mine, null]);
  });

  it('stays with the folder it checked while another program swaps links in and out', async () => {
    const { mine, other, ask, outside } = await createPathHarness('developer');
    const at = (name) => path.join(mine, name);
    await execFileAsync('git', ['init', '-q', at('swap')]);
    await fs.writeFile(path.join(at('swap'), 'own.txt'), 'own\n');
    await fs.symlink(other, at('other-link'));
    const before = await outside();
    const swapper = spawn(process.execPath, ['-e', `
      const { renameSync } = require('node:fs'), root = ${JSON.stringify(mine + path.sep)};
      const move = (from, to) => { try { renameSync(root + from, root + to); } catch {} };
      const pause = () => { const end = performance.now() + Math.random(); while (performance.now() < end); };
      process.stdout.write('ready');
      for (;;) { move('swap', 'aside'); move('other-link', 'swap'); pause(); move('swap', 'other-link'); move('aside', 'swap'); pause(); }
    `], { stdio: ['ignore', 'pipe', 'ignore'] });
    const answers = { own: 0, refused: 0 };
    try {
      await once(swapper.stdout, 'data');
      const reads = [
        [60, 'fs/list', () => ({ path: at('swap') })], [60, 'fs/stat', () => ({ path: at('swap/secret.txt'), allowOutsideWorkspace: 'true' })],
        [60, 'fs/read', () => ({ path: at('swap/secret.txt'), allowOutsideWorkspace: 'true' })],
        [40, 'git/status', () => ({ directory: at('swap') })], [15, 'git/file-diff', () => ({ directory: at('swap'), path: 'secret.txt' })],
        [15, 'git/branches', () => ({ directory: at('swap') })], [15, 'git/log', () => ({ directory: at('swap') })],
      ];
      for (const [times, route, query] of reads) {
        for (let turn = 0; turn < times; turn += 1) {
          const answer = await ask('get', route, { query: query() });
          // The own folder has no such file; a diff repeats the name it was asked for.
          expect(answer.text, route).not.toMatch(/elsewhere|test: init/);
          if (route !== 'git/file-diff') expect(answer.text, route).not.toContain('secret');
          answers[answer.status === 200 ? 'own' : 'refused'] += 1;
        }
      }
      for (let turn = 0; turn < 60; turn += 1) {
        await ask('post', 'fs/mkdir', { body: { path: at(`swap/made/deep-${turn}`) } });
        await ask('post', 'fs/write', { body: { path: at(`swap/new-${turn}/file.txt`), content: 'x' } });
        await ask('post', 'fs/write', { body: { path: at('swap/secret.txt'), content: 'changed' } });
        await ask('post', 'fs/rename', { body: { oldPath: at('swap/secret.txt'), newPath: at('taken.txt') } });
        await ask('post', 'fs/delete', { body: { path: at('swap/secret.txt') } });
      }
    } finally {
      swapper.kill('SIGKILL');
      await once(swapper, 'close');
    }
    expect(await outside()).toEqual(before);
    expect(answers.own).toBeGreaterThan(0);
  }, 180_000);

  // About 40 requests, half of them real Git runs: 8 s alone, over 15 s on a busy machine.
  it('serves a limited person the own project, and an administrator every path as before', async () => {
    const own = await createPathHarness('developer');
    for (const place of [own.mine, `${own.mine}/sub`, `${own.mine}/sub/`, `${own.mine}/sub/../sub`]) {
      expect((await own.ask('get', 'fs/list', { query: { path: place } })).status, place).toBe(200);
      expect((await own.ask('get', 'git/status', { query: { directory: place } })).status, place).toBe(200);
      expect((await own.ask('get', 'page-state/probe', { header: encodeURIComponent(place) })).passed, place).toBe(1);
    }
    const admin = await createPathHarness('admin');
    for (const pad of ['', ...Object.values(PADS)]) {
      for (const place of [`${admin.mine}/link${pad}`, `${pad}${admin.other}`]) {
        const list = await admin.ask('get', 'fs/list', { query: { path: place } });
        expect(list.status, JSON.stringify(place)).toBe(200);
        expect(list.text).toContain('secret.txt');
        expect((await admin.ask('get', 'git/status', { query: { directory: place } })).status, JSON.stringify(place)).toBe(200);
      }
    }
    expect(JSON.parse((await admin.ask('get', 'fs/list')).text).path).toBe(admin.other);
  }, 60_000);
});

describe('multi-user failure projection runtime', () => {
  // The real accounts edge, browser facade, client and location check; only the controller is a stand-in. A released
  // controller ends when a directory it is asked for is not, letter by letter, a path of its launch.
  const createSpellingHarness = async (role) => {
    const mine = await createGitRepo();
    const other = path.join(await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-other-project-'))), 'Other');
    temporaryDirectories.push(path.dirname(other));
    await fs.mkdir(other);
    const cafe = path.join(mine, 'Caf\u00e9'), sub = path.join(mine, 'sub');
    for (const folder of [cafe, sub]) await fs.mkdir(folder);
    for (const name of ['link', 'th\u00e9']) await fs.symlink(other, path.join(mine, name));
    const open = [mine, other, sub, await fs.realpath(cafe)];
    const projectId = '63333333-3333-4333-8333-333333333333', userId = USER_IDS[role];
    const harness = await createHarness({
      profiles: [fixtureProfile(role)], signedInRole: role,
      projects: [{ id: projectId, label: 'Project', repository_path: mine, remote_url: 'https://github.com/example/project.git', default_branch: 'main', status: 'active' }],
      accessRows: [{ user_id: userId, project_id: projectId, is_default: true, github_account_id: null }],
      branchRows: [{ user_id: userId, project_id: projectId, branch_name: 'main', workspace_path: mine, is_default: true }],
    });
    const { cookie } = await passwordLogin(harness, { role });
    const sent = [];
    const fetchImpl = async (url, init) => {
      const target = new URL(url), body = init.body ? JSON.parse(init.body) : {};
      const header = init.headers['x-opencode-directory'];
      const directory = body.location?.directory ?? target.searchParams.get('directory') ?? (header && decodeURIComponent(header));
      if (directory !== undefined) sent.push(directory);
      return Response.json({ data: [] });
    };
    const authorization = createNativeAuthorization({ locations: open.map((directory) => ({ directory })),
      manifest: { inputs: { nativeRegistrations: [], reviewedPlugins: [] } }, getRequestPrincipal, getMultiUserRuntime: () => harness.runtime });
    const getRuntime = () => ({ generation: 2, baseUrl: 'http://127.0.0.1:1', apiVersion: 2 });
    const { launchDirectory, assertOpenLocation } = authorization;
    const openCodeClient = createOpenCodeClient({ getRuntime, fetchImpl, launchDirectory, assertOpenLocation });
    const app = express();
    app.use('/api', (req, res, next) => harness.runtime.authController.requireAuth(req, res, next));
    registerQuestionRoutes(app, { openCodeClient });
    app.use('/api', createOpenCodeV2FacadeRouter({ openCodeClient, getOpenCodeRuntime: getRuntime, getOpenCodeAuthHeaders: () => ({}),
      resolveRequestDirectory: () => other, fetchImpl, launchDirectory, assertOpenLocation, integrations: {} }));
    /** One spelling on every kind of route: what was answered, and which directories reached the controller. */
    const ask = async ({ query = '', header }, routes = ['agent', 'permission', 'question', 'command', 'vcs', 'mcp', 'child']) => {
      const answers = [];
      for (const route of routes) {
        sent.length = 0;
        const child = route === 'child';
        let call = request(app)[child ? 'post' : 'get'](`/api/${child ? 'session' : route}${query && `?${query}`}`).set('Cookie', cookie).set('X-DevRyan-CSRF', '1');
        if (header !== undefined) call = call.set('x-opencode-directory', header);
        const { status } = child ? await call.send({ title: 'child', parentID: 'ses_parent' }) : await call;
        answers.push({ route, status, sent: [...sent] });
      }
      return answers;
    };
    return { mine, other, sub, cafe, open, ask };
  };
  const inQuery = (...values) => ({ query: values.map((value) => `directory=${encodeURIComponent(value)}`).join('&') });
  const inHeader = (value) => ({ header: encodeURIComponent(value) });

  it('gives a limited person no other project through any spelling of a link to it', async () => {
    const { mine, other, ask } = await createSpellingHarness('developer');
    const link = path.join(mine, 'link');
    const spellings = {
      link: inQuery(link), 'link in the header': inHeader(link), 'link not encoded': { header: link },
      'space after': inQuery(`${link} `), 'space before': inQuery(` ${link}`), 'space after, header': inHeader(`${link} `),
      tab: inQuery(`${link}\t`), 'no-break space': inQuery(`${link}\u00a0`),
      'encoded once more': inHeader(encodeURIComponent(link)), 'one letter encoded': { header: `${mine}/lin%6B` }, 'one letter encoded, query': inQuery(`${mine}/lin%6B`),
      'encoded slash': { header: `${mine}%2Flink` }, 'encoded parent': { header: `${mine}/%2e%2e/${path.relative(path.dirname(mine), other)}` },
      parent: inQuery(`${mine}/sub/../link`), 'parent, header': { header: `${mine}/sub/..%2Flink` }, 'parent of the link': inQuery(`${link}/../Other`),
      'slash after': inQuery(`${link}/`), 'slashes after': inQuery(`${link}//`), 'dot after': inQuery(`${link}/.`), 'dot in the name': inQuery(`${link}.`),
      'letter case': inQuery(path.join(mine, 'LINK')), 'letter case, header': inHeader(path.join(mine, 'LINK')),
      NFC: inQuery(path.join(mine, 'th\u00e9')), NFD: inQuery(path.join(mine, 'the\u0301')), 'NFD, header': inHeader(path.join(mine, 'the\u0301')),
      'the project itself': inQuery(other), 'link first of two': inQuery(link, mine), 'list in the header': { header: `${link}, ${mine}` },
      'own header, link query': { ...inQuery(link), ...inHeader(mine) }, 'link header, own query': { ...inQuery(mine), ...inHeader(link) },
      'empty query': { query: 'directory=' }, 'blank query': { query: 'directory=%20' },
    };
    for (const [label, spelling] of Object.entries(spellings)) {
      for (const { route, status, sent } of await ask(spelling)) {
        expect(sent, `${label}: ${route}`).toEqual([]);
        // The question list reads the query only, so without one it names no directory; a control character is malformed.
        const malformed = (route === 'question' && !spelling.query) || label === 'tab';
        expect(malformed ? [400, 403] : [403], `${label}: ${route}`).toContain(status);
      }
    }
    // Not a path field of the accounts' translation.
    expect(await ask({ query: `workspace=${encodeURIComponent(other)}` }, ['question'])).toEqual([{ route: 'question', status: 403, sent: [] }]);
  });

  it.each(['developer', 'admin'])('serves a %s an own project under every spelling that names it, always as its launch does', async (role) => {
    const { mine, other, sub, cafe, open, ask } = await createSpellingHarness(role);
    const sameCase = await fs.realpath(path.join(mine, 'SUB')).catch(() => null) === sub;
    const sameForm = await fs.realpath(path.join(mine, 'Cafe\u0301')).catch(() => null) === await fs.realpath(cafe);
    const link = path.join(mine, 'link'), admin = role === 'admin';
    const works = [
      [inQuery(mine), mine], [inHeader(mine), mine], [{ header: mine }, mine], [inQuery(`${sub}/`), sub], [inQuery(`${sub}/.`), sub], [inHeader(`${sub}//`), sub],
      [inQuery(`${mine}/sub/../sub`), sub], [{ header: `${mine}%2Fsub` }, sub], [inQuery(cafe), await fs.realpath(cafe)],
      ...(sameCase ? [[inQuery(path.join(mine, 'SUB')), sub]] : []), ...(sameForm ? [[inHeader(path.join(mine, 'Cafe\u0301')), await fs.realpath(cafe)]] : []),
      [inQuery(mine, link), mine], [{ ...inQuery(mine), ...inHeader(mine) }, mine],
      ...(admin ? [[inQuery(link), other], [inHeader(link), other], [inQuery(`${link}/`), other], [inQuery(other), other]] : []),
    ];
    for (const [spelling, expected] of works) {
      // The question list reads the query only, and `mcp` is no page of a developer.
      const routes = ['agent', 'permission', 'command', 'vcs', ...(spelling.query ? ['question'] : []), ...(admin ? ['mcp'] : [])];
      for (const { route, status, sent } of await ask(spelling, routes)) {
        expect(status, `${JSON.stringify(spelling)}: ${route}`).toBe(200);
        expect([...new Set(sent)], `${JSON.stringify(spelling)}: ${route}`).toEqual([expected]);
      }
    }
    // Any other text is refused or served, but never sent as it came.
    for (const spelling of [inQuery(`${sub} `), inQuery(` ${sub}`), inHeader(`${sub} `), inQuery(`${sub}.`), inHeader(encodeURIComponent(sub)),
      inQuery(path.join(mine, 'closed')), inQuery(path.join(mine, 'SUB')), inQuery(path.join(mine, 'Cafe\u0301')), { query: 'directory=' },
      { header: `${mine}/%2e%2e/${path.basename(mine)}/sub` }, { ...inQuery(sub), ...inHeader(mine) }]) {
      for (const { route, status, sent } of await ask(spelling)) {
        expect(open, `${JSON.stringify(spelling)}: ${route}`).toEqual(expect.arrayContaining(sent));
        if (sent.length === 0) expect([400, 403], `${JSON.stringify(spelling)}: ${route}`).toContain(status);
      }
    }
  });

  it('attributes an unassigned owned-session failure and deduplicates reconnect replay', async () => {
    const projectId = '33333333-3333-4333-8333-333333333333';
    const harness = await createHarness({
      accessRows: [],
      branchRows: [],
      ownershipRows: [{
        session_id: 'ses_unassigned_error',
        user_id: USER_IDS.developer,
        project_id: projectId,
        branch_name: 'developer',
        public_directory: '/private/unassigned-worktree',
        archived_at: null,
        created_at: new Date().toISOString(),
        updated_at: new Date().toISOString(),
      }],
    });
    await harness.runtime.recordOpenCodeActivity({
      type: 'message.updated',
      properties: {
        info: {
          id: 'msg_error',
          sessionID: 'ses_unassigned_error',
          role: 'assistant',
          providerID: 'openai',
          modelID: 'gpt-5',
          agent: 'build',
        },
      },
    });
    const failure = {
      type: 'message.part.updated',
      properties: {
        part: {
          id: 'tool_error',
          messageID: 'msg_error',
          sessionID: 'ses_unassigned_error',
          type: 'tool',
          tool: 'bash',
          state: {
            status: 'error',
            input: { command: 'must not be retained' },
            output: 'must not be retained',
            error: 'Failed under /private/unassigned-worktree with Authorization: Bearer abcdefghijklmnopqrstuvwxyz',
          },
        },
      },
    };

    expect(await harness.runtime.recordOpenCodeActivity(failure)).toBe(true);
    expect(await harness.runtime.recordOpenCodeActivity(failure)).toBe(false);
    const event = await waitForAudit(harness, 'tool.failed', 'tool_error');

    expect(event).toMatchObject({
      actor_user_id: USER_IDS.developer,
      actor_role: 'developer',
      action: 'tool.failed',
      target_id: 'tool_error',
      project_id: projectId,
      session_id: 'ses_unassigned_error',
      success: false,
      metadata: {
        kind: 'tool',
        providerId: 'openai',
        modelId: 'gpt-5',
        agent: 'build',
      },
    });
    expect(JSON.stringify(event)).not.toContain('must not be retained');
    expect(JSON.stringify(event)).not.toContain('/private/unassigned-worktree');
    expect(JSON.stringify(event)).not.toContain('abcdefghijklmnopqrstuvwxyz');
    expect(harness.auditEvents.filter((candidate) => candidate.action === 'tool.failed')).toHaveLength(1);
  });

  it('uses the authoritative managed worktree for paths and appends recovery after continuation and idle', async () => {
    const repositoryPath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-active-worktree-'));
    temporaryDirectories.push(repositoryPath);
    // An empty repository has no root commit, so project-ID discovery falls
    // back to the managed ID instead of discovering the enclosing checkout.
    await git(repositoryPath, 'init', '-b', 'main');
    const projectId = '43333333-3333-4333-8333-333333333333';
    const activeDirectory = path.join(getOpenCodeDataPath(), 'worktree', projectId, 'massine');
    const missingTarget = path.join(
      activeDirectory,
      'src',
      'components',
      'SupportWidget',
      'SupportWidget.test.tsx',
    );
    const harness = await createHarness({
      projects: [{
        id: projectId,
        label: 'Managed project',
        repository_path: repositoryPath,
        remote_url: null,
        default_branch: 'developer',
        status: 'active',
      }],
      accessRows: [{
        user_id: USER_IDS.developer,
        project_id: projectId,
        is_default: true,
        github_account_id: null,
      }],
      branchRows: [{
        user_id: USER_IDS.developer,
        project_id: projectId,
        branch_name: 'developer',
        workspace_path: repositoryPath,
        is_default: true,
      }],
      ownershipRows: [{
        session_id: 'ses_active_worktree',
        user_id: USER_IDS.developer,
        project_id: projectId,
        branch_name: 'developer',
        public_directory: repositoryPath,
        archived_at: null,
      }],
    });

    await harness.runtime.recordOpenCodeActivity({
      type: 'session.created',
      properties: { info: { id: 'ses_active_worktree', directory: activeDirectory } },
    });
    const failure = {
      type: 'message.part.updated',
      properties: {
        part: {
          id: 'tool_missing_target',
          sessionID: 'ses_active_worktree',
          type: 'tool',
          tool: 'read',
          state: {
            status: 'error',
            input: { path: missingTarget },
            error: `ENOENT: no such file or directory, open '${missingTarget}'`,
          },
        },
      },
    };

    expect(await harness.runtime.recordOpenCodeActivity(failure)).toBe(true);
    const event = await waitForAudit(harness, 'tool.failed', 'tool_missing_target');
    expect(event).toMatchObject({
      diagnostic_impact: 'low',
      diagnostic_source: 'observed',
      metadata: {
        failureClass: 'filesystem_target',
        paths: ['src/components/SupportWidget/SupportWidget.test.tsx'],
      },
    });
    expect(event.metadata.failureText).toMatch(/<WORKTREE_[A-Fa-f0-9]{12}>\//);
    expect(event.metadata.failureText).not.toContain(os.homedir());

    await harness.runtime.recordOpenCodeActivity({
      type: 'message.part.updated',
      properties: {
        part: {
          id: 'tool_rediscovered',
          sessionID: 'ses_active_worktree',
          type: 'tool',
          tool: 'read',
          state: { status: 'completed', input: { path: 'src/components/SupportWidget/__tests__/SupportWidget.test.tsx' } },
        },
      },
    });
    expect(await harness.runtime.recordOpenCodeActivity({
      type: 'session.status',
      properties: { sessionID: 'ses_active_worktree', status: { type: 'idle' } },
    })).toBe(true);
    const recovered = await waitForAudit(harness, 'diagnostic.recovered', event.event_id);
    expect(recovered).toMatchObject({
      target_type: 'activity_event',
      target_id: event.event_id,
      session_id: 'ses_active_worktree',
      metadata: { originalEventId: event.event_id, outcome: 'recovered' },
    });
    expect(harness.auditEvents.filter((candidate) => (
      candidate.action === 'diagnostic.recovered' && candidate.target_id === event.event_id
    ))).toHaveLength(1);
  });

  it('appends unresolved for a terminal session failure and never downgrades it on later idle', async () => {
    const projectId = '53333333-3333-4333-8333-333333333333';
    const harness = await createHarness({
      ownershipRows: [{
        session_id: 'ses_terminal_error',
        user_id: USER_IDS.developer,
        project_id: projectId,
        branch_name: 'developer',
        public_directory: '/private/terminal-worktree',
        archived_at: null,
      }],
    });

    expect(await harness.runtime.recordOpenCodeActivity({
      type: 'session.error',
      properties: {
        sessionID: 'ses_terminal_error',
        error: {
          name: 'APIError',
          data: { message: 'Terminal provider failure', isRetryable: false },
        },
      },
    })).toBe(true);
    const event = await waitForAudit(harness, 'session.error', 'ses_terminal_error');
    expect(event).toMatchObject({
      diagnostic_impact: 'high',
      diagnostic_source: 'observed',
      metadata: { failureClass: 'session_runtime', retryable: false },
    });
    expect(await waitForAudit(harness, 'diagnostic.unresolved', event.event_id)).toMatchObject({
      target_id: event.event_id,
      metadata: { outcome: 'unresolved' },
    });

    await harness.runtime.recordOpenCodeActivity({
      type: 'message.part.updated',
      properties: {
        part: {
          id: 'tool_after_terminal',
          sessionID: 'ses_terminal_error',
          type: 'tool',
          tool: 'read',
          state: { status: 'completed' },
        },
      },
    });
    await harness.runtime.recordOpenCodeActivity({
      type: 'session.status',
      properties: { sessionID: 'ses_terminal_error', status: { type: 'idle' } },
    });
    expect(harness.auditEvents.some((candidate) => (
      candidate.action === 'diagnostic.recovered' && candidate.target_id === event.event_id
    ))).toBe(false);
  });
});

describe('multi-user authentication runtime', () => {
  it.each(['devryan', 'openchamber'])('filters %s managed-task events by root-session ownership', async (eventPrefix) => {
    const repositoryPath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-managed-task-events-'));
    temporaryDirectories.push(repositoryPath);
    const project = {
      id: '33333333-3333-4333-8333-333333333333',
      label: 'Managed Task Project',
      repository_path: repositoryPath,
      remote_url: null,
      default_branch: 'main',
      status: 'active',
    };
    const ownership = (sessionId, userId) => ({
      session_id: sessionId,
      user_id: userId,
      project_id: project.id,
      branch_name: 'main',
      public_directory: '/projects/managed-task/main',
      archived_at: null,
    });
    const harness = await createHarness({
      projects: [project],
      accessRows: [
        { user_id: USER_IDS.developer, project_id: project.id, is_default: true, github_account_id: null },
        { user_id: USER_IDS.admin, project_id: project.id, is_default: true, github_account_id: null },
      ],
      branchRows: [
        { user_id: USER_IDS.developer, project_id: project.id, branch_name: 'main', workspace_path: repositoryPath, is_default: true },
        { user_id: USER_IDS.admin, project_id: project.id, branch_name: 'main', workspace_path: repositoryPath, is_default: true },
      ],
      ownershipRows: [
        ownership('developer-root', USER_IDS.developer),
        ownership('foreign-root', USER_IDS.admin),
      ],
    });
    const login = await passwordLogin(harness);
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
    const filterGlobalEvent = (payload) => harness.runtime.filterEventForPrincipal(principal, {
      payload,
      directory: 'global',
    });
    const managedTaskEvent = (task) => ({
      type: `${eventPrefix}:managed-task`,
      properties: { owner: 'devryan', task },
    });

    const running = managedTaskEvent({
      taskId: 'dvr_task_running',
      rootSessionId: 'developer-root',
      status: 'running',
    });
    const terminal = managedTaskEvent({
      taskId: 'dvr_task_terminal',
      rootSessionId: 'developer-root',
      status: 'completed',
      resultEnvelope: { taskId: 'dvr_task_terminal', status: 'completed' },
    });
    const acknowledged = managedTaskEvent({
      taskId: 'dvr_task_acknowledged',
      rootSessionId: 'developer-root',
      status: 'completed',
      acknowledgedAt: 1_000,
    });

    await expect(Promise.all([
      filterGlobalEvent(running),
      filterGlobalEvent(terminal),
      filterGlobalEvent(acknowledged),
    ])).resolves.toEqual([true, true, true]);

    await expect(filterGlobalEvent({
      type: `${eventPrefix}:managed-task-removed`,
      properties: {
        owner: 'devryan',
        taskId: 'dvr_task_removed',
        rootSessionId: 'developer-root',
      },
    })).resolves.toBe(true);
    await expect(filterGlobalEvent({
      type: `${eventPrefix}:managed-task-removed`,
      properties: {
        owner: 'devryan',
        taskId: 'dvr_task_foreign_removed',
        rootSessionId: 'foreign-root',
      },
    })).resolves.toBe(false);

    const deniedSyntheticEvents = [
      managedTaskEvent({ taskId: 'dvr_task_foreign', rootSessionId: 'foreign-root', status: 'running' }),
      {
        type: `${eventPrefix}:managed-task`,
        sessionID: 'developer-root',
        properties: {
          owner: 'another-runtime',
          task: { taskId: 'dvr_task_wrong_owner', rootSessionId: 'developer-root', status: 'running' },
        },
      },
      {
        type: `${eventPrefix}:managed-task`,
        sessionID: 'developer-root',
        properties: { owner: 'devryan', task: { taskId: 'dvr_task_missing_root', status: 'running' } },
      },
      {
        type: `${eventPrefix}:managed-task-removed`,
        sessionID: 'developer-root',
        properties: { owner: 'devryan', taskId: 'dvr_task_missing_removed_root' },
      },
      { type: `${eventPrefix}:synthetic-event`, properties: { owner: 'devryan' } },
    ];
    for (const event of deniedSyntheticEvents) {
      await expect(filterGlobalEvent(event)).resolves.toBe(false);
    }
    await expect(harness.runtime.filterEventForPrincipal(principal, {
      payload: {
        type: `${eventPrefix}:managed-task`,
        properties: {
          owner: 'another-runtime',
          task: { taskId: 'dvr_task_assigned_directory', rootSessionId: 'developer-root', status: 'running' },
        },
      },
      directory: repositoryPath,
    })).resolves.toBe(false);

    await expect(filterGlobalEvent({ type: `${eventPrefix}:heartbeat` })).resolves.toBe(true);
    await expect(filterGlobalEvent({ type: 'server.connected' })).resolves.toBe(true);
    await expect(filterGlobalEvent({
      type: 'session.status',
      properties: { sessionID: 'developer-root' },
    })).resolves.toBe(true);
    await expect(filterGlobalEvent({
      type: 'session.status',
      properties: { sessionID: 'foreign-root' },
    })).resolves.toBe(false);
  });

  it.each([2])('keeps one root session provisional while retrying ownership against the same id (generation %s)', async (generation) => {
    const repositoryPath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-session-create-'));
    temporaryDirectories.push(repositoryPath);
    const project = {
      id: '33333333-3333-4333-8333-333333333333',
      label: 'Session Create Project',
      repository_path: repositoryPath,
      remote_url: null,
      default_branch: 'main',
      status: 'active',
    };
    const ownershipWriteGate = deferred();
    const harness = await createHarness({
      signedInRole: 'admin',
      projects: [project],
      accessRows: [{ user_id: USER_IDS.admin, project_id: project.id, is_default: true, github_account_id: null }],
      branchRows: [{
        user_id: USER_IDS.admin,
        project_id: project.id,
        branch_name: 'main',
        workspace_path: repositoryPath,
        is_default: true,
      }],
      ownershipWriteFailures: 3,
      ownershipWriteGate,
    });
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete', 'use'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app, {
      openCodeClient: domainClient(harness),
      buildOpenCodeUrl: (pathname) => `http://opencode.test${pathname}`,
      getOpenCodeAuthHeaders: () => ({}),
    });
    const principal = {
      scope: 'managed',
      id: USER_IDS.admin,
      role: 'admin',
      assignments: [{
        projectId: project.id,
        branchName: 'main',
        publicDirectory: '/projects/session-create/main',
        repositoryPath,
        isDefault: true,
      }],
    };
    const response = makeResponse();
    const createPromise = handlers.get('POST /api/session')({
      ...makeRequest({
        body: { directory: repositoryPath },
        method: 'POST',
        path: '/api/session',
        csrf: true,
      }),
      originalUrl: '/api/session',
      principal,
    }, response, vi.fn());

    await waitForCondition(() => (
      harness.getOpenCodeSessionCreateCount() === 1
      && harness.getOwnershipWriteAttemptCount() === 1
    ));
    const provisional = harness.getOpenCodeSession('created-session-1');
    await expect(harness.runtime.filterEventForPrincipal(principal, {
      payload: { type: 'session.created', properties: { info: provisional } },
      directory: repositoryPath,
    })).resolves.toBe(false);

    const listResponse = makeResponse();
    await handlers.get('GET /api/session')({
      ...makeRequest({ path: '/api/session' }),
      originalUrl: '/api/session',
      principal,
    }, listResponse, vi.fn());
    expect(listResponse.payload).toEqual([]);

    ownershipWriteGate.resolve();
    await createPromise;

    expect(response.statusCode).toBe(200);
    expect(response.payload?.id).toBe('created-session-1');
    expect(harness.getOpenCodeSessionCreateCount()).toBe(1);
    expect(harness.getOwnershipWriteAttemptCount()).toBe(4);
    expect(harness.getOwnership('created-session-1')).toEqual(expect.objectContaining({
      user_id: USER_IDS.admin,
      project_id: project.id,
    }));
    await expect(harness.runtime.ownsSession(principal, 'created-session-1')).resolves.toBe(true);
    expect(harness.onManagedSessionOwnershipCommitted).toHaveBeenCalledTimes(1);
    expect(harness.onManagedSessionOwnershipCommitted).toHaveBeenCalledWith(
      expect.objectContaining({ id: 'created-session-1' }),
    );
  });

  it.each([2])('fails and rolls back a fork whose ownership write stays unavailable instead of holding the request (generation %s)', async (generation) => {
    const repositoryPath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-session-fork-'));
    temporaryDirectories.push(repositoryPath);
    const project = {
      id: '33333333-3333-4333-8333-333333333333', label: 'Fork Project', repository_path: repositoryPath,
      remote_url: null, default_branch: 'main', status: 'active',
    };
    const ownershipWriteGate = deferred();
    const harness = await createHarness({
      signedInRole: 'admin',
      projects: [project],
      accessRows: [{ user_id: USER_IDS.admin, project_id: project.id, is_default: true, github_account_id: null }],
      branchRows: [{ user_id: USER_IDS.admin, project_id: project.id, branch_name: 'main', workspace_path: repositoryPath, is_default: true }],
      ownershipRows: [{ session_id: 'ses_parent', user_id: USER_IDS.admin, project_id: project.id, branch_name: 'main',
        public_directory: '/projects/fork/main', archived_at: null }],
      openCodeSessions: [{ id: 'ses_parent', title: 'Parent', directory: repositoryPath, time: { created: 1, updated: 1 } }],
      ownershipWriteGate,
      childOwnershipRetry: { childDurableWaitMs: 50 },
    });
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete', 'use'].map((method) => [
      method, (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app, {
      openCodeClient: domainClient(harness), buildOpenCodeUrl: (pathname) => `http://opencode.test${pathname}`, getOpenCodeAuthHeaders: () => ({}) });
    const principal = { scope: 'managed', id: USER_IDS.admin, role: 'admin', assignments: [{
      projectId: project.id, branchName: 'main', publicDirectory: '/projects/fork/main', repositoryPath, isDefault: true }] };
    const response = makeResponse();
    const started = Date.now();
    await handlers.get('POST /api/session/:sessionID/fork')({
      ...makeRequest({ method: 'POST', path: '/api/session/ses_parent/fork', csrf: true }),
      originalUrl: '/api/session/ses_parent/fork', params: { sessionID: 'ses_parent' }, principal,
    }, response, vi.fn());
    expect(Date.now() - started).toBeLessThan(5_000);
    expect(response.statusCode).toBe(502);
    expect(harness.openCodeDeleteRequests.map((request) => request.sessionId)).toEqual(['forked-ses_parent']);
    await expect(harness.runtime.ownsSession(principal, 'forked-ses_parent')).resolves.toBe(false);
    // The write that was in flight lands after the rollback and is removed again.
    ownershipWriteGate.resolve();
    await waitForCondition(() => harness.fetchImpl.mock.calls.some(([input, init]) => init?.method === 'DELETE'
      && String(input).includes('opencode_session_ownership') && String(input).includes('forked-ses_parent')));
    expect(harness.getOwnership('forked-ses_parent')).toBeFalsy();
  });

  it('rolls back one hidden root session after ownership retries are exhausted', async () => {
    const repositoryPath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-session-create-failure-'));
    temporaryDirectories.push(repositoryPath);
    const project = {
      id: '33333333-3333-4333-8333-333333333333',
      label: 'Session Create Failure Project',
      repository_path: repositoryPath,
      remote_url: null,
      default_branch: 'main',
      status: 'active',
    };
    const harness = await createHarness({
      signedInRole: 'admin',
      projects: [project],
      accessRows: [{ user_id: USER_IDS.admin, project_id: project.id, is_default: true, github_account_id: null }],
      branchRows: [{
        user_id: USER_IDS.admin,
        project_id: project.id,
        branch_name: 'main',
        workspace_path: repositoryPath,
        is_default: true,
      }],
      ownershipWriteFailures: 4,
    });
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete', 'use'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app, {
      buildOpenCodeUrl: (pathname) => `http://opencode.test${pathname}`,
      getOpenCodeAuthHeaders: () => ({}),
    });
    const principal = {
      scope: 'managed',
      id: USER_IDS.admin,
      role: 'admin',
      assignments: [{
        projectId: project.id,
        branchName: 'main',
        publicDirectory: '/projects/session-create-failure/main',
        repositoryPath,
        isDefault: true,
      }],
    };
    const response = makeResponse();

    await handlers.get('POST /api/session')({
      ...makeRequest({
        body: { directory: repositoryPath },
        method: 'POST',
        path: '/api/session',
        csrf: true,
      }),
      originalUrl: '/api/session',
      principal,
    }, response, vi.fn());

    expect(response.statusCode).toBe(503);
    expect(response.payload).toEqual({
      error: 'Identity service unavailable',
      code: 'identity_unavailable',
      retryable: false,
    });
    expect(harness.getOpenCodeSessionCreateCount()).toBe(1);
    expect(harness.getOwnershipWriteAttemptCount()).toBe(4);
    expect(harness.getOpenCodeSession('created-session-1')).toBeNull();
    expect(harness.getOwnership('created-session-1')).toBeNull();
    expect(harness.onManagedSessionOwnershipCommitted).not.toHaveBeenCalled();
    expect(harness.auditEvents).not.toContainEqual(expect.objectContaining({
      action: 'session.created',
      session_id: 'created-session-1',
    }));
  });

  it('rejects a restart before upstream creation, and never labels a dispatched reset retryable', async () => {
    const harness = await createHarness();
    const recordCreationTiming = vi.fn();
    let restarting = true;
    const handlers = registerAdminRoutes(harness, {
      buildOpenCodeUrl: (pathname) => `http://opencode.test${pathname}`,
      getOpenCodeAuthHeaders: () => ({}),
      isSessionCreationRestarting: () => restarting,
      recordCreationTiming,
    });
    const request = () => ({ ...makeRequest({ method: 'POST', path: '/api/session', body: { title: 'PRIVATE TITLE' }, csrf: true }),
      originalUrl: '/api/session', principal: { scope: 'managed', id: USER_IDS.admin, role: 'admin', assignments: [] } });
    const rejected = makeResponse();
    await handlers.get('POST /api/session')(request(), rejected, vi.fn());
    expect(rejected.payload).toMatchObject({ code: 'session_create_restart_rejected', retryable: true });
    expect(harness.getOpenCodeSessionCreateCount()).toBe(0);
    restarting = false;
    harness.fetchImpl.mockRejectedValueOnce(new Error('ECONNRESET'));
    const unknown = makeResponse();
    await handlers.get('POST /api/session')(request(), unknown, vi.fn());
    expect(unknown.payload).toMatchObject({ code: 'session_create_outcome_unknown', retryable: false });
    expect(recordCreationTiming.mock.calls.map(([entry]) => entry.mark)).toContain('session.creation.upstream_create_started');
    expect(JSON.stringify(recordCreationTiming.mock.calls)).not.toContain('PRIVATE TITLE');
  });

  it.each([
    ['revoked', 'ses-owned'], ['expired', 'ses-owned'],
    ['revoked', undefined], ['expired', undefined],
  ])('refuses a native caller %s during an awaited grant read (session %s)', async (invalidation, sessionID) => {
    const repositoryPath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-native-auth-race-'));
    temporaryDirectories.push(repositoryPath);
    const project = { id: '33333333-3333-4333-8333-333333333333', label: 'Native Auth Project',
      repository_path: repositoryPath, remote_url: null, default_branch: 'main', status: 'active' };
    const harness = await createHarness({
      projects: [project],
      accessRows: [{ user_id: USER_IDS.developer, project_id: project.id, is_default: true, github_account_id: null }],
      branchRows: [{ user_id: USER_IDS.developer, project_id: project.id, branch_name: 'main',
        workspace_path: repositoryPath, is_default: true }],
      ownershipRows: [{ session_id: 'ses-owned', user_id: USER_IDS.developer, project_id: project.id,
        branch_name: 'main', public_directory: repositoryPath, archived_at: null }],
    });
    const login = await passwordLogin(harness);
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
    const grantReadStarted = deferred(), grantReadRelease = deferred();
    const previousFetch = harness.fetchImpl.getMockImplementation();
    let appSessionReads = 0;
    harness.fetchImpl.mockImplementation(async (url, options) => {
      if (String(url).includes('/rest/v1/app_sessions')) appSessionReads += 1;
      const response = await previousFetch(url, options);
      if (String(url).includes('/rest/v1/user_project_access')) {
        grantReadStarted.resolve();
        await grantReadRelease.promise;
      }
      return response;
    });
    const pending = harness.runtime.resolveCurrentNativeOperationContext({ principal, sessionID, directory: repositoryPath });
    await grantReadStarted.promise;
    expect(appSessionReads).toBe(1);
    const appSession = harness.getAppSession(principal.appSessionId);
    if (invalidation === 'revoked') appSession.revoked_at = new Date().toISOString();
    else appSession.expires_at = new Date(0).toISOString();
    grantReadRelease.resolve();
    await expect(pending).resolves.toBeNull();
    expect(appSessionReads).toBe(2);
  });

  it('allows owned-plan routes for developers without opening generic filesystem access', async () => {
    const repositoryPath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-plan-policy-'));
    const outsidePath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-plan-policy-outside-'));
    temporaryDirectories.push(repositoryPath, outsidePath);
    const project = {
      id: '33333333-3333-4333-8333-333333333333',
      label: 'Plan Project',
      repository_path: repositoryPath,
      remote_url: null,
      default_branch: 'main',
      status: 'active',
    };
    const harness = await createHarness({
      projects: [project],
      accessRows: [{ user_id: USER_IDS.developer, project_id: project.id, is_default: true, github_account_id: null }],
      branchRows: [{
        user_id: USER_IDS.developer,
        project_id: project.id,
        branch_name: 'main',
        workspace_path: repositoryPath,
        is_default: true,
      }],
      ownershipRows: [
        {
          session_id: 'ses-owned',
          user_id: USER_IDS.developer,
          project_id: project.id,
          branch_name: 'main',
          public_directory: repositoryPath,
          archived_at: null,
        },
        {
          session_id: 'ses-foreign',
          user_id: USER_IDS.admin,
          project_id: project.id,
          branch_name: 'main',
          public_directory: repositoryPath,
          archived_at: null,
        },
        {
          session_id: 'ses-archived',
          user_id: USER_IDS.developer,
          project_id: project.id,
          branch_name: 'main',
          public_directory: repositoryPath,
          archived_at: new Date().toISOString(),
        },
        {
          session_id: 'ses-revoked',
          user_id: USER_IDS.developer,
          project_id: '44444444-4444-4444-8444-444444444444',
          branch_name: 'main',
          public_directory: repositoryPath,
          archived_at: null,
        },
      ],
    });
    const login = await passwordLogin(harness);
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));

    await expect(harness.runtime.resolveOwnedSessionPlanContext(
      principal,
      'ses-owned',
      repositoryPath,
    )).resolves.toEqual({
      directory: repositoryPath,
      projectId: project.id,
      branchName: 'main',
    });
    await expect(harness.runtime.resolveOwnedSessionPlanContext(
      principal,
      'ses-owned',
      outsidePath,
    )).resolves.toBeNull();
    await expect(harness.runtime.resolveOwnedSessionPlanContext(principal, 'ses-foreign')).resolves.toBeNull();
    await expect(harness.runtime.resolveOwnedSessionPlanContext(principal, 'ses-archived')).resolves.toBeNull();
    await expect(harness.runtime.resolveOwnedSessionPlanContext(principal, 'ses-revoked')).resolves.toBeNull();
    await expect(harness.runtime.resolveSessionPlanContext({ sessionID: 'ses-owned', directory: repositoryPath })).resolves.toEqual({
      directory: repositoryPath, projectId: project.id, branchName: 'main', ownerKey: `user:${USER_IDS.developer}`,
    });
    for (const sessionID of ['ses-archived', 'ses-revoked', 'ses-missing']) {
      await expect(harness.runtime.resolveSessionPlanContext({ sessionID })).resolves.toBeNull();
    }
    await expect(harness.runtime.resolveSessionPlanContext({ sessionID: 'ses-owned', directory: outsidePath })).resolves.toBeNull();

    await expect(harness.runtime.resolveCurrentOwnedSessionPlanContext(principal, 'ses-owned', repositoryPath)).resolves.toEqual({
      directory: repositoryPath, projectId: project.id, branchName: 'main',
    });
    await expect(harness.runtime.resolveCurrentOwnedSessionPlanContext(principal, 'ses-foreign', repositoryPath)).resolves.toBeNull();
    const nativeRequest = { principal, sessionID: 'ses-owned', directory: repositoryPath };
    const nativeContext = { directory: repositoryPath, projectId: project.id, branchName: 'main' };
    await expect(harness.runtime.resolveCurrentNativeOperationContext(nativeRequest)).resolves.toEqual(nativeContext);
    await expect(harness.runtime.resolveCurrentNativeOperationContext({ ...nativeRequest, sessionID: undefined })).resolves.toEqual(nativeContext);
    const policyFetch = harness.fetchImpl.getMockImplementation();
    let providerPermission = { read: true, edit: true };
    harness.fetchImpl.mockImplementation(async (url, options) => String(url).includes('/rest/v1/user_policies')
      ? jsonResponse([{ user_id: principal.id, settings_permission_overrides: { providers: providerPermission } }])
      : policyFetch(url, options));
    const settingsRequest = { ...nativeRequest, settingsAccess: { page: 'providers', mode: 'edit' } };
    await expect(harness.runtime.resolveCurrentNativeOperationContext(settingsRequest)).resolves.toEqual(nativeContext);
    providerPermission = { read: true, edit: false };
    await expect(harness.runtime.resolveCurrentNativeOperationContext(settingsRequest)).resolves.toBeNull();
    await expect(harness.runtime.resolveCurrentNativeOperationContext({ ...settingsRequest, settingsAccess: { page: 'providers', mode: 'read' } })).resolves.toEqual(nativeContext);
    providerPermission = { read: false, edit: false };
    await expect(harness.runtime.resolveCurrentNativeOperationContext({ ...settingsRequest, settingsAccess: { page: 'providers', mode: 'read' } })).resolves.toBeNull();
    // A settings revocation does not revoke independent chat access.
    await expect(harness.runtime.resolveCurrentNativeOperationContext(nativeRequest)).resolves.toEqual(nativeContext);
    await expect(harness.runtime.resolveCurrentNativeOperationContext({ ...settingsRequest, settingsAccess: { page: 'unknown', mode: 'edit' } })).resolves.toBeNull();
    harness.fetchImpl.mockImplementation(policyFetch);
    for (const sessionID of ['ses-foreign', 'ses-archived', 'ses-revoked', 'ses-missing']) {
      await expect(harness.runtime.resolveCurrentNativeOperationContext({ ...nativeRequest, sessionID })).resolves.toBeNull();
    }
    await expect(harness.runtime.resolveCurrentNativeOperationContext({ ...nativeRequest, directory: outsidePath })).resolves.toBeNull();
    await expect(harness.runtime.resolveCurrentNativeOperationContext({ ...nativeRequest,
      principal: { ...principal, appSessionId: crypto.randomUUID() } })).resolves.toBeNull();
    const appSession = harness.getAppSession(principal.appSessionId), expiresAt = appSession.expires_at;
    appSession.expires_at = new Date(0).toISOString();
    await expect(harness.runtime.resolveCurrentNativeOperationContext(nativeRequest)).resolves.toBeNull();
    appSession.expires_at = expiresAt; appSession.revoked_at = new Date().toISOString();
    await expect(harness.runtime.resolveCurrentNativeOperationContext(nativeRequest)).resolves.toBeNull();
    appSession.revoked_at = null;
    await expect(harness.runtime.resolveCurrentNativeOperationContext(nativeRequest)).resolves.toEqual(nativeContext);
    const previousFetch = harness.fetchImpl.getMockImplementation();
    harness.fetchImpl.mockImplementation(async (url, options) => String(url).includes('/rest/v1/user_project_access')
      ? jsonResponse([]) : previousFetch(url, options));
    // The request's earlier assignments remain populated after grants change.
    expect(principal.assignments).not.toEqual([]);
    await expect(harness.runtime.resolveCurrentOwnedSessionPlanContext(principal, 'ses-owned', repositoryPath)).resolves.toBeNull();
    await expect(harness.runtime.resolveCurrentNativeOperationContext(nativeRequest)).resolves.toBeNull();
    harness.fetchImpl.mockImplementation(previousFetch);

    const allowedResponse = makeResponse();
    const allowedNext = vi.fn(() => allowedResponse.json({ ok: true }));
    await harness.runtime.authController.requireAuth(makeRequest({
      cookie: login.cookie,
      method: 'POST',
      path: '/session/ses-owned/plan-revisions/msg-plan-1',
      csrf: true,
      body: {
        directory: repositoryPath,
        sessionCreated: 123,
        sessionSlug: 'Plan',
        markdown: '# Plan',
      },
    }), allowedResponse, allowedNext);
    expect(allowedNext).toHaveBeenCalledOnce();
    expect(allowedResponse.statusCode).toBe(200);

    for (const method of ['GET', 'PUT']) {
      const response = makeResponse();
      const next = vi.fn(() => response.json({ ok: true }));
      await harness.runtime.authController.requireAuth(makeRequest({
        cookie: login.cookie,
        method,
        path: '/session/ses-owned/plan-revisions/msg-plan-1',
        csrf: method === 'PUT',
        body: method === 'PUT' ? {
          directory: repositoryPath,
          sessionCreated: 123,
          sessionSlug: 'Plan',
          markdown: '# Edited plan',
        } : {},
      }), response, next);
      expect(next).toHaveBeenCalledOnce();
      expect(response.statusCode).toBe(200);
    }

    const fsResponse = makeResponse();
    await harness.runtime.authController.requireAuth(
      makeRequest({ cookie: login.cookie, path: '/fs/home' }),
      fsResponse,
      vi.fn(),
    );
    expect(fsResponse.statusCode).toBe(403);
    expect(fsResponse.payload.error).toBe('File access is disabled by policy');

    const outsideResponse = makeResponse();
    await harness.runtime.authController.requireAuth(makeRequest({
      cookie: login.cookie,
      method: 'POST',
      path: '/session/ses-owned/plan-revisions/msg-plan-1',
      csrf: true,
      body: {
        directory: outsidePath,
        sessionCreated: 123,
        sessionSlug: 'Plan',
        markdown: '# Plan',
      },
    }), outsideResponse, vi.fn());
    expect(outsideResponse.statusCode).toBe(403);
    expect(outsideResponse.payload.error).toMatch(/outside your assigned workspace/i);
  });

  it('allows assigned GitHub identity status while keeping operations policy-gated', async () => {
    const harness = await createHarness({
      profiles: [
        fixtureProfile('developer', { github_account_id: 'account-a' }),
        fixtureProfile('admin'),
      ],
      githubAccounts: [fixtureGitHubAccount('account-a', 'assigned-dev')],
      userPolicies: [{
        user_id: USER_IDS.developer,
        settings_pages: null,
        settings_permission_overrides: {},
        capabilities: { github: false },
        settings_overrides: {},
      }],
    });
    const login = await passwordLogin(harness);

    const allowedRequest = makeRequest({ cookie: login.cookie, path: '/github/auth/status' });
    const allowedResponse = makeResponse();
    const next = vi.fn(() => allowedResponse.json({ ok: true }));
    await harness.runtime.authController.requireAuth(allowedRequest, allowedResponse, next);
    expect(next).toHaveBeenCalledOnce();
    expect(allowedResponse.statusCode).toBe(200);

    const deniedResponse = makeResponse();
    await harness.runtime.authController.requireAuth(
      makeRequest({ cookie: login.cookie, path: '/github/pr/status' }),
      deniedResponse,
      vi.fn(),
    );
    expect(deniedResponse.statusCode).toBe(403);
    expect(deniedResponse.payload.error).toBe('GitHub access is disabled by policy');
  });

  it('lets managed users inherit host Magic Prompts without granting mutation access', async () => {
    const harness = await createHarness();
    const developerLogin = await passwordLogin(harness);

    const readResponse = makeResponse();
    const readNext = vi.fn(() => readResponse.json({
      version: 1,
      overrides: { 'plan.implement.visible': 'Implement plan.' },
    }));
    await harness.runtime.authController.requireAuth(
      makeRequest({ cookie: developerLogin.cookie, path: '/magic-prompts' }),
      readResponse,
      readNext,
    );
    expect(readNext).toHaveBeenCalledOnce();
    expect(readResponse.statusCode).toBe(200);
    expect(readResponse.payload.overrides['plan.implement.visible']).toBe('Implement plan.');

    for (const request of [
      { method: 'PUT', path: '/magic-prompts/plan.implement.visible' },
      { method: 'DELETE', path: '/magic-prompts/plan.implement.visible' },
      { method: 'DELETE', path: '/magic-prompts' },
    ]) {
      const response = makeResponse();
      await harness.runtime.authController.requireAuth(
        makeRequest({
          cookie: developerLogin.cookie,
          method: request.method,
          path: request.path,
          csrf: true,
        }),
        response,
        vi.fn(),
      );
      expect(response.statusCode, `${request.method} ${request.path}`).toBe(403);
      expect(response.payload.error, `${request.method} ${request.path}`).toBe(
        'Read access to magic-prompts settings is disabled by policy',
      );
    }

    const adminHarness = await createHarness({ signedInRole: 'admin' });
    const adminLogin = await passwordLogin(adminHarness, { role: 'admin' });
    const adminMutationResponse = makeResponse();
    const adminMutationNext = vi.fn(() => adminMutationResponse.json({ ok: true }));
    await adminHarness.runtime.authController.requireAuth(
      makeRequest({
        cookie: adminLogin.cookie,
        method: 'PUT',
        path: '/magic-prompts/plan.implement.visible',
        csrf: true,
      }),
      adminMutationResponse,
      adminMutationNext,
    );
    expect(adminMutationNext).toHaveBeenCalledOnce();
    expect(adminMutationResponse.statusCode).toBe(200);
  });

  it('keeps provider account listing and credential switch, rename and removal behind Providers settings access', async () => {
    const harness = await createHarness();
    const developerLogin = await passwordLogin(harness);
    for (const request of [
      { method: 'GET', path: '/provider/openai/accounts' },
      { method: 'POST', path: '/credential/cred_1/activate' },
      { method: 'PATCH', path: '/credential/cred_1' },
      { method: 'DELETE', path: '/credential/cred_1' },
    ]) {
      const response = makeResponse();
      const next = vi.fn();
      await harness.runtime.authController.requireAuth(
        makeRequest({ cookie: developerLogin.cookie, method: request.method, path: request.path, csrf: request.method !== 'GET' }),
        response,
        next,
      );
      expect(next, `${request.method} ${request.path}`).not.toHaveBeenCalled();
      expect(response.statusCode, `${request.method} ${request.path}`).toBe(403);
      expect(response.payload.error, `${request.method} ${request.path}`).toBe('Read access to providers settings is disabled by policy');
    }

    const adminHarness = await createHarness({ signedInRole: 'admin' });
    const adminLogin = await passwordLogin(adminHarness, { role: 'admin' });
    for (const request of [
      { method: 'GET', path: '/provider/openai/accounts' },
      { method: 'POST', path: '/credential/cred_1/activate' },
    ]) {
      const response = makeResponse();
      const next = vi.fn(() => response.json({ ok: true }));
      await adminHarness.runtime.authController.requireAuth(
        makeRequest({ cookie: adminLogin.cookie, method: request.method, path: request.path, csrf: request.method !== 'GET' }),
        response,
        next,
      );
      expect(next, `${request.method} ${request.path}`).toHaveBeenCalledOnce();
      expect(response.statusCode, `${request.method} ${request.path}`).toBe(200);
    }
  });

  it('ignores a stored capability of the retired Bots feature', async () => {
    const harness = await createHarness({
      userPolicies: [{
        user_id: USER_IDS.developer,
        settings_pages: null,
        settings_permission_overrides: {},
        capabilities: { bots: false },
        settings_overrides: {},
      }],
    });
    const login = await passwordLogin(harness);

    for (const path of ['/bots/capabilities', '/bot-runs/run-1']) {
      const response = makeResponse();
      const passed = vi.fn();
      await harness.runtime.authController.requireAuth(makeRequest({ cookie: login.cookie, path }), response, passed);
      expect(passed).not.toHaveBeenCalled();
      expect([response.statusCode, response.payload.error], `${path} is a route family like any unknown one`)
        .toEqual([403, 'This route is not open to your account']);
    }

    const agentsResponse = makeResponse();
    const next = vi.fn(() => agentsResponse.json({ ok: true }));
    await harness.runtime.authController.requireAuth(
      makeRequest({ cookie: login.cookie, path: '/session/status' }),
      agentsResponse,
      next,
    );
    expect(next).toHaveBeenCalledOnce();
    expect(agentsResponse.statusCode).toBe(200);
  });

  it('allows capability-gated Browser runtime mutations without opening host configuration', async () => {
    const harness = await createHarness();
    const login = await passwordLogin(harness);

    for (const requestPath of [
      '/browser/targets',
      '/browser/instances/register',
      '/browser/local-instances/status',
    ]) {
      const response = makeResponse();
      const next = vi.fn(() => response.json({ allowed: true }));
      await harness.runtime.authController.requireAuth(makeRequest({
        cookie: login.cookie,
        method: 'POST',
        path: requestPath,
        csrf: true,
      }), response, next);

      expect(response.statusCode, requestPath).toBe(200);
      expect(next, requestPath).toHaveBeenCalledOnce();
    }

    const deniedResponse = makeResponse();
    await harness.runtime.authController.requireAuth(makeRequest({
      cookie: login.cookie,
      method: 'POST',
      path: '/browser/config',
      csrf: true,
    }), deniedResponse, vi.fn());
    expect(deniedResponse.statusCode).toBe(403);
    expect(deniedResponse.payload.error).toBe('Host configuration is restricted to administrators');
  });

  it.each([2])('filters global session pages and permits only owner lifecycle mutations for both roles (generation %s)', async (generation) => {
    const lifecycleRoot = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-lifecycle-'));
    temporaryDirectories.push(lifecycleRoot);
    const adminDirectory = path.join(lifecycleRoot, 'admin');
    const developerDirectory = path.join(lifecycleRoot, 'developer');
    await Promise.all([
      fs.mkdir(adminDirectory, { recursive: true }),
      fs.mkdir(developerDirectory, { recursive: true }),
    ]);
    const project = {
      id: '33333333-3333-4333-8333-333333333333',
      label: 'Lifecycle Project',
      repository_path: adminDirectory,
      remote_url: null,
      default_branch: 'main',
      status: 'active',
    };
    const ownership = (sessionId, userId) => ({
      session_id: sessionId,
      user_id: userId,
      project_id: project.id,
      branch_name: 'main',
      public_directory: '/projects/lifecycle/main',
      archived_at: null,
    });
    const harness = await createHarness({
      projects: [project],
      accessRows: [
        { user_id: USER_IDS.admin, project_id: project.id, is_default: true, github_account_id: null },
        { user_id: USER_IDS.developer, project_id: project.id, is_default: true, github_account_id: null },
      ],
      branchRows: [
        { user_id: USER_IDS.admin, project_id: project.id, branch_name: 'main', workspace_path: project.repository_path, is_default: true },
        { user_id: USER_IDS.developer, project_id: project.id, branch_name: 'main', workspace_path: developerDirectory, is_default: true },
      ],
      ownershipRows: [
        ownership('admin-active', USER_IDS.admin),
        ownership('admin-archived', USER_IDS.admin),
        ownership('partial-delete', USER_IDS.admin),
        ownership('developer-active', USER_IDS.developer),
        { ...ownership('tombstoned', USER_IDS.admin), archived_at: '2026-08-01T00:00:00.000Z' },
        {
          ...ownership('revoked-tombstone', USER_IDS.admin),
          branch_name: 'revoked',
          archived_at: '2026-08-01T00:00:00.000Z',
        },
      ],
      openCodeSessions: [
        { id: 'developer-active', directory: developerDirectory, time: { updated: 400 } },
        { id: 'admin-active', directory: project.repository_path, time: { updated: 300 } },
        { id: 'partial-delete', directory: project.repository_path, time: { updated: 290 } },
        { id: 'repairable', directory: project.repository_path, time: { updated: 275 } },
        { id: 'tombstoned', directory: project.repository_path, time: { updated: 250 } },
        { id: 'unclaimed', directory: '/tmp/ambiguous', time: { updated: 200 } },
        { id: 'admin-archived', directory: project.repository_path, time: { updated: 100, archived: 150 } },
      ],
    });
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete', 'use'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app, {
      openCodeClient: domainClient(harness),
      buildOpenCodeUrl: (pathname) => `http://opencode.test${pathname}`,
      getOpenCodeAuthHeaders: () => ({}),
    });
    const assignment = (userId, repositoryPath) => ({
      projectId: project.id,
      branchName: 'main',
      publicDirectory: '/projects/lifecycle/main',
      repositoryPath,
      isDefault: true,
    });
    const admin = { scope: 'managed', id: USER_IDS.admin, role: 'admin', assignments: [assignment(USER_IDS.admin, project.repository_path)] };
    const developer = { scope: 'managed', id: USER_IDS.developer, role: 'developer', assignments: [assignment(USER_IDS.developer, developerDirectory)] };
    const list = handlers.get('GET /api/experimental/session');
    const status = handlers.get('GET /api/session/status');
    const sessionGuard = handlers.get('USE /api/session/:sessionID');

    const adminList = makeResponse();
    await list({ principal: admin, query: { archived: 'false', limit: '1' } }, adminList, vi.fn());
    expect(adminList.payload.map(({ id }) => id)).toEqual(['admin-active']);
    expect(adminList.getHeader('x-next-cursor')).toBe('300');
    expect(harness.getOwnership('repairable')).toBeNull();
    expect(harness.getOwnership('tombstoned')?.archived_at).toBe('2026-08-01T00:00:00.000Z');

    const developerList = makeResponse();
    await list({ principal: developer, query: { archived: 'false', limit: '10' } }, developerList, vi.fn());
    expect(developerList.payload.map(({ id }) => id)).toEqual(['developer-active']);

    const firstLogin = await passwordLogin(harness);
    const secondLogin = await passwordLogin(harness);
    expect(secondLogin.cookie).not.toBe(firstLogin.cookie);
    const restoredDeveloper = await harness.runtime.resolvePrincipal(makeRequest({ cookie: secondLogin.cookie }));
    const restoredList = makeResponse();
    await list({ principal: restoredDeveloper, query: { archived: 'false', limit: '10' } }, restoredList, vi.fn());
    expect(restoredList.payload.map(({ id }) => id)).toEqual(['developer-active']);

    const adminStatus = makeResponse();
    await status({ principal: admin, query: {}, url: '/api/session/status' }, adminStatus, vi.fn());
    expect(Object.keys(adminStatus.payload).sort()).toEqual(['admin-active', 'admin-archived', 'partial-delete']);
    const developerStatus = makeResponse();
    await status({ principal: restoredDeveloper, query: {}, url: '/api/session/status' }, developerStatus, vi.fn());
    expect(Object.keys(developerStatus.payload)).toEqual(['developer-active']);

    const readMessages = async (principal, sessionID) => {
      const response = makeResponse();
      const next = vi.fn(() => response.json([{ id: `message-${sessionID}`, text: `transcript-${sessionID}` }]));
      await sessionGuard({ principal, params: { sessionID }, method: 'GET' }, response, next);
      return { response, next };
    };
    const restoredMessages = await readMessages(restoredDeveloper, 'developer-active');
    expect(restoredMessages.response.payload).toEqual([
      { id: 'message-developer-active', text: 'transcript-developer-active' },
    ]);
    expect(restoredMessages.next).toHaveBeenCalledOnce();
    const foreignMessages = await readMessages(admin, 'developer-active');
    expect(foreignMessages.response.statusCode).toBe(404);
    expect(foreignMessages.response.payload).toEqual({ error: 'Session not found' });
    expect(foreignMessages.next).not.toHaveBeenCalled();

    expect(await harness.runtime.filterEventForPrincipal(admin, {
      payload: { type: 'session.updated', properties: { info: { id: 'developer-active' } } },
      directory: 'global',
    })).toBe(false);
    expect(await harness.runtime.filterEventForPrincipal(restoredDeveloper, {
      payload: { type: 'session.updated', properties: { info: { id: 'developer-active' } } },
      directory: 'global',
    })).toBe(true);

    const archivedList = makeResponse();
    await list({ principal: admin, query: { archived: 'true', limit: '10' } }, archivedList, vi.fn());
    expect(archivedList.payload.map(({ id }) => id)).toEqual(['admin-archived']);

    const lifecycle = handlers.get('PATCH /api/session/:sessionID');
    for (const [archivedAt, action] of [[Date.now(), 'session.archived'], [0, 'session.unarchived']]) {
      const response = makeResponse();
      await lifecycle({
        body: { time: { archived: archivedAt } },
        params: { sessionID: 'admin-active' },
        principal: admin,
      }, response, () => response.json({ updated: true }));
      await expect(waitForAudit(harness, action)).resolves.toEqual(expect.objectContaining({ action, success: true }));
    }

    const foreignDelete = makeResponse();
    await handlers.get('DELETE /api/session/:sessionID')({
      body: undefined,
      method: 'DELETE',
      originalUrl: '/api/session/developer-active',
      params: { sessionID: 'developer-active' },
      principal: admin,
    }, foreignDelete, vi.fn());
    expect({ status: foreignDelete.statusCode, payload: foreignDelete.payload }).toEqual({
      status: 404,
      payload: { error: 'Session not found' },
    });
    expect(harness.openCodeDeleteRequests).toEqual([]);

    const foreignTombstoneDelete = makeResponse();
    await handlers.get('DELETE /api/session/:sessionID')({
      body: undefined,
      method: 'DELETE',
      originalUrl: '/api/session/tombstoned',
      params: { sessionID: 'tombstoned' },
      principal: developer,
    }, foreignTombstoneDelete, vi.fn());
    expect({ status: foreignTombstoneDelete.statusCode, payload: foreignTombstoneDelete.payload }).toEqual({
      status: 404,
      payload: { error: 'Session not found' },
    });

    const revokedTombstoneDelete = makeResponse();
    await handlers.get('DELETE /api/session/:sessionID')({
      body: undefined,
      method: 'DELETE',
      originalUrl: '/api/session/revoked-tombstone',
      params: { sessionID: 'revoked-tombstone' },
      principal: admin,
    }, revokedTombstoneDelete, vi.fn());
    expect({ status: revokedTombstoneDelete.statusCode, payload: revokedTombstoneDelete.payload }).toEqual({
      status: 404,
      payload: { error: 'Session not found' },
    });
    expect(harness.openCodeDeleteRequests).toEqual([]);

    const journalDirectory = path.join(harness.directory, 'harness', 'journal');
    await fs.mkdir(journalDirectory, { recursive: true });
    const journalMarker = path.join(journalDirectory, 'retained-after-delete');
    await fs.writeFile(journalMarker, 'diagnostic evidence');
    const deleteResponse = makeResponse();
    await handlers.get('DELETE /api/session/:sessionID')({
      body: undefined,
      method: 'DELETE',
      originalUrl: '/api/session/admin-active',
      params: { sessionID: 'admin-active' },
      principal: admin,
    }, deleteResponse, vi.fn());
    await waitForAudit(harness, 'session.deleted');

    expect(deleteResponse.statusCode).toBe(200);
    expect(harness.openCodeDeleteRequests).toEqual([{
      sessionId: 'admin-active',
      url: 'http://opencode.test/session/admin-active',
    }]);
    expect(harness.getOpenCodeSession('developer-active')).not.toBeNull();
    const developerMessagesAfterAdminDelete = await readMessages(restoredDeveloper, 'developer-active');
    expect(developerMessagesAfterAdminDelete.response.payload).toEqual([
      { id: 'message-developer-active', text: 'transcript-developer-active' },
    ]);
    expect(harness.getOwnership('admin-active')?.archived_at).toEqual(expect.any(String));
    await expect(fs.readFile(journalMarker, 'utf8')).resolves.toBe('diagnostic evidence');
    expect(harness.auditEvents).toContainEqual(expect.objectContaining({
      action: 'session.deleted',
      success: true,
      metadata: expect.objectContaining({
        upstreamDeleted: true,
        upstreamAlreadyAbsent: false,
        ownershipTombstoned: true,
        idempotentReplay: false,
      }),
    }));

    const replayResponse = makeResponse();
    await handlers.get('DELETE /api/session/:sessionID')({
      body: undefined,
      method: 'DELETE',
      originalUrl: '/api/session/tombstoned',
      params: { sessionID: 'tombstoned' },
      principal: admin,
    }, replayResponse, vi.fn());
    const replayAudit = await waitForAudit(harness, 'session.deleted', 'tombstoned');

    expect({ status: replayResponse.statusCode, payload: replayResponse.payload }).toEqual({
      status: 200,
      payload: true,
    });
    expect(harness.openCodeDeleteRequests).toEqual([{
      sessionId: 'admin-active',
      url: 'http://opencode.test/session/admin-active',
    }]);
    expect(replayAudit).toEqual(expect.objectContaining({
      success: true,
      metadata: expect.objectContaining({
        upstreamDeleted: false,
        upstreamAlreadyAbsent: false,
        ownershipTombstoned: true,
        idempotentReplay: true,
      }),
    }));

    harness.setOwnershipArchiveUnavailable(true);
    const partialResponse = makeResponse();
    await handlers.get('DELETE /api/session/:sessionID')({
      body: undefined,
      method: 'DELETE',
      originalUrl: '/api/session/partial-delete',
      params: { sessionID: 'partial-delete' },
      principal: admin,
    }, partialResponse, vi.fn());
    const partialAudit = await waitForAudit(harness, 'session.deleted', 'partial-delete');

    expect(partialResponse.statusCode).toBe(502);
    expect(harness.getOwnership('partial-delete')?.archived_at).toBeNull();
    expect(partialAudit).toEqual(expect.objectContaining({
      success: false,
      metadata: expect.objectContaining({
        upstreamDeleted: true,
        upstreamAlreadyAbsent: false,
        ownershipTombstoned: false,
        idempotentReplay: false,
      }),
    }));
    await expect(fs.readFile(journalMarker, 'utf8')).resolves.toBe('diagnostic evidence');

    harness.setOwnershipArchiveUnavailable(false);
    const recoveryResponse = makeResponse();
    await handlers.get('DELETE /api/session/:sessionID')({
      body: undefined,
      method: 'DELETE',
      originalUrl: '/api/session/partial-delete',
      params: { sessionID: 'partial-delete' },
      principal: admin,
    }, recoveryResponse, vi.fn());
    await vi.waitFor(() => expect(harness.auditEvents.filter((event) => (
      event.action === 'session.deleted' && event.target_id === 'partial-delete'
    )).length).toBeGreaterThanOrEqual(2), { timeout: 1000, interval: 2 }).catch(() => {});
    const recoveryAudit = harness.auditEvents.filter((event) => (
      event.action === 'session.deleted' && event.target_id === 'partial-delete'
    )).at(-1);

    expect({ status: recoveryResponse.statusCode, payload: recoveryResponse.payload }).toEqual({
      status: 200,
      payload: true,
    });
    expect(harness.getOwnership('partial-delete')?.archived_at).toEqual(expect.any(String));
    expect(harness.openCodeDeleteRequests.filter(({ sessionId }) => sessionId === 'partial-delete')).toHaveLength(2);
    expect(recoveryAudit).toEqual(expect.objectContaining({
      success: true,
      metadata: expect.objectContaining({
        upstreamDeleted: false,
        upstreamAlreadyAbsent: true,
        ownershipTombstoned: true,
        idempotentReplay: false,
      }),
    }));
  });

  it('deletes owned legacy archived sessions by ownership without forwarding a directory scope', async () => {
    const repositoryPath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-delete-current-'));
    const legacyDirectory = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-delete-legacy-'));
    temporaryDirectories.push(repositoryPath, legacyDirectory);
    const project = {
      id: '33333333-3333-4333-8333-333333333333',
      label: 'Delete Project',
      repository_path: repositoryPath,
      remote_url: null,
      default_branch: 'main',
      status: 'active',
    };
    const ownership = (sessionId, userId) => ({
      session_id: sessionId,
      user_id: userId,
      project_id: project.id,
      branch_name: 'main',
      public_directory: '/projects/delete/main',
      archived_at: null,
    });
    const harness = await createHarness({
      projects: [project],
      accessRows: [{ user_id: USER_IDS.developer, project_id: project.id, is_default: true, github_account_id: null }],
      branchRows: [{
        user_id: USER_IDS.developer,
        project_id: project.id,
        branch_name: 'main',
        workspace_path: repositoryPath,
        is_default: true,
      }],
      ownershipRows: [
        ownership('legacy-archived', USER_IDS.developer),
        ownership('current-archived', USER_IDS.developer),
        ownership('foreign-archived', USER_IDS.admin),
      ],
      openCodeSessions: [
        { id: 'legacy-archived', directory: legacyDirectory, time: { updated: 300, archived: 310 } },
        { id: 'current-archived', directory: repositoryPath, time: { updated: 200, archived: 210 } },
        { id: 'foreign-archived', directory: legacyDirectory, time: { updated: 100, archived: 110 } },
      ],
    });
    const { cookie } = await passwordLogin(harness);
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete', 'use'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app, {
      buildOpenCodeUrl: (pathname) => `http://opencode.test${pathname}`,
      getOpenCodeAuthHeaders: () => ({}),
    });
    const deleteHandler = handlers.get('DELETE /api/session/:sessionID');

    const runDelete = async (sessionID, directory) => {
      const request = makeRequest({ cookie, method: 'DELETE', path: `/session/${sessionID}`, csrf: true });
      request.params = { sessionID };
      request.url = `/session/${sessionID}?directory=${encodeURIComponent(directory)}`;
      request.originalUrl = `/api/session/${sessionID}?directory=${encodeURIComponent(directory)}`;
      request.headers['x-opencode-directory'] = directory;
      request.body = { directory };
      const response = makeResponse();
      await harness.runtime.authController.requireAuth(request, response, () => deleteHandler(request, response, vi.fn()));
      return { request, response };
    };

    const legacy = await runDelete('legacy-archived', legacyDirectory);
    expect(legacy.response.statusCode).toBe(200);
    expect(legacy.request.url).toBe('/session/legacy-archived');
    expect(legacy.request.originalUrl).toBe('/api/session/legacy-archived');
    expect(legacy.request.body).toEqual({});
    expect(legacy.request.headers).not.toHaveProperty('x-opencode-directory');
    expect(harness.openCodeDeleteRequests[0]).toEqual({
      sessionId: 'legacy-archived',
      url: 'http://opencode.test/session/legacy-archived',
    });
    expect(harness.analyticsRetentionLocks.has(USER_IDS.developer)).toBe(true);
    expect(harness.getOwnership('legacy-archived')?.archived_at).toEqual(expect.any(String));

    const current = await runDelete('current-archived', repositoryPath);
    expect(current.response.statusCode).toBe(200);
    expect(harness.openCodeDeleteRequests[1]?.url).toBe('http://opencode.test/session/current-archived');

    const currentReplay = await runDelete('current-archived', repositoryPath);
    expect({ status: currentReplay.response.statusCode, payload: currentReplay.response.payload }).toEqual({
      status: 200,
      payload: true,
    });
    expect(harness.openCodeDeleteRequests).toHaveLength(2);
    expect(harness.analyticsRetentionLocks.has(USER_IDS.developer)).toBe(true);
    await vi.waitFor(() => expect(harness.auditEvents.filter((event) => (
      event.action === 'session.deleted' && event.target_id === 'current-archived'
    )).length).toBeGreaterThanOrEqual(2), { timeout: 1000, interval: 2 }).catch(() => {});
    expect(harness.auditEvents.filter((event) => (
      event.action === 'session.deleted' && event.target_id === 'current-archived'
    )).at(-1)?.metadata).toEqual(expect.objectContaining({
      analyticsRetentionLocked: true,
      idempotentReplay: true,
      ownershipTombstoned: true,
    }));

    const foreign = await runDelete('foreign-archived', legacyDirectory);
    expect(foreign.response.statusCode).toBe(404);
    expect(foreign.response.payload).toEqual({ error: 'Session not found' });
    expect(harness.openCodeDeleteRequests).toHaveLength(2);

    const otherRoute = makeRequest({ cookie, method: 'GET', path: '/session/legacy-archived/message' });
    otherRoute.url = `/session/legacy-archived/message?directory=${encodeURIComponent(legacyDirectory)}`;
    otherRoute.originalUrl = `/api/session/legacy-archived/message?directory=${encodeURIComponent(legacyDirectory)}`;
    const denied = makeResponse();
    await harness.runtime.authController.requireAuth(otherRoute, denied, vi.fn());
    expect(denied.statusCode).toBe(403);
    expect(denied.payload.error).toBe('Directory is outside your assigned workspace');
  });

  it('locks analytics before upstream deletion and fails closed when the migration is missing', async () => {
    const repositoryPath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-delete-migration-'));
    temporaryDirectories.push(repositoryPath);
    const project = {
      id: '33333333-3333-4333-8333-333333333333', label: 'Delete Project', repository_path: repositoryPath,
      remote_url: null, default_branch: 'main', status: 'active',
    };
    const harness = await createHarness({
      missingAnalyticsRetentionFunctions: true,
      projects: [project],
      accessRows: [{ user_id: USER_IDS.developer, project_id: project.id, is_default: true, github_account_id: null }],
      branchRows: [{
        user_id: USER_IDS.developer, project_id: project.id, branch_name: 'main', workspace_path: repositoryPath, is_default: true,
      }],
      ownershipRows: [{
        session_id: 'migration-blocked', user_id: USER_IDS.developer, project_id: project.id,
        branch_name: 'main', public_directory: '/projects/delete/main', archived_at: null,
      }],
      openCodeSessions: [{ id: 'migration-blocked', directory: repositoryPath, time: { updated: 100, archived: 110 } }],
    });
    const { cookie } = await passwordLogin(harness);
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete', 'use'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app, {
      buildOpenCodeUrl: (pathname) => `http://opencode.test${pathname}`,
      getOpenCodeAuthHeaders: () => ({}),
    });
    const request = makeRequest({ cookie, method: 'DELETE', path: '/session/migration-blocked', csrf: true });
    request.params = { sessionID: 'migration-blocked' };
    request.originalUrl = '/api/session/migration-blocked';
    const response = makeResponse();
    await harness.runtime.authController.requireAuth(
      request,
      response,
      () => handlers.get('DELETE /api/session/:sessionID')(request, response, vi.fn()),
    );

    expect(response.statusCode).toBe(503);
    expect(response.payload).toEqual({
      error: 'Database migration required',
      code: 'schema_migration_required',
      requiredMigration: '20260807100000',
    });
    expect(harness.openCodeDeleteRequests).toHaveLength(0);
    expect(harness.getOpenCodeSession('migration-blocked')).not.toBeNull();
    expect(harness.getOwnership('migration-blocked')?.archived_at).toBeNull();
    const audit = await waitForAudit(harness, 'session.deleted', 'migration-blocked');
    expect(audit).toEqual(expect.objectContaining({
      success: false,
      metadata: expect.objectContaining({ analyticsRetentionLocked: false, upstreamDeleted: false }),
    }));
  });

  it('keeps the developer retention lock when a later upstream delete fails', async () => {
    const repositoryPath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-delete-upstream-'));
    temporaryDirectories.push(repositoryPath);
    const project = {
      id: '33333333-3333-4333-8333-333333333333', label: 'Delete Project', repository_path: repositoryPath,
      remote_url: null, default_branch: 'main', status: 'active',
    };
    const harness = await createHarness({
      projects: [project],
      accessRows: [{ user_id: USER_IDS.developer, project_id: project.id, is_default: true, github_account_id: null }],
      branchRows: [{
        user_id: USER_IDS.developer, project_id: project.id, branch_name: 'main', workspace_path: repositoryPath, is_default: true,
      }],
      ownershipRows: [{
        session_id: 'upstream-failed', user_id: USER_IDS.developer, project_id: project.id,
        branch_name: 'main', public_directory: '/projects/delete/main', archived_at: null,
      }],
      openCodeSessions: [{ id: 'upstream-failed', directory: repositoryPath, time: { updated: 100, archived: 110 } }],
    });
    harness.setOpenCodeDeleteUnavailable(true);
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete', 'use'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app, {
      buildOpenCodeUrl: (pathname) => `http://opencode.test${pathname}`,
      getOpenCodeAuthHeaders: () => ({}),
    });
    const response = makeResponse();
    await handlers.get('DELETE /api/session/:sessionID')({
      body: undefined,
      method: 'DELETE',
      originalUrl: '/api/session/upstream-failed',
      params: { sessionID: 'upstream-failed' },
      principal: {
        scope: 'managed', id: USER_IDS.developer, role: 'developer',
        assignments: [{ projectId: project.id, branchName: 'main', repositoryPath, isDefault: true }],
      },
    }, response, vi.fn());

    expect(response.statusCode).toBe(503);
    expect(harness.analyticsRetentionLocks.has(USER_IDS.developer)).toBe(true);
    expect(harness.getOpenCodeSession('upstream-failed')).not.toBeNull();
    expect(harness.getOwnership('upstream-failed')?.archived_at).toBeNull();
    const audit = await waitForAudit(harness, 'session.deleted', 'upstream-failed');
    expect(audit).toEqual(expect.objectContaining({
      success: false,
      metadata: expect.objectContaining({ analyticsRetentionLocked: true, upstreamDeleted: false }),
    }));
  });

  it('purges only unprotected activity and reports deleted and preserved counts', async () => {
    const harness = await createHarness({
      signedInRole: 'admin',
      activityPurgeResult: { deletedCount: 17, protectedCount: 23 },
    });
    const login = await passwordLogin(harness, { role: 'admin' });
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete', 'use'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app);
    const response = makeResponse();
    await handlers.get('DELETE /api/admin/activity')({
      body: { confirm: true },
      principal,
    }, response);
    expect(response.payload).toEqual({ purged: true, deletedCount: 17, protectedCount: 23 });
    const rpcCall = harness.fetchImpl.mock.calls.find(([input]) => (
      String(input).includes('/rest/v1/rpc/devryan_purge_unprotected_activity_logs')
    ));
    expect(JSON.parse(String(rpcCall?.[1]?.body))).toEqual({
      p_preserve_event_id: expect.any(String),
    });
  });

  it('clears one visible human user complete analytics snapshot behind admin confirmation', async () => {
    const harness = await createHarness({
      signedInRole: 'admin',
      profiles: [
        fixtureProfile('developer', { account_kind: 'human' }),
        fixtureProfile('admin', { account_kind: 'human' }),
      ],
      userActivityPurgeResult: { complete: true, deletedCount: 15, remainingCount: 0 },
    });
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete', 'use'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app);
    const admin = { scope: 'managed', id: USER_IDS.admin, role: 'admin' };

    const unconfirmed = makeResponse();
    await handlers.get('DELETE /api/admin/users/:userId/analytics')({
      body: {}, principal: admin, params: { userId: USER_IDS.developer },
    }, unconfirmed);
    expect(unconfirmed.statusCode).toBe(400);

    const denied = makeResponse();
    await handlers.get('DELETE /api/admin/users/:userId/analytics')({
      body: { confirm: true },
      principal: { scope: 'managed', id: USER_IDS.developer, role: 'developer' },
      params: { userId: USER_IDS.developer },
    }, denied);
    expect(denied.statusCode).toBe(403);

    const response = makeResponse();
    await handlers.get('DELETE /api/admin/users/:userId/analytics')({
      body: { confirm: true }, principal: admin, params: { userId: USER_IDS.developer },
    }, response);
    expect(response.payload).toEqual({ purged: true, deletedCount: 15, remainingCount: 0 });

    const rpcCall = harness.fetchImpl.mock.calls.find(([input]) => (
      String(input).includes('/rest/v1/rpc/devryan_purge_user_activity_logs')
    ));
    expect(JSON.parse(String(rpcCall?.[1]?.body))).toEqual({
      p_user_id: USER_IDS.developer,
      p_preserve_event_id: expect.any(String),
    });
    const audit = await waitForAudit(harness, 'activity.user_purged', USER_IDS.developer);
    expect(audit).toEqual(expect.objectContaining({
      actor_user_id: USER_IDS.admin,
      target_user_id: USER_IDS.developer,
    }));
  });

  it('saves GitHub association with the profile without revoking app sessions', async () => {
    const harness = await createHarness({
      signedInRole: 'admin',
      profiles: [
        fixtureProfile('developer', { github_account_id: 'legacy-account' }),
        fixtureProfile('admin'),
      ],
    });
    const login = await passwordLogin(harness, { role: 'admin' });
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app);
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
    const appSessionRevocations = () => harness.fetchImpl.mock.calls.filter(([input, init = {}]) => {
      const url = new URL(String(input));
      return url.pathname === '/rest/v1/app_sessions'
        && init.method === 'PATCH'
        && url.searchParams.get('user_id') === `eq.${USER_IDS.developer}`;
    });

    const clearResponse = makeResponse();
    await handlers.get('PATCH /api/admin/users/:userId')({
      body: { role: 'developer', status: 'active', githubAccountId: null },
      params: { userId: USER_IDS.developer },
      principal,
    }, clearResponse);

    expect(clearResponse.statusCode).toBe(200);
    expect(clearResponse.payload.user.github_account_id).toBeNull();
    expect(harness.getProfile(USER_IDS.developer)?.github_account_id).toBeNull();
    expect(appSessionRevocations()).toHaveLength(0);

    const invalidResponse = makeResponse();
    await handlers.get('PATCH /api/admin/users/:userId')({
      body: { githubAccountId: 'missing-account' },
      params: { userId: USER_IDS.developer },
      principal,
    }, invalidResponse);
    expect(invalidResponse.statusCode).toBe(400);
    expect(harness.getProfile(USER_IDS.developer)?.github_account_id).toBeNull();

    const suspendResponse = makeResponse();
    await handlers.get('PATCH /api/admin/users/:userId')({
      body: { role: 'developer', status: 'suspended', githubAccountId: null },
      params: { userId: USER_IDS.developer },
      principal,
    }, suspendResponse);
    expect(suspendResponse.statusCode).toBe(200);
    expect(appSessionRevocations()).toHaveLength(1);
    expect(harness.onScheduledTaskAccessChanged).toHaveBeenCalledWith({
      ownerUserId: USER_IDS.developer,
      revoked: false,
    });
  });

  it('rejects five-character password resets and accepts exactly six characters', async () => {
    const harness = await createHarness({ signedInRole: 'admin' });
    const login = await passwordLogin(harness, { role: 'admin' });
    const handlers = registerAdminRoutes(harness);
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
    const resetPassword = handlers.get('POST /api/admin/users/:userId/reset-password');

    const invalidResponse = makeResponse();
    await resetPassword({
      body: { password: 'abcde' },
      params: { userId: USER_IDS.developer },
      principal,
    }, invalidResponse);

    expect(invalidResponse.statusCode).toBe(400);
    expect(invalidResponse.payload).toEqual({ error: 'Password must be at least 6 characters' });
    expect(harness.getAuthUserUpdates()).toHaveLength(0);

    const validResponse = makeResponse();
    await resetPassword({
      body: { password: 'abcdef' },
      params: { userId: USER_IDS.developer },
      principal,
    }, validResponse);

    expect(validResponse.statusCode).toBe(200);
    expect(validResponse.payload).toEqual({ reset: true, temporaryPassword: 'abcdef' });
    expect(harness.getAuthUserUpdates()).toEqual([{
      userId: USER_IDS.developer,
      changes: { password: 'abcdef' },
    }]);
    expect(harness.fetchImpl.mock.calls.some(([input, init = {}]) => {
      const url = new URL(String(input));
      return url.pathname === '/rest/v1/app_sessions'
        && init.method === 'PATCH'
        && url.searchParams.get('user_id') === `eq.${USER_IDS.developer}`;
    })).toBe(true);
    expect(await waitForAudit(harness, 'user.password_reset', USER_IDS.developer)).toBeTruthy();
  });

  it('rejects profile GitHub accounts owned by another user and normalizes database races', async () => {
    const harness = await createHarness({
      signedInRole: 'admin',
      profiles: [
        fixtureProfile('developer'),
        fixtureProfile('admin', { github_account_id: 'account-a' }),
      ],
      githubAccounts: [fixtureGitHubAccount('account-a'), fixtureGitHubAccount('account-b')],
      githubUniqueViolationAccountId: 'account-b',
    });
    const login = await passwordLogin(harness, { role: 'admin' });
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app);
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));

    const ownedResponse = makeResponse();
    await handlers.get('PATCH /api/admin/users/:userId')({
      body: { githubAccountId: 'account-a' },
      params: { userId: USER_IDS.developer },
      principal,
    }, ownedResponse);
    expect(ownedResponse.statusCode).toBe(409);
    expect(ownedResponse.payload).toMatchObject({
      code: 'GITHUB_ACCOUNT_ALREADY_ASSIGNED',
      assignedUserId: USER_IDS.admin,
    });

    const raceResponse = makeResponse();
    await handlers.get('PATCH /api/admin/users/:userId')({
      body: { githubAccountId: 'account-b' },
      params: { userId: USER_IDS.developer },
      principal,
    }, raceResponse);
    expect(raceResponse.statusCode).toBe(409);
    expect(raceResponse.payload.code).toBe('GITHUB_ACCOUNT_ALREADY_ASSIGNED');
    expect(harness.getProfile(USER_IDS.developer)?.github_account_id).toBeNull();
  });

  it('lists token-free GitHub inventory and blocks disconnect until an account is unassigned', async () => {
    const harness = await createHarness({
      signedInRole: 'admin',
      profiles: [
        fixtureProfile('developer'),
        fixtureProfile('admin', { github_account_id: 'account-a' }),
      ],
      githubAccounts: [fixtureGitHubAccount('account-a', 'alpha'), fixtureGitHubAccount('account-b', 'beta')],
    });
    const login = await passwordLogin(harness, { role: 'admin' });
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app);
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));

    const listResponse = makeResponse();
    await handlers.get('GET /api/admin/github-accounts')({ principal }, listResponse);
    expect(listResponse.statusCode).toBe(200);
    expect(listResponse.payload.accounts).toHaveLength(2);
    expect(listResponse.payload.accounts[0]).not.toHaveProperty('accessToken');
    expect(listResponse.payload.accounts.find((account) => account.id === 'account-a')?.assignedUser).toMatchObject({
      id: USER_IDS.admin,
      displayName: 'Test Administrator',
    });

    const seniorPrincipal = { ...principal, role: 'senior_developer' };
    const deniedListResponse = makeResponse();
    await handlers.get('GET /api/admin/github-accounts')({ principal: seniorPrincipal }, deniedListResponse);
    expect(deniedListResponse.statusCode).toBe(403);

    const deniedDeleteResponse = makeResponse();
    await handlers.get('DELETE /api/admin/github-accounts/:accountId')({
      params: { accountId: 'account-b' },
      principal: seniorPrincipal,
    }, deniedDeleteResponse);
    expect(deniedDeleteResponse.statusCode).toBe(403);
    expect(harness.getGitHubAccount('account-b')).not.toBeNull();

    const assignedResponse = makeResponse();
    await handlers.get('DELETE /api/admin/github-accounts/:accountId')({
      params: { accountId: 'account-a' },
      principal,
    }, assignedResponse);
    expect(assignedResponse.statusCode).toBe(409);
    expect(assignedResponse.payload.code).toBe('GITHUB_ACCOUNT_ASSIGNED');
    expect(harness.getGitHubAccount('account-a')).not.toBeNull();

    const unassignedResponse = makeResponse();
    await handlers.get('DELETE /api/admin/github-accounts/:accountId')({
      params: { accountId: 'account-b' },
      principal,
    }, unassignedResponse);
    expect(unassignedResponse.statusCode).toBe(200);
    expect(unassignedResponse.payload).toEqual({ removed: true });
    expect(harness.getGitHubAccount('account-b')).toBeNull();
  });

  it('atomically moves a GitHub account from the hidden developer fixture to the signed-in administrator', async () => {
    const accessRows = [
      { user_id: USER_IDS.developer, project_id: 'project', is_default: true, github_account_id: 'account-a' },
      { user_id: USER_IDS.admin, project_id: 'project', is_default: true, github_account_id: null },
    ];
    const harness = await createHarness({
      signedInRole: 'admin',
      profiles: [
        fixtureProfile('developer', { github_account_id: 'account-a' }),
        fixtureProfile('admin'),
      ],
      accessRows,
      githubAccounts: [fixtureGitHubAccount('account-a', 'alpha')],
    });
    const login = await passwordLogin(harness, { role: 'admin' });
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app);
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
    const closeDeveloper = vi.fn();
    const closeAdministrator = vi.fn();
    harness.runtime.registerConnection({ id: USER_IDS.developer, scope: 'managed' }, closeDeveloper);
    harness.runtime.registerConnection({ id: USER_IDS.admin, scope: 'managed' }, closeAdministrator);

    const response = makeResponse();
    await handlers.get('PUT /api/admin/github-accounts/:accountId/assignment')({
      params: { accountId: 'account-a' },
      body: { userId: USER_IDS.admin },
      principal,
    }, response);

    expect(response.statusCode).toBe(200);
    expect(response.payload).toMatchObject({
      accountId: 'account-a',
      previousAssignedUser: { id: USER_IDS.developer, displayName: 'Test Developer' },
      assignedUser: { id: USER_IDS.admin, displayName: 'Test Administrator' },
    });
    expect(harness.getProfile(USER_IDS.developer)?.github_account_id).toBeNull();
    expect(harness.getProfile(USER_IDS.admin)?.github_account_id).toBe('account-a');
    expect(accessRows).toMatchObject([
      { user_id: USER_IDS.developer, github_account_id: null },
      { user_id: USER_IDS.admin, github_account_id: 'account-a' },
    ]);
    expect(harness.getGitHubAccount('account-a')).not.toBeNull();
    expect(closeDeveloper).toHaveBeenCalledOnce();
    expect(closeAdministrator).toHaveBeenCalledOnce();
    await expect(waitForAudit(harness, 'github.account_assignment_changed', 'account-a')).resolves.toMatchObject({
      metadata: expect.objectContaining({
        previousUserId: USER_IDS.developer,
        assignedUserId: USER_IDS.admin,
      }),
    });

    const idempotentResponse = makeResponse();
    await handlers.get('PUT /api/admin/github-accounts/:accountId/assignment')({
      params: { accountId: 'account-a' },
      body: { userId: USER_IDS.admin },
      principal,
    }, idempotentResponse);
    expect(idempotentResponse.statusCode).toBe(200);
    expect(idempotentResponse.payload.assignedUser.id).toBe(USER_IDS.admin);
    expect(harness.getProfile(USER_IDS.admin)?.github_account_id).toBe('account-a');
  });

  it('reassigns to visible humans, unassigns without deleting credentials, and rejects unsafe targets', async () => {
    const humanUserId = '44444444-4444-4444-8444-444444444444';
    const hiddenFixtureId = '55555555-5555-4555-8555-555555555555';
    const conflictUserId = '66666666-6666-4666-8666-666666666666';
    const harness = await createHarness({
      signedInRole: 'admin',
      profiles: [
        fixtureProfile('developer', { github_account_id: 'account-a' }),
        fixtureProfile('admin'),
        fixtureProfile('developer', {
          id: humanUserId,
          email: 'human@example.test',
          display_name: 'Human Developer',
          account_kind: 'human',
        }),
        fixtureProfile('developer', {
          id: hiddenFixtureId,
          email: 'hidden@example.test',
          display_name: 'Other Test Developer',
        }),
        fixtureProfile('developer', {
          id: conflictUserId,
          email: 'conflict@example.test',
          display_name: 'Assigned Human',
          account_kind: 'human',
          github_account_id: 'account-b',
        }),
      ],
      githubAccounts: [
        fixtureGitHubAccount('account-a', 'alpha'),
        fixtureGitHubAccount('account-b', 'beta'),
      ],
    });
    const login = await passwordLogin(harness, { role: 'admin' });
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app);
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
    const route = handlers.get('PUT /api/admin/github-accounts/:accountId/assignment');

    const humanResponse = makeResponse();
    await route({ params: { accountId: 'account-a' }, body: { userId: humanUserId }, principal }, humanResponse);
    expect(humanResponse.statusCode).toBe(200);
    expect(humanResponse.payload.assignedUser).toMatchObject({ id: humanUserId, displayName: 'Human Developer' });

    const unassignResponse = makeResponse();
    await route({ params: { accountId: 'account-a' }, body: { userId: null }, principal }, unassignResponse);
    expect(unassignResponse.statusCode).toBe(200);
    expect(unassignResponse.payload.assignedUser).toBeNull();
    expect(harness.getProfile(humanUserId)?.github_account_id).toBeNull();
    expect(harness.getGitHubAccount('account-a')).not.toBeNull();

    const hiddenResponse = makeResponse();
    await route({ params: { accountId: 'account-a' }, body: { userId: hiddenFixtureId }, principal }, hiddenResponse);
    expect(hiddenResponse.statusCode).toBe(403);
    expect(hiddenResponse.payload.code).toBe('GITHUB_ASSIGNMENT_TARGET_NOT_ALLOWED');

    const conflictResponse = makeResponse();
    await route({ params: { accountId: 'account-a' }, body: { userId: conflictUserId }, principal }, conflictResponse);
    expect(conflictResponse.statusCode).toBe(409);
    expect(conflictResponse.payload).toMatchObject({
      code: 'GITHUB_ASSIGNMENT_TARGET_CONFLICT',
      conflictingAccountId: 'account-b',
    });

    const missingTargetResponse = makeResponse();
    await route({
      params: { accountId: 'account-a' },
      body: { userId: '77777777-7777-4777-8777-777777777777' },
      principal,
    }, missingTargetResponse);
    expect(missingTargetResponse.statusCode).toBe(404);
    expect(missingTargetResponse.payload.code).toBe('GITHUB_ASSIGNMENT_TARGET_NOT_FOUND');

    const missingAccountResponse = makeResponse();
    await route({ params: { accountId: 'missing' }, body: { userId: null }, principal }, missingAccountResponse);
    expect(missingAccountResponse.statusCode).toBe(404);
    expect(missingAccountResponse.payload.code).toBe('GITHUB_ACCOUNT_NOT_FOUND');

    const deniedResponse = makeResponse();
    await route({
      params: { accountId: 'account-a' },
      body: { userId: null },
      principal: { ...principal, role: 'senior_developer' },
    }, deniedResponse);
    expect(deniedResponse.statusCode).toBe(403);
  });

  it('returns a migration-required response when the GitHub reassignment function is missing', async () => {
    const harness = await createHarness({
      signedInRole: 'admin',
      missingGithubReassignmentFunction: true,
      githubAccounts: [fixtureGitHubAccount('account-a', 'alpha')],
    });
    const login = await passwordLogin(harness, { role: 'admin' });
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app);
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));

    const response = makeResponse();
    await handlers.get('PUT /api/admin/github-accounts/:accountId/assignment')({
      params: { accountId: 'account-a' },
      body: { userId: null },
      principal,
    }, response);

    expect(response.statusCode).toBe(503);
    expect(response.payload).toEqual({
      error: 'Database migration required',
      code: 'schema_migration_required',
      requiredMigration: '20260804120000',
    });
  });

  it('returns a migration-required response when the GitHub profile column is missing', async () => {
    const harness = await createHarness({
      signedInRole: 'admin',
      missingGithubAccountColumn: true,
    });
    const login = await passwordLogin(harness, { role: 'admin' });
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app);
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));

    const response = makeResponse();
    await handlers.get('GET /api/admin/github-accounts')({ principal }, response);

    expect(response.statusCode).toBe(503);
    expect(response.payload).toEqual({
      error: 'Database migration required',
      code: 'schema_migration_required',
      requiredMigration: '20260804100000',
    });
  });

  it('allows worktree reads while denying developer manual worktree and branch creation by default', async () => {
    const repositoryPath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-route-policy-'));
    temporaryDirectories.push(repositoryPath);
    const project = {
      id: '33333333-3333-4333-8333-333333333333',
      label: 'Route Policy',
      repository_path: repositoryPath,
      remote_url: null,
      default_branch: 'main',
      status: 'active',
    };
    const harness = await createHarness({
      signedInRole: 'developer',
      projects: [project],
      accessRows: [{ user_id: USER_IDS.developer, project_id: project.id, is_default: true, github_account_id: null }],
      branchRows: [{
        user_id: USER_IDS.developer,
        project_id: project.id,
        branch_name: 'main',
        workspace_path: repositoryPath,
        is_default: true,
      }],
    });
    const login = await passwordLogin(harness, { role: 'developer' });

    for (const [method, requestPath] of [
      ['GET', '/git/worktrees'],
      ['GET', '/git/worktree-root'],
      ['GET', '/git/worktrees/operations'],
      ['GET', '/git/worktrees/operations/operation-1'],
      ['POST', '/git/worktrees/validate'],
      ['POST', '/git/worktrees/preview'],
      ['POST', '/git/checkout'],
    ]) {
      const response = makeResponse();
      const next = vi.fn(() => response.json({ allowed: true }));
      await harness.runtime.authController.requireAuth(makeRequest({
        cookie: login.cookie,
        method,
        path: requestPath,
        csrf: method !== 'GET',
      }), response, next);
      expect(response.statusCode, `${method} ${requestPath}`).toBe(200);
      expect(next, `${method} ${requestPath}`).toHaveBeenCalledOnce();
    }

    const branchTargetResponse = makeResponse();
    const branchTargetNext = vi.fn(() => branchTargetResponse.json({ allowed: true }));
    await harness.runtime.authController.requireAuth(makeRequest({
      cookie: login.cookie,
      method: 'POST',
      path: `/projects/${project.id}/branch-target`,
      csrf: true,
      body: { branchName: 'main' },
    }), branchTargetResponse, branchTargetNext);
    expect(branchTargetResponse.statusCode).toBe(200);
    expect(branchTargetNext).toHaveBeenCalledOnce();

    const deniedRetryResponse = makeResponse();
    await harness.runtime.authController.requireAuth(makeRequest({
      cookie: login.cookie,
      method: 'POST',
      path: '/git/worktrees/operations/operation-1/retry',
      csrf: true,
    }), deniedRetryResponse, vi.fn());
    expect(deniedRetryResponse.statusCode).toBe(403);
    expect(deniedRetryResponse.payload).toEqual({
      error: 'Worktree creation is disabled by policy',
      code: 'WORKTREE_CREATION_DISABLED',
    });

    for (const request of [
      { path: '/git/branches', body: { name: 'feature' } },
    ]) {
      const deniedCreateResponse = makeResponse();
      const deniedCreateNext = vi.fn();
      await harness.runtime.authController.requireAuth(makeRequest({
        cookie: login.cookie,
        method: 'POST',
        path: request.path,
        csrf: true,
        body: request.body,
      }), deniedCreateResponse, deniedCreateNext);
      expect(deniedCreateResponse.statusCode, request.path).toBe(403);
      expect(deniedCreateResponse.payload.error, request.path).toBe('Branch creation is disabled by policy');
      expect(deniedCreateNext, request.path).not.toHaveBeenCalled();
    }

    const existingWorktreeResponse = makeResponse();
    const existingWorktreeNext = vi.fn(() => existingWorktreeResponse.json({ allowed: true }));
    await harness.runtime.authController.requireAuth(makeRequest({
      cookie: login.cookie,
      method: 'POST',
      path: '/git/worktrees',
      csrf: true,
      body: { mode: 'existing', existingBranch: 'main' },
    }), existingWorktreeResponse, existingWorktreeNext);
    expect(existingWorktreeResponse.statusCode).toBe(403);
    expect(existingWorktreeResponse.payload).toEqual({
      error: 'Worktree creation is disabled by policy',
      code: 'WORKTREE_CREATION_DISABLED',
    });
    expect(existingWorktreeNext).not.toHaveBeenCalled();

    const deniedRenameResponse = makeResponse();
    const deniedRenameNext = vi.fn();
    await harness.runtime.authController.requireAuth(makeRequest({
      cookie: login.cookie,
      method: 'PUT',
      path: '/git/branches/rename',
      csrf: true,
      body: {
        directory: repositoryPath,
        oldName: 'main',
        newName: 'renamed-main',
      },
    }), deniedRenameResponse, deniedRenameNext);
    expect(deniedRenameResponse.statusCode).toBe(403);
    expect(deniedRenameResponse.payload.error).toBe('Git operation is not allowed by policy');
    expect(deniedRenameNext).not.toHaveBeenCalled();

    for (const requestPath of ['/git/worktrees', '/git/branches', '/git/remote-branches']) {
      const deniedDeleteResponse = makeResponse();
      const deniedDeleteNext = vi.fn();
      await harness.runtime.authController.requireAuth(makeRequest({
        cookie: login.cookie,
        method: 'DELETE',
        path: requestPath,
        csrf: true,
        body: { directory: repositoryPath },
      }), deniedDeleteResponse, deniedDeleteNext);
      expect(deniedDeleteResponse.statusCode, requestPath).toBe(403);
      expect(deniedDeleteResponse.payload.error, requestPath).toBe('Git operation is not allowed by policy');
      expect(deniedDeleteNext, requestPath).not.toHaveBeenCalled();
    }

    const deniedResponse = makeResponse();
    await harness.runtime.authController.requireAuth(makeRequest({
      cookie: login.cookie,
      path: '/git/identities',
    }), deniedResponse, vi.fn());
    expect(deniedResponse.statusCode).toBe(403);
  });

  it('allows an existing-branch worktree override without granting branch creation', async () => {
    const repositoryPath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-worktree-override-'));
    temporaryDirectories.push(repositoryPath);
    const project = {
      id: '34343434-3434-4434-8434-343434343434',
      label: 'Worktree Override',
      repository_path: repositoryPath,
      remote_url: null,
      default_branch: 'main',
      status: 'active',
    };
    const harness = await createHarness({
      signedInRole: 'developer',
      projects: [project],
      accessRows: [{ user_id: USER_IDS.developer, project_id: project.id, is_default: true, github_account_id: null }],
      branchRows: [{
        user_id: USER_IDS.developer,
        project_id: project.id,
        branch_name: 'main',
        workspace_path: repositoryPath,
        is_default: true,
      }],
      userPolicies: [{
        user_id: USER_IDS.developer,
        settings_pages: null,
        settings_permission_overrides: {},
        capabilities: { createWorktrees: true },
        settings_overrides: {},
        feature_overrides: {},
      }],
    });
    const login = await passwordLogin(harness, { role: 'developer' });

    const existingResponse = makeResponse();
    const existingNext = vi.fn(() => existingResponse.json({ created: true }));
    await harness.runtime.authController.requireAuth(makeRequest({
      cookie: login.cookie,
      method: 'POST',
      path: '/git/worktrees',
      csrf: true,
      body: { mode: 'existing', existingBranch: 'main' },
    }), existingResponse, existingNext);
    expect(existingResponse.statusCode).toBe(200);
    expect(existingNext).toHaveBeenCalledOnce();

    const newBranchResponse = makeResponse();
    await harness.runtime.authController.requireAuth(makeRequest({
      cookie: login.cookie,
      method: 'POST',
      path: '/git/worktrees',
      csrf: true,
      body: { mode: 'new', branchName: 'feature', startRef: 'main' },
    }), newBranchResponse, vi.fn());
    expect(newBranchResponse.statusCode).toBe(403);
    expect(newBranchResponse.payload.error).toBe('Branch creation is disabled by policy');
  });

  it('allows a developer branch creation when the per-user capability is enabled', async () => {
    const harness = await createHarness({
      signedInRole: 'developer',
      userPolicies: [{
        user_id: USER_IDS.developer,
        settings_pages: null,
        settings_permission_overrides: {},
        capabilities: { createBranches: true },
        settings_overrides: {},
        feature_overrides: {},
      }],
    });
    const login = await passwordLogin(harness, { role: 'developer' });
    const response = makeResponse();
    const next = vi.fn(() => response.json({ allowed: true }));

    await harness.runtime.authController.requireAuth(makeRequest({
      cookie: login.cookie,
      method: 'POST',
      path: '/git/branches',
      csrf: true,
      body: { name: 'feature' },
    }), response, next);

    expect(response.statusCode).toBe(200);
    expect(next).toHaveBeenCalledOnce();
  });

  it('retains worktree maintenance deletion for managed administrators', async () => {
    const harness = await createHarness({ signedInRole: 'admin' });
    const login = await passwordLogin(harness, { role: 'admin' });
    const response = makeResponse();
    const next = vi.fn(() => response.json({ allowed: true }));
    await harness.runtime.authController.requireAuth(makeRequest({
      cookie: login.cookie,
      method: 'DELETE',
      path: '/git/worktrees',
      csrf: true,
    }), response, next);
    expect(response.statusCode).toBe(200);
    expect(next).toHaveBeenCalledOnce();
  });

  it('keeps commit-message generation outside the worktree mutation lock without weakening managed authorization', async () => {
    const repositoryPath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-commit-message-lock-'));
    temporaryDirectories.push(repositoryPath);
    const project = {
      id: '55555555-5555-4555-8555-555555555555',
      label: 'Commit Message Lock',
      repository_path: repositoryPath,
      remote_url: null,
      default_branch: 'main',
      status: 'active',
    };
    const harness = await createHarness({
      signedInRole: 'developer',
      projects: [project],
      accessRows: [{ user_id: USER_IDS.developer, project_id: project.id, is_default: true, github_account_id: null }],
      branchRows: [{
        user_id: USER_IDS.developer,
        project_id: project.id,
        branch_name: 'main',
        workspace_path: repositoryPath,
        is_default: true,
      }],
    });
    const login = await passwordLogin(harness, { role: 'developer' });

    const heldMutationResponse = makeResponse();
    const heldMutationNext = vi.fn();
    await harness.runtime.authController.requireAuth(makeRequest({
      cookie: login.cookie,
      method: 'POST',
      path: '/git/commit',
      csrf: true,
      body: { directory: repositoryPath, message: 'test: hold mutation lock' },
    }), heldMutationResponse, heldMutationNext);
    expect(heldMutationNext).toHaveBeenCalledOnce();

    const draftResponse = makeResponse();
    const draftNext = vi.fn(() => draftResponse.json({ allowed: true }));
    await harness.runtime.authController.requireAuth(makeRequest({
      cookie: login.cookie,
      method: 'POST',
      path: '/git/commit-message/draft',
      csrf: true,
      body: { directory: repositoryPath, selectedFiles: ['src/app.ts'] },
    }), draftResponse, draftNext);
    expect(draftResponse.statusCode).toBe(200);
    expect(draftNext).toHaveBeenCalledOnce();

    const queuedMutationResponse = makeResponse();
    const queuedMutationNext = vi.fn(() => queuedMutationResponse.json({ allowed: true }));
    const queuedMutation = harness.runtime.authController.requireAuth(makeRequest({
      cookie: login.cookie,
      method: 'POST',
      path: '/git/stage',
      csrf: true,
      body: { directory: repositoryPath, files: ['src/app.ts'] },
    }), queuedMutationResponse, queuedMutationNext);
    await new Promise((resolve) => setImmediate(resolve));
    expect(queuedMutationNext).not.toHaveBeenCalled();

    heldMutationResponse.json({ committed: true });
    await queuedMutation;
    expect(queuedMutationNext).toHaveBeenCalledOnce();

    const missingCsrfResponse = makeResponse();
    await harness.runtime.authController.requireAuth(makeRequest({
      cookie: login.cookie,
      method: 'POST',
      path: '/git/commit-message/draft',
      body: { directory: repositoryPath, selectedFiles: ['src/app.ts'] },
    }), missingCsrfResponse, vi.fn());
    expect(missingCsrfResponse.statusCode).toBe(403);
    expect(missingCsrfResponse.payload.error).toBe('Missing CSRF request header');
  });

  it('normalizes SDK-encoded directory headers without weakening managed path authorization', async () => {
    const repositoryPath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-question-policy-'));
    const outsidePath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-question-outside-'));
    temporaryDirectories.push(repositoryPath, outsidePath);
    const literalPercentPath = path.join(repositoryPath, '%2Fliteral');
    const symlinkEscapePath = path.join(repositoryPath, 'escape');
    await fs.mkdir(literalPercentPath, { recursive: true });
    await fs.symlink(outsidePath, symlinkEscapePath, 'dir');

    const project = {
      id: '44444444-4444-4444-8444-444444444444',
      label: 'Question Header Policy',
      repository_path: repositoryPath,
      remote_url: null,
      default_branch: 'main',
      status: 'active',
    };
    const harness = await createHarness({
      signedInRole: 'developer',
      projects: [project],
      accessRows: [{ user_id: USER_IDS.developer, project_id: project.id, is_default: true, github_account_id: null }],
      branchRows: [{
        user_id: USER_IDS.developer,
        project_id: project.id,
        branch_name: 'main',
        workspace_path: repositoryPath,
        is_default: true,
      }],
    });
    const login = await passwordLogin(harness, { role: 'developer' });
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
    const assignment = principal.assignments[0];
    const worktreePath = path.join(assignment.worktreeContainerPath, 'sdk-feature');

    for (const directoryHeader of [
      repositoryPath,
      encodeURIComponent(repositoryPath),
      encodeURIComponent(worktreePath),
      literalPercentPath,
    ]) {
      const request = makeRequest({
        cookie: login.cookie,
        method: 'POST',
        path: '/question/que_test/reply',
        csrf: true,
      });
      request.headers['x-opencode-directory'] = directoryHeader;
      const response = makeResponse();
      const next = vi.fn(() => response.json({ allowed: true }));

      await harness.runtime.authController.requireAuth(request, response, next);

      expect(response.statusCode, directoryHeader).toBe(200);
      expect(next, directoryHeader).toHaveBeenCalledOnce();
      expect(request.headers['x-opencode-directory']).toBe(
        await harness.runtime.translateDirectoryValue(
          principal,
          directoryHeader === literalPercentPath
            ? directoryHeader
            : decodeURIComponent(directoryHeader),
        ),
      );
    }

    const traversalPath = path.join(repositoryPath, '..', path.basename(outsidePath));
    for (const directoryHeader of [
      '%E0%A4%A',
      encodeURIComponent(outsidePath),
      encodeURIComponent(traversalPath),
      encodeURIComponent(symlinkEscapePath),
    ]) {
      const request = makeRequest({
        cookie: login.cookie,
        method: 'POST',
        path: '/question/que_test/reply',
        csrf: true,
      });
      request.headers['x-opencode-directory'] = directoryHeader;
      const response = makeResponse();
      const next = vi.fn();

      await harness.runtime.authController.requireAuth(request, response, next);

      expect(response.statusCode, directoryHeader).toBe(403);
      expect(response.payload).toEqual({ error: 'Directory is outside your assigned workspace' });
      expect(next, directoryHeader).not.toHaveBeenCalled();
    }
  });

  it('updates managed project metadata for administrators and projects it into settings', async () => {
    const project = {
      id: '33333333-3333-4333-8333-333333333333',
      label: 'Before',
      repository_path: '/tmp/devryan-managed-project',
      remote_url: null,
      default_branch: 'main',
      status: 'active',
      icon: null,
      color: null,
      icon_background: null,
      icon_image: null,
    };
    const harness = await createHarness({
      signedInRole: 'admin',
      projects: [project],
      accessRows: [{ user_id: USER_IDS.admin, project_id: project.id, is_default: true, github_account_id: null }],
      branchRows: [{
        user_id: USER_IDS.admin,
        project_id: project.id,
        branch_name: 'main',
        workspace_path: project.repository_path,
        is_default: true,
      }],
    });
    const login = await passwordLogin(harness, { role: 'admin' });
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app, {
      readSettingsFromDiskMigrated: async () => ({ themeId: 'host-theme' }),
    });

    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
    const updateResponse = makeResponse();
    await handlers.get('PUT /api/admin/projects/:projectId')({
      body: { label: 'After', icon: 'code', color: 'blue', iconBackground: '#ffffff' },
      params: { projectId: project.id },
      principal,
    }, updateResponse);
    expect(updateResponse.statusCode).toBe(200);
    expect(harness.onManagedProjectMetadataChanged).toHaveBeenCalledTimes(1);
    expect(harness.onManagedProjectMetadataChanged).toHaveBeenLastCalledWith(project.id);

    const refreshedPrincipal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
    const settingsResponse = makeResponse();
    await handlers.get('GET /api/config/settings')({ principal: refreshedPrincipal }, settingsResponse, vi.fn());
    expect(settingsResponse.payload.projects).toEqual([expect.objectContaining({
      id: project.id,
      label: 'After',
      path: project.repository_path,
      icon: 'code',
      color: 'blue',
      iconBackground: '#ffffff',
      branches: [{ name: 'main', directory: project.repository_path, isDefault: true }],
    })]);

    const managedProject = await harness.runtime.resolveManagedProject({ principal: refreshedPrincipal }, project.id);
    await managedProject.persistIconImage({ mime: 'image/png', updatedAt: 1234, source: 'custom' });
    expect(harness.onManagedProjectMetadataChanged).toHaveBeenCalledTimes(2);
    expect(harness.onManagedProjectMetadataChanged).toHaveBeenLastCalledWith(project.id);
    const clearedProject = await managedProject.persistIconImage(null);
    expect(clearedProject.iconImage).toBeNull();
    expect(harness.onManagedProjectMetadataChanged).toHaveBeenCalledTimes(3);

    const forbiddenResponse = makeResponse();
    await handlers.get('PUT /api/admin/projects/:projectId')({
      body: { label: 'Forbidden' },
      params: { projectId: project.id },
      principal: {
        ...principal,
        role: 'developer',
        policy: {
          ...principal.policy,
          settingsPages: [],
          settingsPermissions: { users: { read: false, edit: false } },
          manageUsers: false,
        },
      },
    }, forbiddenResponse);
    expect(forbiddenResponse.statusCode).toBe(403);
    expect(harness.onManagedProjectMetadataChanged).toHaveBeenCalledTimes(3);
  });

  it('persists isolated per-agent defaults without lost updates and supports explicit reset', async () => {
    const harness = await createHarness({
      userPolicies: [{
        user_id: USER_IDS.developer,
        settings_overrides: { themeId: 'personal-theme' },
        settings_permission_overrides: { agents: { read: true, edit: true } },
        capabilities: { manageGlobalSettings: true },
      }, {
        user_id: USER_IDS.admin,
        settings_overrides: { agentModelSelections: { Orchestrator: { providerId: 'openai', modelId: 'admin-model' } } },
      }],
    });
    const login = await passwordLogin(harness, { role: 'developer' });
    const handlers = registerAdminRoutes(harness, {
      readSettingsFromDiskMigrated: async () => ({
        defaultAgent: 'Orchestrator',
        defaultPlanMode: true,
        helperModelSelection: { providerID: 'opencode', modelID: 'deepseek-v4.1-flash', revision: 'host' },
        themeId: 'host-theme',
      }),
      listConfigAgents: () => [{
        name: 'Orchestrator',
        model: { providerID: 'openai', modelID: 'gpt-5.6-sol' },
        variant: 'medium',
        modelRefs: ['openai/gpt-5.6-sol'],
      }, {
        name: 'Builder',
        model: { providerID: 'openai', modelID: 'gpt-5.6-terra' },
        variant: 'high',
        modelRefs: ['openai/gpt-5.6-terra'],
      }, {
        name: 'Council',
        model: { providerID: 'openai', modelID: 'gpt-5.6-sol' },
        modelRefs: ['openai/gpt-5.6-sol', 'anthropic/claude-sonnet-4-6'],
      }],
    });
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
    const put = handlers.get('PUT /api/config/settings/agent-defaults/:agentName');

    const orchestratorResponse = makeResponse();
    const builderResponse = makeResponse();
    await Promise.all([
      put({
        body: { providerId: 'openai', modelId: 'gpt-5.6-sol', variant: 'xhigh' },
        params: { agentName: 'orchestrator' },
        principal,
      }, orchestratorResponse),
      put({
        body: { providerId: 'anthropic', modelId: 'claude-sonnet-4-6', variant: 'high' },
        params: { agentName: 'Builder' },
        principal,
      }, builderResponse),
    ]);

    expect(orchestratorResponse.statusCode).toBe(200);
    expect(builderResponse.statusCode).toBe(200);
    expect(harness.getUserPolicy(USER_IDS.developer).settings_overrides).toEqual({
      themeId: 'personal-theme',
      agentModelSelections: {
        Orchestrator: { providerId: 'openai', modelId: 'gpt-5.6-sol', variant: 'xhigh' },
        Builder: { providerId: 'anthropic', modelId: 'claude-sonnet-4-6', variant: 'high' },
      },
    });
    expect(harness.getUserPolicy(USER_IDS.admin).settings_overrides.agentModelSelections.Orchestrator.modelId)
      .toBe('admin-model');

    const refreshed = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie, path: '/api/config/settings' }));
    expect(refreshed.settingsOverrides.agentModelSelections.Builder.modelId).toBe('claude-sonnet-4-6');
    const settingsResponse = makeResponse();
    await handlers.get('GET /api/config/settings')({ principal: refreshed }, settingsResponse, vi.fn());
    expect(settingsResponse.payload.multiUser.settingsOverrideKeys).toEqual(['agentModelSelections', 'themeId']);

    const malformedResponse = makeResponse();
    await put({
      body: { providerId: 'openai', modelId: 'gpt-5.6-sol', variant: 'medium', secret: 'nope' },
      params: { agentName: 'Orchestrator' },
      principal: refreshed,
    }, malformedResponse);
    expect(malformedResponse.statusCode).toBe(400);

    const councilResponse = makeResponse();
    await put({
      body: { providerId: 'openai', modelId: 'gpt-5.6-sol', variant: 'medium' },
      params: { agentName: 'Council' },
      principal: refreshed,
    }, councilResponse);
    expect(councilResponse.statusCode).toBe(409);
    expect(councilResponse.payload.code).toBe('AGENT_DEFAULT_HOST_MANAGED');

    const resetResponse = makeResponse();
    await handlers.get('DELETE /api/config/settings/agent-defaults/:agentName')({
      params: { agentName: 'ORCHESTRATOR' },
      principal: refreshed,
    }, resetResponse);
    expect(resetResponse.statusCode).toBe(200);
    expect(harness.getUserPolicy(USER_IDS.developer).settings_overrides.agentModelSelections)
      .toEqual({ Builder: { providerId: 'anthropic', modelId: 'claude-sonnet-4-6', variant: 'high' } });

    const genericSettingsResponse = makeResponse();
    await handlers.get('PUT /api/config/settings')({
      body: { defaultAgent: 'Builder', defaultPlanMode: false },
      principal: refreshed,
    }, genericSettingsResponse, vi.fn());
    expect(genericSettingsResponse.statusCode).toBe(200);
    const resetFieldResponse = makeResponse();
    await handlers.get('DELETE /api/config/settings/overrides/:field')({
      params: { field: 'defaultAgent' },
      principal: refreshed,
    }, resetFieldResponse);
    expect(resetFieldResponse.payload.defaultAgent).toBe('Orchestrator');
    expect(resetFieldResponse.payload.multiUser.settingsOverrideKeys).not.toContain('defaultAgent');

    const helperModelSelection = { providerID: 'anthropic', modelID: 'personal-helper', revision: 'personal-revision' };
    const helperResponse = makeResponse();
    await handlers.get('PUT /api/config/settings')({ body: { helperModelSelection }, principal: refreshed }, helperResponse, vi.fn());
    expect(helperResponse.statusCode).toBe(200);
    expect(harness.getUserPolicy(USER_IDS.developer).settings_overrides.helperModelSelection).toEqual(helperModelSelection);
    expect(helperResponse.payload.helperModelSelection).toEqual(helperModelSelection);
    expect(helperResponse.payload.multiUser.settingsOverrideKeys).toContain('helperModelSelection');
    const resetHelperResponse = makeResponse();
    await handlers.get('DELETE /api/config/settings/overrides/:field')({ params: { field: 'helperModelSelection' }, principal: refreshed }, resetHelperResponse);
    expect(resetHelperResponse.statusCode).toBe(200);
    expect(resetHelperResponse.payload.helperModelSelection).toEqual({ providerID: 'opencode', modelID: 'deepseek-v4.1-flash', revision: 'host' });
    expect(resetHelperResponse.payload.multiUser.settingsOverrideKeys).not.toContain('helperModelSelection');
    expect(harness.getUserPolicy(USER_IDS.developer).settings_overrides.agentModelSelections.Builder.modelId).toBe('claude-sonnet-4-6');

    const missingHostSettingsResponse = makeResponse();
    await put({
      body: { providerId: 'openai', modelId: 'gpt-5.6-sol', variant: 'medium' },
      params: { agentName: 'Orchestrator' },
      principal: {
        ...refreshed,
        policy: { ...refreshed.policy, manageGlobalSettings: false },
      },
    }, missingHostSettingsResponse);
    expect(missingHostSettingsResponse.statusCode).toBe(403);

    const audit = harness.auditEvents.find((event) => event.action === 'settings.agent_default_updated');
    expect(audit?.metadata).toEqual({
      agentName: expect.any(String),
      fields: expect.any(Array),
      changedBy: 'user',
    });
    expect(JSON.stringify(audit?.metadata)).not.toContain('gpt-5.6-sol');
    expect(JSON.stringify(audit?.metadata)).not.toContain('claude-sonnet-4-6');
  });

  it('forces managed developers onto personal agent defaults instead of host overrides', async () => {
    const harness = await createHarness({
      userPolicies: [{
        user_id: USER_IDS.developer,
        settings_permission_overrides: { agents: { read: true, edit: true } },
        capabilities: { manageGlobalSettings: true },
      }],
    });
    const login = await passwordLogin(harness, { role: 'developer' });
    const request = makeRequest({
      cookie: login.cookie,
      method: 'PUT',
      path: '/config/agents/Builder/override',
      csrf: true,
      body: { model: 'openai/gpt-5.6-terra', variant: 'high' },
    });
    const response = makeResponse();
    const next = vi.fn();

    await harness.runtime.authController.requireAuth(request, response, next);

    expect(response.statusCode).toBe(403);
    expect(response.payload.code).toBe('PERSONAL_AGENT_DEFAULT_REQUIRED');
    expect(next).not.toHaveBeenCalled();
  });

  it('persists Notifications fields without requiring Sessions edit access', async () => {
    const harness = await createHarness({
      userPolicies: [{
        user_id: USER_IDS.developer,
        settings_permission_overrides: {
          notifications: { read: true, edit: true },
          sessions: { read: true, edit: false },
        },
      }],
    });
    const login = await passwordLogin(harness, { role: 'developer' });
    const handlers = registerAdminRoutes(harness, {
      readSettingsFromDiskMigrated: async () => ({ nativeNotificationsEnabled: false }),
    });
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
    const response = makeResponse();

    await handlers.get('PUT /api/config/settings')({
      body: { nativeNotificationsEnabled: true },
      principal,
    }, response, vi.fn());

    expect(response.statusCode).toBe(200);
    expect(response.payload.nativeNotificationsEnabled).toBe(true);
    expect(harness.getUserPolicy(USER_IDS.developer).settings_overrides.nativeNotificationsEnabled).toBe(true);

    const deniedResponse = makeResponse();
    await handlers.get('PUT /api/config/settings')({
      body: { nativeNotificationsEnabled: false },
      principal: {
        ...principal,
        policy: {
          ...principal.policy,
          settingsPermissions: {
            ...principal.policy.settingsPermissions,
            notifications: { read: true, edit: false },
          },
        },
      },
    }, deniedResponse, vi.fn());
    expect(deniedResponse.statusCode).toBe(403);
    expect(deniedResponse.payload.fields).toEqual(['nativeNotificationsEnabled']);
  });

  it('never returns managed tunnel tokens from the settings route, while an editor can still set them', async () => {
    const hostToken = 'fake-host-tunnel-token';
    const presetToken = 'fake-preset-tunnel-token';
    const hostSettings = {
      tunnelMode: 'managed-remote',
      managedRemoteTunnelToken: hostToken,
      managedRemoteTunnelPresets: [{ id: 'production', name: 'Production', hostname: 'tunnel.example.test' }],
      managedRemoteTunnelPresetTokens: { production: presetToken },
    };
    const readAs = async (role, tunnel) => {
      const harness = await createHarness({
        signedInRole: role,
        userPolicies: tunnel
          ? [{ user_id: USER_IDS[role], settings_permission_overrides: { tunnel } }]
          : [],
      });
      const login = await passwordLogin(harness, { role });
      const handlers = registerAdminRoutes(harness, { readSettingsFromDiskMigrated: async () => hostSettings });
      const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
      const response = makeResponse();
      await handlers.get('GET /api/config/settings')({ principal }, response, vi.fn());
      expect(response.statusCode).toBe(200);
      return { harness, handlers, principal, payload: response.payload };
    };

    const reader = await readAs('developer', { read: true, edit: false });
    const editor = await readAs('developer', { read: true, edit: true });
    const admin = await readAs('admin');
    expect(admin.principal.role).toBe('admin');
    for (const { payload } of [reader, editor, admin]) {
      expect(JSON.stringify(payload)).not.toContain(hostToken);
      expect(JSON.stringify(payload)).not.toContain(presetToken);
      expect(payload).not.toHaveProperty('managedRemoteTunnelToken');
      expect(payload).not.toHaveProperty('managedRemoteTunnelPresetTokens');
      expect(payload.hasManagedRemoteTunnelToken).toBe(true);
      expect(payload.managedRemoteTunnelPresets).toEqual(hostSettings.managedRemoteTunnelPresets);
    }
    const hidden = await readAs('developer');
    expect(hidden.payload).not.toHaveProperty('hasManagedRemoteTunnelToken');

    const changes = {
      managedRemoteTunnelToken: 'fake-new-tunnel-token',
      managedRemoteTunnelPresetTokens: { production: 'fake-new-preset-token' },
    };
    const saved = makeResponse();
    await editor.handlers.get('PUT /api/config/settings')({ body: changes, principal: editor.principal }, saved, vi.fn());
    expect(saved.statusCode).toBe(200);
    expect(JSON.stringify(saved.payload)).not.toContain('fake-new-');
    expect(editor.harness.getUserPolicy(USER_IDS.developer).settings_overrides).toMatchObject(changes);

    const denied = makeResponse();
    await reader.handlers.get('PUT /api/config/settings')({
      body: { managedRemoteTunnelToken: hostToken }, principal: reader.principal,
    }, denied, vi.fn());
    expect(denied.statusCode).toBe(403);
    expect(denied.payload.fields).toEqual(['managedRemoteTunnelToken']);
  });

  it('keeps a token the user changes while an administrator saves their policy', async () => {
    const tunnel = { read: true, edit: true };
    const harness = await createHarness({
      signedInRole: 'admin',
      userPolicies: [{
        user_id: USER_IDS.developer, settings_permission_overrides: { tunnel },
        settings_overrides: { managedRemoteTunnelToken: 'fake-old-token' },
      }],
    });
    const handlers = registerAdminRoutes(harness, { readSettingsFromDiskMigrated: async () => ({}) });
    const principal = (role) => ({
      id: USER_IDS[role], scope: 'managed', role, assignments: [],
      policy: normalizeRolePolicy(role, null, { settings_permission_overrides: { tunnel } }),
    });
    const answer = harness.fetchImpl.getMockImplementation();
    const adminWrite = deferred();
    const adminWriteReached = deferred();
    let writes = 0;
    harness.fetchImpl.mockImplementation(async (url, options) => {
      if (String(url).includes('/rest/v1/user_policies') && options?.method === 'POST' && (writes += 1) === 1) {
        adminWriteReached.resolve();
        await adminWrite.promise;
      }
      return answer(url, options);
    });

    const adminResponse = makeResponse();
    const adminSave = handlers.get('PUT /api/admin/users/:userId/policy')({
      principal: principal('admin'), params: { userId: USER_IDS.developer },
      body: { settingsPermissionOverrides: { tunnel }, settingsOverrides: { themeId: 'admin-theme' } },
    }, adminResponse, vi.fn());
    await adminWriteReached.promise;
    const userResponse = makeResponse();
    const userSave = handlers.get('PUT /api/config/settings')({
      principal: principal('developer'), body: { managedRemoteTunnelToken: 'fake-new-token' },
    }, userResponse, vi.fn());
    await new Promise((resolve) => { setTimeout(resolve, 20); });
    adminWrite.resolve();
    await Promise.all([adminSave, userSave]);

    expect([adminResponse.statusCode, userResponse.statusCode]).toEqual([200, 200]);
    expect(harness.getUserPolicy(USER_IDS.developer).settings_overrides)
      .toEqual({ themeId: 'admin-theme', managedRemoteTunnelToken: 'fake-new-token' });
  });

  it('returns MCP environment and header names without values to managed users who are not administrators', async () => {
    const servers = [{
      name: 'local-db', type: 'local', command: ['db-mcp'], enabled: true, scope: 'user',
      environment: { DB_HOST: 'fake-host', PLAIN: 'fake-plain' },
    }, {
      name: 'remote-api', type: 'remote', url: 'https://mcp.example.test/mcp', enabled: true, scope: 'user',
      headers: { 'X-Custom': 'fake-header' },
      oauth: { clientId: 'client-id', clientSecret: 'fake-client-secret', scope: 'read', redirectUri: 'https://app.example.test/cb' },
    }];
    const harness = await createHarness();
    const app = express();
    app.use(express.json());
    let principal;
    app.use((req, _res, next) => { req.principal = principal; next(); });
    const routed = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete', 'use'].map((method) => [
      method, (...args) => app[method](...args),
    ]));
    harness.runtime.registerRoutes(routed, {});
    const updateMcpConfig = vi.fn();
    registerConfigEntityRoutes(app, {
      resolveOptionalProjectDirectory: async () => ({ directory: null }),
      listMcpConfigs: () => structuredClone(servers),
      getMcpConfig: (name) => structuredClone(servers.find((server) => server.name === name)),
      updateMcpConfig,
    });
    const managed = (role, mcp) => ({
      id: USER_IDS[role] ?? USER_IDS.developer, scope: 'managed', role, settingsOverrides: {},
      policy: normalizeRolePolicy(role, null, mcp ? { settings_permission_overrides: { mcp } } : null),
    });

    for (const reader of [
      managed('developer', { read: true, edit: false }),
      managed('developer', { read: true, edit: true }),
      managed('senior_developer'),
    ]) {
      principal = reader;
      const list = await request(app).get('/api/config/mcp').expect(200);
      const one = await request(app).get('/api/config/mcp/remote-api').expect(200);
      expect(list.text + one.text).not.toContain('fake-');
      expect(list.body[0]).toMatchObject({
        name: 'local-db', command: ['db-mcp'], enabled: true, environment: { DB_HOST: '', PLAIN: '' },
      });
      expect(one.body).toMatchObject({
        name: 'remote-api', url: 'https://mcp.example.test/mcp', headers: { 'X-Custom': '' },
        oauth: { clientId: 'client-id', scope: 'read', redirectUri: 'https://app.example.test/cb' },
      });
    }

    // An editor who is not an administrator can switch a server for their own account, nothing else.
    principal = managed('developer', { read: true, edit: true });
    await request(app).patch('/api/config/mcp/local-db').send({ enabled: false }).expect(200);
    expect(harness.getUserPolicy(USER_IDS.developer).settings_overrides.mcpServerEnabledOverrides).toEqual({ 'local-db': false });
    await request(app).patch('/api/config/mcp/local-db').send({ enabled: true, environment: { DB_HOST: '' } }).expect(403);
    expect(updateMcpConfig).not.toHaveBeenCalled();

    // Administrators and the local owner edit these maps whole, so they still get the values.
    for (const owner of [managed('admin'), { id: 'local', role: 'admin', scope: 'local-admin' }]) {
      principal = owner;
      expect((await request(app).get('/api/config/mcp').expect(200)).body).toEqual(servers);
      expect((await request(app).get('/api/config/mcp/remote-api').expect(200)).body).toEqual(servers[1]);
    }
  });

  it('never returns a user\'s stored tunnel tokens from the user policy routes, and keeps them when the policy is saved back', async () => {
    const stored = {
      themeId: 'personal-theme',
      managedRemoteTunnelToken: 'fake-user-tunnel-token',
      managedRemoteTunnelPresetTokens: { production: 'fake-user-preset-token' },
    };
    const start = async (role) => {
      const harness = await createHarness({
        userPolicies: [{ user_id: USER_IDS.developer, settings_overrides: structuredClone(stored) }],
      });
      // PostgREST answers this upsert with the stored row.
      const answer = harness.fetchImpl.getMockImplementation();
      harness.fetchImpl.mockImplementation(async (url, options) => {
        const response = await answer(url, options);
        return String(url).includes('/rest/v1/user_policies') && options?.method === 'POST'
          ? jsonResponse([harness.getUserPolicy(USER_IDS.developer)]) : response;
      });
      const handlers = registerAdminRoutes(harness);
      const principal = { id: USER_IDS.admin, scope: 'managed', role, policy: normalizeRolePolicy(role, null, null) };
      const call = async (method, body) => {
        const response = makeResponse();
        await handlers.get(`${method} /api/admin/users/:userId/policy`)({
          principal, params: { userId: USER_IDS.developer }, body,
        }, response, vi.fn());
        return response;
      };
      return { call, overrides: () => harness.getUserPolicy(USER_IDS.developer).settings_overrides };
    };
    const redacted = {
      themeId: 'personal-theme',
      hasManagedRemoteTunnelToken: true,
      hasManagedRemoteTunnelPresetTokens: true,
    };

    const senior = await start('senior_developer');
    const reviewed = await senior.call('GET');
    expect(reviewed.statusCode).toBe(200);
    expect(reviewed.payload.policy.settings_overrides).toEqual(redacted);
    expect(JSON.stringify(reviewed.payload)).not.toContain('fake-user-');

    const { call, overrides } = await start('admin');
    const read = await call('GET');
    expect(read.payload.policy.settings_overrides).toEqual(redacted);

    // The user page saves the whole object it read.
    const saved = await call('PUT', { settingsOverrides: read.payload.policy.settings_overrides });
    expect(saved.statusCode).toBe(200);
    expect(saved.payload.policy.settings_overrides).toEqual(redacted);
    expect(overrides()).toEqual(stored);

    const changed = await call('PUT', { settingsOverrides: { ...redacted, managedRemoteTunnelToken: 'fake-user-new-token' } });
    expect(JSON.stringify(changed.payload)).not.toContain('fake-user-');
    expect(overrides()).toEqual({ ...stored, managedRemoteTunnelToken: 'fake-user-new-token' });

    // Preset tokens merge by preset id, because the hidden ones cannot be sent back.
    const putPresets = (managedRemoteTunnelPresetTokens) => call('PUT', { settingsOverrides: { managedRemoteTunnelPresetTokens } });
    const added = await putPresets({ staging: 'fake-user-staging-token' });
    expect(JSON.stringify(added.payload)).not.toContain('fake-user-');
    expect(overrides().managedRemoteTunnelPresetTokens)
      .toEqual({ production: 'fake-user-preset-token', staging: 'fake-user-staging-token' });
    await putPresets({ production: null, staging: 'fake-user-staging-2' });
    expect(overrides().managedRemoteTunnelPresetTokens).toEqual({ staging: 'fake-user-staging-2' });
    await putPresets({ staging: null });
    expect(overrides()).toEqual({ managedRemoteTunnelToken: 'fake-user-new-token' });
    await putPresets({ production: 'fake-user-preset-token' });

    const cleared = await call('PUT', {
      settingsOverrides: { managedRemoteTunnelToken: null, managedRemoteTunnelPresetTokens: null },
    });
    expect(cleared.payload.policy.settings_overrides).toEqual({});
    expect(overrides()).toEqual({});
  });

  it('returns and heals total notification templates for sparse managed overrides', async () => {
    const completion = { title: 'Personal completion', message: 'Done' };
    const harness = await createHarness({
      userPolicies: [{
        user_id: USER_IDS.developer,
        settings_overrides: { notificationTemplates: { completion } },
      }],
    });
    const login = await passwordLogin(harness, { role: 'developer' });
    const handlers = registerAdminRoutes(harness, {
      readSettingsFromDiskMigrated: async () => ({
        nativeNotificationsEnabled: false,
        notificationTemplates: {
          error: { title: 'Host error', message: 'Failed' },
        },
      }),
    });
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
    const readResponse = makeResponse();

    await handlers.get('GET /api/config/settings')({ principal }, readResponse, vi.fn());
    expect(readResponse.payload.notificationTemplates.completion).toEqual(completion);
    expect(readResponse.payload.notificationTemplates.error).toEqual({ title: 'Host error', message: 'Failed' });
    expect(Object.keys(readResponse.payload.notificationTemplates)).toHaveLength(6);

    const writeResponse = makeResponse();
    await handlers.get('PUT /api/config/settings')({
      body: { nativeNotificationsEnabled: true },
      principal,
    }, writeResponse, vi.fn());
    expect(Object.keys(harness.getUserPolicy(USER_IDS.developer).settings_overrides.notificationTemplates))
      .toHaveLength(6);
  });

  it('resolves managed child execution from root ownership without affecting administrators or Council', async () => {
    const repositoryPath = await createGitRepo();
    const projectId = '73333333-3333-4333-8333-333333333333';
    const secondDeveloperId = '33333333-3333-4333-8333-333333333333';
    const harness = await createHarness({
      profiles: [
        fixtureProfile('developer'),
        fixtureProfile('admin'),
        fixtureProfile('developer', {
          id: secondDeveloperId,
          email: 'second-developer@example.test',
          display_name: 'Second Developer',
          account_kind: 'human',
        }),
      ],
      projects: [{
        id: projectId,
        label: 'Managed project',
        repository_path: repositoryPath,
        remote_url: null,
        default_branch: 'main',
        status: 'active',
      }],
      accessRows: [
        { user_id: USER_IDS.developer, project_id: projectId, is_default: true, github_account_id: null },
        { user_id: USER_IDS.admin, project_id: projectId, is_default: true, github_account_id: null },
        { user_id: secondDeveloperId, project_id: projectId, is_default: true, github_account_id: null },
      ],
      branchRows: [
        { user_id: USER_IDS.developer, project_id: projectId, branch_name: 'developer', workspace_path: repositoryPath, is_default: true },
        { user_id: USER_IDS.admin, project_id: projectId, branch_name: 'main', workspace_path: repositoryPath, is_default: true },
        { user_id: secondDeveloperId, project_id: projectId, branch_name: 'second', workspace_path: repositoryPath, is_default: true },
      ],
      ownershipRows: [
        {
          session_id: 'ses_developer_root',
          user_id: USER_IDS.developer,
          project_id: projectId,
          branch_name: 'developer',
          public_directory: repositoryPath,
          archived_at: null,
        },
        {
          session_id: 'ses_admin_root',
          user_id: USER_IDS.admin,
          project_id: projectId,
          branch_name: 'main',
          public_directory: repositoryPath,
          archived_at: null,
        },
        {
          session_id: 'ses_second_developer_root',
          user_id: secondDeveloperId,
          project_id: projectId,
          branch_name: 'second',
          public_directory: repositoryPath,
          archived_at: null,
        },
      ],
      userPolicies: [{
        user_id: USER_IDS.developer,
        settings_overrides: {
          agentModelSelections: {
            ORCHESTRATOR: { providerId: 'anthropic', modelId: 'claude-sonnet-4-6', variant: 'high' },
            Council: { providerId: 'anthropic', modelId: 'must-not-run' },
          },
        },
      }, {
        user_id: USER_IDS.admin,
        settings_overrides: {
          agentModelSelections: {
            Orchestrator: { providerId: 'anthropic', modelId: 'admin-must-not-run' },
          },
        },
      }],
    });
    const agents = [{
      name: 'Orchestrator',
      model: { providerID: 'openai', modelID: 'gpt-5.6-sol' },
      variant: 'medium',
      modelRefs: ['openai/gpt-5.6-sol'],
    }, {
      name: 'Council',
      model: { providerID: 'openai', modelID: 'gpt-5.6-sol' },
      variant: 'medium',
      modelRefs: ['openai/gpt-5.6-sol', 'anthropic/claude-sonnet-4-6'],
    }];
    registerAdminRoutes(harness, { listConfigAgents: () => agents });

    await expect(harness.runtime.resolveSessionAgentExecution({
      rootSessionId: 'ses_developer_root',
      directory: repositoryPath,
      agent: 'orchestrator',
    })).resolves.toMatchObject({
      providerId: 'anthropic',
      modelId: 'claude-sonnet-4-6',
      variant: 'high',
      source: 'personal',
    });
    await expect(harness.runtime.resolveSessionAgentExecution({
      rootSessionId: 'ses_admin_root',
      directory: repositoryPath,
      agent: 'Orchestrator',
    })).resolves.toMatchObject({
      providerId: 'openai',
      modelId: 'gpt-5.6-sol',
      source: 'inherited',
    });
    await expect(harness.runtime.resolveSessionAgentExecution({
      rootSessionId: 'ses_second_developer_root',
      directory: repositoryPath,
      agent: 'Orchestrator',
    })).resolves.toMatchObject({
      providerId: 'openai',
      modelId: 'gpt-5.6-sol',
      source: 'inherited',
    });
    await expect(harness.runtime.resolveSessionAgentExecution({
      rootSessionId: 'ses_developer_root',
      directory: repositoryPath,
      agent: 'Council',
    })).resolves.toMatchObject({
      providerId: 'openai',
      modelId: 'gpt-5.6-sol',
      source: 'host-managed',
    });
    await expect(harness.runtime.resolveSessionAgentExecution({
      rootSessionId: 'ses_missing',
      directory: repositoryPath,
      agent: 'Orchestrator',
    })).rejects.toMatchObject({ code: 'managed_orchestration_owner_unavailable', statusCode: 503 });
    await expect(harness.runtime.resolveSessionAgentExecution({
      rootSessionId: 'ses_developer_root',
      directory: repositoryPath,
      agent: 'Unknown agent',
      fallbackExecution: { providerId: 'openai', modelId: 'must-not-run' },
    })).rejects.toMatchObject({ code: 'managed_agent_model_unavailable', statusCode: 409 });

    // Parallel sub-agent dispatches for one owner share one principal load,
    // and a transient Supabase failure serves the last good principal.
    const profileReads = () => harness.fetchImpl.mock.calls.filter(([input]) => String(input).includes('/rest/v1/user_profiles')).length;
    const before = profileReads();
    const dispatch = () => harness.runtime.resolveSessionAgentExecution({
      rootSessionId: 'ses_developer_root', directory: repositoryPath, agent: 'orchestrator' });
    await expect(Promise.all(Array.from({ length: 8 }, dispatch))).resolves.toHaveLength(8);
    expect(profileReads() - before).toBeLessThanOrEqual(1);
    vi.useFakeTimers({ now: Date.now() + 31_000, toFake: ['Date'] });
    const realFetch = harness.fetchImpl.getMockImplementation();
    try {
      // The cached principal has expired; its reload fails transiently.
      const failedBefore = profileReads();
      harness.fetchImpl.mockImplementation(async (input, init) => {
        if (String(input).includes('/rest/v1/user_profiles')) throw new TypeError('fetch failed');
        return realFetch(input, init);
      });
      await expect(dispatch()).resolves.toMatchObject({ modelId: 'claude-sonnet-4-6', source: 'personal' });
      expect(profileReads()).toBeGreaterThan(failedBefore);
      // Past the 5-minute grace, the outage is reported instead.
      vi.setSystemTime(Date.now() + 5 * 60_000 + 1_000);
      await expect(dispatch()).rejects.toBeDefined();
    } finally { harness.fetchImpl.mockImplementation(realFetch); vi.useRealTimers(); }
  });

  it('resolves session owner keys and host backup executions without throwing on mismatches', async () => {
    const repositoryPath = await createGitRepo();
    const projectId = '74444444-4444-4444-8444-444444444444';
    const harness = await createHarness({
      profiles: [fixtureProfile('developer'), fixtureProfile('admin')],
      projects: [{
        id: projectId,
        label: 'Backup project',
        repository_path: repositoryPath,
        remote_url: null,
        default_branch: 'main',
        status: 'active',
      }],
      accessRows: [
        { user_id: USER_IDS.developer, project_id: projectId, is_default: true, github_account_id: null },
        { user_id: USER_IDS.admin, project_id: projectId, is_default: true, github_account_id: null },
      ],
      branchRows: [
        { user_id: USER_IDS.developer, project_id: projectId, branch_name: 'developer', workspace_path: repositoryPath, is_default: true },
        { user_id: USER_IDS.admin, project_id: projectId, branch_name: 'main', workspace_path: repositoryPath, is_default: true },
      ],
      ownershipRows: [
        {
          session_id: 'ses_developer_root',
          user_id: USER_IDS.developer,
          project_id: projectId,
          branch_name: 'developer',
          public_directory: repositoryPath,
          archived_at: null,
        },
        {
          session_id: 'ses_archived_root',
          user_id: USER_IDS.developer,
          project_id: projectId,
          branch_name: 'developer',
          public_directory: repositoryPath,
          archived_at: '2026-09-01T00:00:00.000Z',
        },
      ],
      userPolicies: [{
        user_id: USER_IDS.developer,
        settings_overrides: {
          agentModelSelections: {
            Orchestrator: { providerId: 'anthropic', modelId: 'personal-must-not-apply' },
          },
        },
      }],
    });
    const agents = [{
      name: 'Orchestrator',
      model: { providerID: 'openai', modelID: 'gpt-5.6-sol' },
      variant: 'medium',
      modelRefs: ['openai/gpt-5.6-sol'],
      backupModel: { providerID: 'anthropic', modelID: 'claude-sonnet-4-6', variant: 'high' },
    }, {
      name: 'Council',
      model: { providerID: 'openai', modelID: 'gpt-5.6-sol' },
      variant: 'medium',
      modelRefs: ['openai/gpt-5.6-sol', 'anthropic/claude-sonnet-4-6'],
      backupModel: null,
    }];
    registerAdminRoutes(harness, { listConfigAgents: () => agents });

    await expect(harness.runtime.resolveSessionOwnerKey({ rootSessionId: 'ses_developer_root' }))
      .resolves.toBe(`user:${USER_IDS.developer}`);
    await expect(harness.runtime.resolveSessionOwnerKey({ rootSessionId: 'ses_archived_root' })).resolves.toBeNull();
    await expect(harness.runtime.resolveSessionOwnerKey({ rootSessionId: 'ses_missing' })).resolves.toBeNull();
    await expect(harness.runtime.resolveSessionOwnerKey({ rootSessionId: '' })).resolves.toBeNull();
    await expect(harness.runtime.resolveSessionOwnerKey()).resolves.toBeNull();

    await expect(harness.runtime.resolveSessionAgentBackupExecution({
      rootSessionId: 'ses_developer_root',
      directory: repositoryPath,
      agent: 'orchestrator',
    })).resolves.toEqual({ providerId: 'anthropic', modelId: 'claude-sonnet-4-6', variant: 'high' });
    await expect(harness.runtime.resolveSessionAgentBackupExecution({
      rootSessionId: 'ses_developer_root',
      agent: 'Orchestrator',
    })).resolves.toEqual({ providerId: 'anthropic', modelId: 'claude-sonnet-4-6', variant: 'high' });
    await expect(harness.runtime.resolveSessionAgentBackupExecution({
      rootSessionId: 'ses_developer_root',
      directory: repositoryPath,
      agent: 'Council',
    })).resolves.toBeNull();
    await expect(harness.runtime.resolveSessionAgentBackupExecution({
      rootSessionId: 'ses_developer_root',
      directory: repositoryPath,
      agent: 'Unknown agent',
    })).resolves.toBeNull();
    await expect(harness.runtime.resolveSessionAgentBackupExecution({
      rootSessionId: 'ses_developer_root',
      directory: path.join(os.tmpdir(), 'devryan-unassigned-backup-directory'),
      agent: 'orchestrator',
    })).resolves.toBeNull();
    await expect(harness.runtime.resolveSessionAgentBackupExecution({
      rootSessionId: 'ses_archived_root',
      directory: repositoryPath,
      agent: 'orchestrator',
    })).resolves.toBeNull();
    await expect(harness.runtime.resolveSessionAgentBackupExecution({
      rootSessionId: 'ses_missing',
      directory: repositoryPath,
      agent: 'orchestrator',
    })).resolves.toBeNull();
    await expect(harness.runtime.resolveSessionAgentBackupExecution({
      rootSessionId: '',
      agent: 'orchestrator',
    })).resolves.toBeNull();
  });

  it('classifies scheduled-task access from authoritative owner and branch state', async () => {
    const repositoryPath = await createGitRepo();
    const project = {
      id: '77777777-7777-4777-8777-777777777777',
      label: 'Scheduled access',
      repository_path: repositoryPath,
      default_branch: 'main',
      status: 'active',
    };
    const active = await createHarness({
      projects: [project],
      accessRows: [{ user_id: USER_IDS.developer, project_id: project.id, is_default: true }],
      branchRows: [{
        user_id: USER_IDS.developer,
        project_id: project.id,
        branch_name: 'main',
        workspace_path: repositoryPath,
        is_default: true,
      }],
    });
    await expect(active.runtime.resolveScheduledTaskAccess({
      ownerUserId: USER_IDS.developer,
      projectId: project.id,
      branchName: 'main',
    })).resolves.toEqual({ state: 'runnable' });
    await expect(active.runtime.resolveScheduledTaskAccess({
      ownerUserId: USER_IDS.developer,
      projectId: 'path_local_alias',
      branchName: 'main',
    })).resolves.toEqual({ state: 'revoked' });

    const suspended = await createHarness({
      profiles: [fixtureProfile('developer', { status: 'suspended' }), fixtureProfile('admin')],
      projects: [project],
      branchRows: [{
        user_id: USER_IDS.developer,
        project_id: project.id,
        branch_name: 'main',
        workspace_path: repositoryPath,
        is_default: true,
      }],
    });
    await expect(suspended.runtime.resolveScheduledTaskAccess({
      ownerUserId: USER_IDS.developer,
      projectId: project.id,
      branchName: 'main',
    })).resolves.toEqual({ state: 'dormant' });

    const revoked = await createHarness({ projects: [project] });
    await expect(revoked.runtime.resolveScheduledTaskAccess({
      ownerUserId: USER_IDS.developer,
      projectId: project.id,
      branchName: 'main',
    })).resolves.toEqual({ state: 'revoked' });
  });

  it('answers the authority of a scheduled task from the grants its owner has now', async () => {
    const repositoryPath = await createGitRepo();
    const project = {
      id: '33333333-3333-4333-8333-333333333333',
      label: 'Test Repo',
      repository_path: repositoryPath,
      remote_url: null,
      default_branch: 'main',
      status: 'active',
    };
    const harness = await createHarness({
      projects: [project],
      accessRows: [{ user_id: USER_IDS.developer, project_id: project.id, is_default: true, github_account_id: null }],
      branchRows: [{
        user_id: USER_IDS.developer,
        project_id: project.id,
        branch_name: 'main',
        workspace_path: repositoryPath,
        is_default: true,
      }],
      ownershipRows: [{
        session_id: 'ses_foreign',
        user_id: USER_IDS.admin,
        project_id: project.id,
        branch_name: 'main',
        public_directory: repositoryPath,
        archived_at: null,
      }],
    });
    const { runtime } = harness;
    const task = { ownerUserId: USER_IDS.developer, projectId: project.id, branchName: 'main' };
    await expect(runtime.resolveScheduledTaskAuthority(task)).resolves.toEqual({ directory: repositoryPath });
    // Not without an owner, not on another branch, not for an administrator without the assignment, not in another person's session.
    for (const other of [
      { ownerUserId: undefined }, { branchName: 'release' }, { branchName: undefined }, { projectId: 'path_local_alias' },
      { ownerUserId: USER_IDS.admin }, { sessionID: 'ses_foreign', directory: repositoryPath },
    ]) await expect(runtime.resolveScheduledTaskAuthority({ ...task, ...other })).resolves.toBeNull();
    harness.suspend('developer');
    await expect(runtime.resolveScheduledTaskAuthority(task)).resolves.toBeNull();
  });

  it('unregisters a managed project, drops grants, and hides it from the admin list', async () => {
    const repositoryPath = await createGitRepo();
    const project = {
      id: '33333333-3333-4333-8333-333333333333',
      label: 'Leftover Integrate',
      repository_path: repositoryPath,
      remote_url: null,
      default_branch: 'main',
      status: 'active',
    };
    const harness = await createHarness({
      signedInRole: 'admin',
      projects: [project],
      accessRows: [
        { user_id: USER_IDS.admin, project_id: project.id, is_default: true, github_account_id: null },
        { user_id: USER_IDS.developer, project_id: project.id, is_default: true, github_account_id: null },
      ],
      branchRows: [
        {
          user_id: USER_IDS.admin,
          project_id: project.id,
          branch_name: 'main',
          workspace_path: repositoryPath,
          is_default: true,
        },
        {
          user_id: USER_IDS.developer,
          project_id: project.id,
          branch_name: 'main',
          workspace_path: repositoryPath,
          is_default: true,
        },
      ],
      ownershipRows: [{
        session_id: 'session-leftover',
        user_id: USER_IDS.admin,
        project_id: project.id,
        branch_name: 'main',
        public_directory: repositoryPath,
        archived_at: null,
      }],
    });
    const login = await passwordLogin(harness, { role: 'admin' });
    const handlers = registerAdminRoutes(harness, {
      buildOpenCodeUrl: (pathname) => `http://opencode.test${pathname}`,
      getOpenCodeAuthHeaders: () => ({}),
    });
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));

    const unregisterResponse = makeResponse();
    await handlers.get('DELETE /api/admin/projects/:projectId')({
      params: { projectId: project.id },
      principal,
    }, unregisterResponse);
    expect(unregisterResponse.statusCode).toBe(200);
    expect(unregisterResponse.payload).toEqual({
      removed: true,
      archived: true,
      projectId: project.id,
      userCount: 2,
    });
    expect(harness.projectsById.get(project.id)?.status).toBe('archived');
    expect(harness.getAccessRows()).toEqual([]);
    expect(harness.getBranchRows()).toEqual([]);
    expect(harness.getOwnership('session-leftover')?.archived_at).toBeTruthy();
    expect(harness.onManagedProjectMetadataChanged).toHaveBeenCalledWith(project.id);
    expect(harness.onScheduledTaskAccessChanged).toHaveBeenCalledWith({
      projectID: project.id,
      ownerUserId: USER_IDS.admin,
      revoked: true,
    });
    expect(harness.onScheduledTaskAccessChanged).toHaveBeenCalledWith({
      projectID: project.id,
      ownerUserId: USER_IDS.developer,
      revoked: true,
    });
    await expect(waitForAudit(harness, 'project.unregistered', project.id)).resolves.toEqual(
      expect.objectContaining({ action: 'project.unregistered', project_id: project.id }),
    );

    const listResponse = makeResponse();
    await handlers.get('GET /api/admin/projects')({ principal }, listResponse);
    expect(listResponse.statusCode).toBe(200);
    expect(listResponse.payload.projects).toEqual([]);

    const sessionResponse = makeResponse();
    await handlers.get('POST /api/session')({
      ...makeRequest({
        body: { directory: repositoryPath },
        method: 'POST',
        path: '/api/session',
        csrf: true,
      }),
      originalUrl: '/api/session',
      principal: {
        scope: 'managed',
        id: USER_IDS.admin,
        role: 'admin',
        assignments: [],
      },
    }, sessionResponse, vi.fn());
    expect(sessionResponse.statusCode).not.toBe(200);
    expect([...harness.projectsById.values()].filter((entry) => entry.status === 'active')).toEqual([]);
  });

  it('rejects git-integrate temp directories and binds conflict sessions to the parent project', async () => {
    const repoRoot = await createGitRepo();
    const worktreePath = await createIntegrateWorktree(repoRoot);
    const project = {
      id: '44444444-4444-4444-8444-444444444444',
      label: 'Parent Repo',
      repository_path: repoRoot,
      remote_url: null,
      default_branch: 'main',
      status: 'active',
    };
    const harness = await createHarness({
      signedInRole: 'admin',
      projects: [project],
      accessRows: [{ user_id: USER_IDS.admin, project_id: project.id, is_default: true, github_account_id: null }],
      branchRows: [{
        user_id: USER_IDS.admin,
        project_id: project.id,
        branch_name: 'main',
        workspace_path: repoRoot,
        is_default: true,
      }],
    });
    const login = await passwordLogin(harness, { role: 'admin' });
    const handlers = registerAdminRoutes(harness, {
      buildOpenCodeUrl: (pathname) => `http://opencode.test${pathname}`,
      getOpenCodeAuthHeaders: () => ({}),
    });
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));

    const rejectResponse = makeResponse();
    await handlers.get('POST /api/admin/projects')({
      body: { repositoryPath: worktreePath, defaultBranch: 'main', label: 'Temp' },
      principal,
    }, rejectResponse);
    expect(rejectResponse.statusCode).toBe(400);
    expect(rejectResponse.payload.error).toMatch(/temp directories cannot be registered/i);

    const sessionResponse = makeResponse();
    await handlers.get('POST /api/session')({
      ...makeRequest({
        body: { directory: worktreePath },
        method: 'POST',
        path: '/api/session',
        csrf: true,
      }),
      originalUrl: '/api/session',
      principal: {
        scope: 'managed',
        id: USER_IDS.admin,
        role: 'admin',
        githubAccountId: null,
        assignments: [],
      },
    }, sessionResponse, vi.fn());
    expect(sessionResponse.statusCode).toBe(200);
    expect(harness.getOwnership(sessionResponse.payload.id)).toEqual(expect.objectContaining({
      user_id: USER_IDS.admin,
      project_id: project.id,
      public_directory: repoRoot,
    }));
    expect([...harness.projectsById.values()]).toHaveLength(1);
    expect(harness.projectsById.get(project.id)?.repository_path).toBe(repoRoot);
  });

  it('does not register a git-integrate temp directory when the parent repo is unregistered', async () => {
    const repoRoot = await createGitRepo();
    const worktreePath = await createIntegrateWorktree(repoRoot);
    const harness = await createHarness({ signedInRole: 'admin' });
    const handlers = registerAdminRoutes(harness, {
      buildOpenCodeUrl: (pathname) => `http://opencode.test${pathname}`,
      getOpenCodeAuthHeaders: () => ({}),
    });
    const sessionResponse = makeResponse();
    await handlers.get('POST /api/session')({
      ...makeRequest({
        body: { directory: worktreePath },
        method: 'POST',
        path: '/api/session',
        csrf: true,
      }),
      originalUrl: '/api/session',
      principal: {
        scope: 'managed',
        id: USER_IDS.admin,
        role: 'admin',
        githubAccountId: null,
        assignments: [],
      },
    }, sessionResponse, vi.fn());
    expect(sessionResponse.statusCode).not.toBe(200);
    expect(harness.projectsById.size).toBe(0);
    expect(harness.getOwnership(sessionResponse.payload?.id || 'created-session-1')).toBeNull();
  });

  it('restores an archived managed project when the same path is registered again', async () => {
    const repositoryPath = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-restore-project-'));
    temporaryDirectories.push(repositoryPath);
    const project = {
      id: '55555555-5555-4555-8555-555555555555',
      label: 'Old Label',
      repository_path: repositoryPath,
      remote_url: null,
      default_branch: 'main',
      status: 'archived',
    };
    const harness = await createHarness({
      signedInRole: 'admin',
      projects: [project],
    });
    const login = await passwordLogin(harness, { role: 'admin' });
    const handlers = registerAdminRoutes(harness);
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));

    const restoreResponse = makeResponse();
    await handlers.get('POST /api/admin/projects')({
      body: {
        repositoryPath,
        defaultBranch: 'develop',
        label: 'Restored',
        remoteUrl: 'https://github.com/example/restored.git',
      },
      principal,
    }, restoreResponse);
    expect(restoreResponse.statusCode).toBe(201);
    expect(restoreResponse.payload.restored).toBe(true);
    expect(restoreResponse.payload.project).toEqual(expect.objectContaining({
      id: project.id,
      label: 'Restored',
      status: 'active',
      default_branch: 'develop',
    }));

    const listResponse = makeResponse();
    await handlers.get('GET /api/admin/projects')({ principal }, listResponse);
    expect(listResponse.payload.projects).toEqual([
      expect.objectContaining({ id: project.id, status: 'active' }),
    ]);
  });

  it('hydrates durable ownership beyond the Supabase row cap before authorizing saved sessions', async () => {
    const ownershipRows = Array.from({ length: 1_205 }, (_, index) => ({
      session_id: `session-${String(index).padStart(4, '0')}`,
      user_id: USER_IDS.developer,
      project_id: 'project-history',
      branch_name: 'main',
      public_directory: '/project',
      archived_at: null,
    }));
    const harness = await createHarness({ ownershipRows });
    expect(harness.runtime.getControlPlaneStatus().state).toBe('ready');
    await expect(harness.runtime.resolveOwnedSessionPlanContext({
      id: USER_IDS.developer,
      scope: 'managed',
      assignments: [{
        projectId: 'project-history',
        branchName: 'main',
        repositoryPath: '/tmp/project-history',
      }],
    }, 'session-1204')).resolves.toEqual({
      directory: '/tmp/project-history',
      projectId: 'project-history',
      branchName: 'main',
    });
  });

  it('starts in a fail-closed degraded state and preserves the local ownership index during an outage', async () => {
    const timeoutSpy = vi.spyOn(AbortSignal, 'timeout');
    const ownership = {
      session_id: 'session-offline',
      user_id: USER_IDS.developer,
      project_id: 'project-offline',
      branch_name: 'main',
      public_directory: '/project',
      created_at: new Date().toISOString(),
      archived_at: null,
    };
    const harness = await createHarness({
      dependencyUnavailableAtStartup: true,
      localOwnershipRows: [ownership],
      ownershipRows: [ownership],
    });

    expect(timeoutSpy).toHaveBeenCalledWith(5_000);

    expect(harness.runtime.getControlPlaneStatus()).toMatchObject({
      state: 'degraded',
      lastErrorCode: 'ENOTFOUND',
      lastSuccessAt: null,
    });
    await expect(harness.runtime.resolveOwnedSessionPlanContext({
      id: USER_IDS.developer,
      scope: 'managed',
      assignments: [{
        projectId: ownership.project_id,
        branchName: ownership.branch_name,
        repositoryPath: '/tmp/project-offline',
      }],
    }, ownership.session_id)).resolves.toEqual({
      directory: '/tmp/project-offline',
      projectId: ownership.project_id,
      branchName: ownership.branch_name,
    });

    const remoteStatus = makeResponse();
    await harness.runtime.authController.handleSessionStatus(
      makeRequest({ loopback: false }),
      remoteStatus,
    );
    expect(remoteStatus.statusCode).toBe(503);
    expect(remoteStatus.payload).toMatchObject({
      authenticated: false,
      code: 'identity_unavailable',
    });

    harness.setDependencyUnavailable(false);
    await harness.runtime.retryControlPlaneSync();
    expect(harness.runtime.getControlPlaneStatus()).toMatchObject({
      state: 'ready',
      lastErrorCode: null,
    });
  });

  it('does not hide non-transient control-plane configuration failures at startup', async () => {
    await expect(createHarness({ dependencyFailureStatusAtStartup: 401 })).rejects.toMatchObject({
      name: 'SupabaseRequestError',
      status: 401,
    });
  });

  it('preserves a valid local session when token refresh has a transient outage', async () => {
    let now = Date.now();
    vi.spyOn(Date, 'now').mockImplementation(() => now);
    const harness = await createHarness({ tokenExpiresAt: Math.floor(now / 1000) - 1 });
    const login = await passwordLogin(harness);
    now += 6_000;
    harness.setRefreshUnavailable(true);

    const statusResponse = makeResponse();
    await harness.runtime.authController.handleSessionStatus(makeRequest({ cookie: login.cookie }), statusResponse);

    expect(statusResponse.statusCode).toBe(503);
    expect(statusResponse.payload).toMatchObject({ code: 'identity_unavailable', localResetAvailable: true });
    expect(statusResponse.getHeader('set-cookie')).toBeUndefined();
    const vault = await createSessionVault({ dataDirectory: harness.directory });
    const token = decodeURIComponent(login.cookie.slice('oc_app_session='.length));
    const tokenHash = crypto.createHash('sha256').update(token).digest('hex');
    expect(vault.findByTokenHash(tokenHash)).not.toBeNull();
  });

  it('uses remembered-administrator offline grace without discarding the session', async () => {
    let now = Date.now();
    vi.spyOn(Date, 'now').mockImplementation(() => now);
    const harness = await createHarness({ signedInRole: 'admin' });
    const login = await passwordLogin(harness, { role: 'admin', trustDevice: true });
    now += 6_000;
    harness.setAppSessionUnavailable(true);

    const statusResponse = makeResponse();
    await harness.runtime.authController.handleSessionStatus(makeRequest({ cookie: login.cookie }), statusResponse);

    expect(statusResponse.statusCode).toBe(200);
    expect(statusResponse.payload).toMatchObject({
      authenticated: true,
      offlineGrace: true,
      principal: { role: 'admin' },
    });
    expect(statusResponse.getHeader('set-cookie')).toBeUndefined();
  });

  it('returns a structured retryable error for management routes during offline grace and recovers', async () => {
    let now = Date.now();
    vi.spyOn(Date, 'now').mockImplementation(() => now);
    const harness = await createHarness({ signedInRole: 'admin' });
    const login = await passwordLogin(harness, { role: 'admin', trustDevice: true });
    now += 6_000;
    harness.setAppSessionUnavailable(true);

    for (const request of [
      makeRequest({ cookie: login.cookie, path: '/admin/users' }),
      makeRequest({ cookie: login.cookie, method: 'POST', path: '/admin/users', csrf: true }),
      makeRequest({ cookie: login.cookie, method: 'POST', path: '/credential/cred_1/activate', csrf: true }),
    ]) {
      const response = makeResponse();
      const next = vi.fn();
      await harness.runtime.authController.requireAuth(request, response, next);

      expect(next).not.toHaveBeenCalled();
      expect(response.statusCode).toBe(503);
      expect(response.payload).toEqual({
        error: 'Account and host management are unavailable during offline grace',
        code: 'offline_grace_restricted',
        retryable: true,
      });
    }

    harness.setAppSessionUnavailable(false);
    now += 6_000;
    const recoveredResponse = makeResponse();
    const recoveredNext = vi.fn(() => recoveredResponse.json({ ok: true }));
    await harness.runtime.authController.requireAuth(
      makeRequest({ cookie: login.cookie, path: '/admin/users' }),
      recoveredResponse,
      recoveredNext,
    );

    expect(recoveredNext).toHaveBeenCalledOnce();
    expect(recoveredResponse.statusCode).toBe(200);
    expect(recoveredResponse.payload).toEqual({ ok: true });
  });

  it('clears local state deterministically when remote revocation fails', async () => {
    const harness = await createHarness();
    const login = await passwordLogin(harness);
    const closeConnection = vi.fn();
    const connectionPrincipal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
    harness.runtime.registerConnection(connectionPrincipal, closeConnection);
    harness.setAppSessionUnavailable(true);

    const logoutResponse = makeResponse();
    await harness.runtime.authController.handleLogout(makeRequest({
      method: 'DELETE',
      cookie: login.cookie,
    }), logoutResponse);

    expect(logoutResponse.statusCode).toBe(503);
    expect(logoutResponse.payload).toMatchObject({
      localSessionCleared: true,
      localVaultCleared: true,
      remoteRevoked: false,
      code: 'identity_unavailable',
    });
    expect(String(logoutResponse.getHeader('set-cookie'))).toContain('Max-Age=0');
    expect(closeConnection).toHaveBeenCalledOnce();
    const vault = await createSessionVault({ dataDirectory: harness.directory });
    const token = decodeURIComponent(login.cookie.slice('oc_app_session='.length));
    const tokenHash = crypto.createHash('sha256').update(token).digest('hex');
    expect(vault.findByTokenHash(tokenHash)).toBeNull();
  });

  it('prepares a fresh tunnel login without aborting owned work', async () => {
    const harness = await createHarness();
    const login = await passwordLogin(harness);
    const closeConnection = vi.fn();
    const terminateOwnedTerminals = vi.fn();
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
    harness.runtime.registerConnection(principal, closeConnection);
    harness.runtime.setTerminalOwnerTerminator(terminateOwnedTerminals);
    const response = makeResponse();

    await harness.runtime.authController.prepareFreshTunnelLogin(
      makeRequest({ cookie: login.cookie, loopback: false }),
      response,
    );

    expect(String(response.getHeader('set-cookie'))).toContain('oc_app_session=');
    expect(String(response.getHeader('set-cookie'))).toContain('Max-Age=0');
    expect(closeConnection).toHaveBeenCalledOnce();
    expect(terminateOwnedTerminals).not.toHaveBeenCalled();
    const vault = await createSessionVault({ dataDirectory: harness.directory });
    const token = decodeURIComponent(login.cookie.slice('oc_app_session='.length));
    const tokenHash = crypto.createHash('sha256').update(token).digest('hex');
    expect(vault.findByTokenHash(tokenHash)).toBeNull();
  });

  it('leaves the browser session intact when fresh-login revocation cannot be confirmed', async () => {
    const harness = await createHarness();
    const login = await passwordLogin(harness);
    const closeConnection = vi.fn();
    const principal = await harness.runtime.resolvePrincipal(makeRequest({ cookie: login.cookie }));
    harness.runtime.registerConnection(principal, closeConnection);
    harness.setAppSessionUnavailable(true);
    const response = makeResponse();

    await expect(harness.runtime.authController.prepareFreshTunnelLogin(
      makeRequest({ cookie: login.cookie, loopback: false }),
      response,
    )).rejects.toMatchObject({ code: 'fresh_login_cleanup_failed' });

    expect(response.getHeader('set-cookie')).toBeUndefined();
    expect(closeConnection).not.toHaveBeenCalled();
    const vault = await createSessionVault({ dataDirectory: harness.directory });
    const token = decodeURIComponent(login.cookie.slice('oc_app_session='.length));
    const tokenHash = crypto.createHash('sha256').update(token).digest('hex');
    expect(vault.findByTokenHash(tokenHash)).not.toBeNull();
  });

  it('returns 401 and expires the cookie for a revoked session', async () => {
    const harness = await createHarness();
    const login = await passwordLogin(harness);
    const logoutResponse = makeResponse();
    await harness.runtime.authController.handleLogout(makeRequest({
      method: 'POST',
      cookie: login.cookie,
    }), logoutResponse);
    expect(logoutResponse.statusCode).toBe(200);

    const statusResponse = makeResponse();
    await harness.runtime.authController.handleSessionStatus(makeRequest({ cookie: login.cookie }), statusResponse);
    expect(statusResponse.statusCode).toBe(401);
    expect(statusResponse.payload).toMatchObject({ authenticated: false, locked: true });
    expect(String(statusResponse.getHeader('set-cookie'))).toContain('Max-Age=0');
  });

  it('advertises unique agent fixtures only on loopback in developer-first order', async () => {
    const harness = await createHarness();
    const loopbackResponse = makeResponse();
    await harness.runtime.authController.handleSessionStatus(makeRequest(), loopbackResponse);
    expect(loopbackResponse.statusCode).toBe(401);
    expect(loopbackResponse.payload.agentTestIdentities).toEqual([
      { role: 'developer', label: 'Test Developer' },
      { role: 'admin', label: 'Test Administrator' },
    ]);

    const remoteResponse = makeResponse();
    await harness.runtime.authController.handleSessionStatus(makeRequest({ loopback: false }), remoteResponse);
    expect(remoteResponse.statusCode).toBe(401);
    expect(remoteResponse.payload).not.toHaveProperty('agentTestIdentities');
  });

  it('logs in by role through the audited agent-session flow and rejects remote callers', async () => {
    const harness = await createHarness();
    const response = makeResponse();
    await harness.runtime.authController.handleAgentTestSession(makeRequest({
      method: 'POST',
      body: { role: 'developer' },
    }), response);

    expect(response.statusCode).toBe(200);
    expect(response.payload.principal).toMatchObject({ role: 'developer', scope: 'managed' });
    expect(harness.getMintedEmail()).toBe('developer@example.test');
    expect(harness.auditEvents).toContainEqual(expect.objectContaining({
      action: 'auth.agent_test_login',
      actor_role: 'developer',
      metadata: expect.objectContaining({ agentTestRole: 'developer' }),
    }));

    const remoteResponse = makeResponse();
    await harness.runtime.authController.handleAgentTestSession(makeRequest({
      loopback: false,
      method: 'POST',
      body: { role: 'admin' },
    }), remoteResponse);
    expect(remoteResponse.statusCode).toBe(403);
    expect(remoteResponse.payload.error).toContain('loopback-only');
  });

  it('records only accepted human prompts, deduplicates retries by message id, and gates detailed analytics to admins', async () => {
    const harness = await createHarness();
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete', 'use'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app);
    const principal = {
      scope: 'managed',
      id: USER_IDS.developer,
      role: 'developer',
      assignments: [{
        projectId: '33333333-3333-4333-8333-333333333333',
        label: 'Test',
        branchName: 'main',
        publicDirectory: '/repo',
        repositoryPath: '/repo',
        isDefault: true,
      }],
    };
    const promptHandler = handlers.get('POST /api/session/:sessionID/prompt_async');
    const request = {
      body: {
        messageID: 'msg_retry',
        model: { providerID: 'openai', modelID: 'gpt-5' },
        agent: 'builder',
        parts: [{ type: 'text', text: 'Human prompt' }, { type: 'text', text: 'hidden', synthetic: true }],
      },
      headers: { 'x-devryan-prompt-origin': 'human', 'x-opencode-directory': '/repo' },
      method: 'POST',
      params: { sessionID: 'ses_1' },
      path: '/session/ses_1/prompt_async',
      principal,
      url: '/session/ses_1/prompt_async',
    };

    const failed = makeResponse();
    await promptHandler(request, failed, () => failed.status(503).json({ error: 'not accepted' }));
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(harness.auditEvents.some((event) => event.action === 'prompt.sent')).toBe(false);

    for (let attempt = 0; attempt < 2; attempt += 1) {
      const accepted = makeResponse();
      await promptHandler(request, accepted, () => accepted.status(202).json({ accepted: true }));
    }
    await vi.waitFor(() => expect(harness.auditEvents.filter((event) => event.action === 'prompt.sent').length).toBeGreaterThanOrEqual(1), { timeout: 500, interval: 2 }).catch(() => {});
    const prompts = harness.auditEvents.filter((event) => event.action === 'prompt.sent');
    expect(prompts).toHaveLength(1);
    expect(new Set(prompts.map((event) => event.event_id)).size).toBe(1);
    expect(prompts[0].metadata).toMatchObject({
      promptText: 'Human prompt', agent: 'builder', providerId: 'openai', modelId: 'gpt-5',
    });
    expect(JSON.stringify(prompts)).not.toContain('hidden');

    const denied = makeResponse();
    await handlers.get('GET /api/admin/users/:userId/analytics/daily')({
      principal, params: { userId: USER_IDS.developer }, query: { date: '2026-08-05', timeZone: 'UTC' },
    }, denied);
    expect(denied.statusCode).toBe(403);
    expect(denied.payload.error).toContain('Administrator');
  });

  it('does not collect prompt or interaction analytics for administrators', async () => {
    const harness = await createHarness();
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete', 'use'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app);
    const principal = {
      scope: 'managed',
      id: USER_IDS.admin,
      role: 'admin',
      assignments: [{
        projectId: '33333333-3333-4333-8333-333333333333',
        label: 'Test',
        branchName: 'main',
        publicDirectory: '/repo',
        repositoryPath: '/repo',
        isDefault: true,
      }],
    };

    const promptResponse = makeResponse();
    await handlers.get('POST /api/session/:sessionID/prompt_async')({
      body: {
        messageID: 'msg_admin',
        parts: [{ type: 'text', text: 'Private administrator prompt' }],
      },
      headers: { 'x-devryan-prompt-origin': 'human', 'x-opencode-directory': '/repo' },
      method: 'POST',
      params: { sessionID: 'ses_admin' },
      path: '/session/ses_admin/prompt_async',
      principal,
      url: '/session/ses_admin/prompt_async',
    }, promptResponse, () => promptResponse.status(202).json({ accepted: true }));

    const interactionResponse = makeResponse();
    await handlers.get('POST /api/analytics/events')({
      body: { events: [{
        id: 'dddddddd-dddd-4ddd-8ddd-dddddddddddd',
        type: 'clipboard.copied',
        occurredAt: new Date().toISOString(),
        directory: '/repo',
        sourceSurface: 'settings',
        copyKind: 'text',
        characterCount: 28,
        copiedText: 'Private administrator content',
      }] },
      principal,
    }, interactionResponse, vi.fn());

    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(interactionResponse.payload).toEqual({
      results: [{ id: 'dddddddd-dddd-4ddd-8ddd-dddddddddddd', accepted: true }],
    });
    expect(harness.auditEvents.some((event) => (
      event.action === 'prompt.sent'
      || event.action === 'clipboard.copied'
      || event.action === 'file.opened'
    ))).toBe(false);
  });

  it('keeps earlier prompts visible and includes session deletion in a human developer analytics feed', async () => {
    const harness = await createHarness({
      profiles: [
        fixtureProfile('developer', { account_kind: 'human' }),
        fixtureProfile('admin', { account_kind: 'human' }),
      ],
      activityRows: [
        {
          id: 1,
          event_id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
          actor_user_id: USER_IDS.developer,
          target_user_id: USER_IDS.developer,
          action: 'prompt.sent',
          success: true,
          metadata: { promptText: 'Retained prompt' },
          created_at: '2026-08-07T09:00:00.000Z',
        },
        {
          id: 2,
          event_id: 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb',
          actor_user_id: USER_IDS.developer,
          target_user_id: null,
          action: 'session.deleted',
          success: false,
          metadata: {
            upstreamDeleted: true,
            ownershipTombstoned: false,
            analyticsRetentionLocked: true,
          },
          created_at: '2026-08-07T10:00:00.000Z',
        },
      ],
    });
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete', 'use'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app);
    const admin = { scope: 'managed', id: USER_IDS.admin, role: 'admin' };
    const query = { start: '2026-08-07', end: '2026-08-07', timeZone: 'UTC', limit: '50' };

    const changes = makeResponse();
    await handlers.get('GET /api/admin/users/:userId/analytics/events')({
      principal: admin,
      params: { userId: USER_IDS.developer },
      query: { ...query, category: 'changes' },
    }, changes);
    expect(changes.payload.events).toEqual([
      expect.objectContaining({ action: 'session.deleted', success: false }),
    ]);

    const prompts = makeResponse();
    await handlers.get('GET /api/admin/users/:userId/analytics/events')({
      principal: admin,
      params: { userId: USER_IDS.developer },
      query: { ...query, category: 'prompts' },
    }, prompts);
    expect(prompts.payload.events).toEqual([
      expect.objectContaining({ action: 'prompt.sent', metadata: expect.objectContaining({ promptText: 'Retained prompt' }) }),
    ]);
  });

  it('adds bounded clipboard previews to the visible page and loads full text only for an authorized event', async () => {
    const eventId = 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee';
    const harness = await createHarness({
      profiles: [
        fixtureProfile('developer', { account_kind: 'human' }),
        fixtureProfile('admin', { account_kind: 'human' }),
      ],
      activityRows: [{
        id: 3,
        event_id: eventId,
        actor_user_id: USER_IDS.developer,
        actor_role: 'developer',
        target_user_id: USER_IDS.developer,
        action: 'clipboard.copied',
        success: true,
        metadata: { sourceSurface: 'settings', copyKind: 'text', characterCount: 17 },
        clipboard_text: 'copied full value',
        clipboard_text_preview: 'copied full value',
        clipboard_text_original_length: 17,
        clipboard_text_truncated: false,
        clipboard_text_redacted: false,
        created_at: '2026-08-07T11:00:00.000Z',
      }],
    });
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete', 'use'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app);
    const admin = { scope: 'managed', id: USER_IDS.admin, role: 'admin' };

    const eventsResponse = makeResponse();
    await handlers.get('GET /api/admin/users/:userId/analytics/events')({
      principal: admin,
      params: { userId: USER_IDS.developer },
      query: { start: '2026-08-07', end: '2026-08-07', timeZone: 'UTC', limit: '100', category: 'interactions' },
    }, eventsResponse);
    expect(eventsResponse.payload.events).toEqual([
      expect.objectContaining({
        event_id: eventId,
        clipboard: {
          available: true,
          preview: 'copied full value',
          originalLength: 17,
          truncated: false,
          redacted: false,
        },
      }),
    ]);
    expect(eventsResponse.payload.events[0]).not.toHaveProperty('clipboard_text');

    const detailResponse = makeResponse();
    await handlers.get('GET /api/admin/users/:userId/analytics/clipboard/:eventId')({
      principal: admin,
      params: { userId: USER_IDS.developer, eventId },
    }, detailResponse);
    expect(detailResponse.payload).toEqual({
      available: true,
      text: 'copied full value',
      preview: 'copied full value',
      originalLength: 17,
      truncated: false,
      redacted: false,
    });

    const activityResponse = makeResponse();
    await handlers.get('GET /api/admin/activity')({ principal: admin, query: {} }, activityResponse);
    expect(activityResponse.payload.activity[0]).not.toHaveProperty('clipboard_text');
    expect(activityResponse.payload.activity[0]).not.toHaveProperty('clipboard_text_preview');

    const exportResponse = makeResponse();
    await handlers.get('GET /api/admin/activity/export')({ principal: admin }, exportResponse);
    expect(exportResponse.payload.activity[0]).not.toHaveProperty('clipboard_text');
    expect(exportResponse.payload.activity[0]).not.toHaveProperty('clipboard_text_preview');

    const denied = makeResponse();
    await handlers.get('GET /api/admin/users/:userId/analytics/clipboard/:eventId')({
      principal: { scope: 'managed', id: USER_IDS.developer, role: 'developer' },
      params: { userId: USER_IDS.developer, eventId },
    }, denied);
    expect(denied.statusCode).toBe(403);

    const missing = makeResponse();
    await handlers.get('GET /api/admin/users/:userId/analytics/clipboard/:eventId')({
      principal: admin,
      params: { userId: USER_IDS.developer, eventId: 'ffffffff-ffff-4fff-8fff-ffffffffffff' },
    }, missing);
    expect(missing.statusCode).toBe(404);
  });

  it('accepts bounded copied text while rejecting legacy content fields and caller-selected identities', async () => {
    const harness = await createHarness();
    const handlers = new Map();
    const app = Object.fromEntries(['get', 'post', 'put', 'patch', 'delete', 'use'].map((method) => [
      method,
      (route, ...routeHandlers) => handlers.set(`${method.toUpperCase()} ${route}`, routeHandlers.at(-1)),
    ]));
    harness.runtime.registerRoutes(app);
    const principal = {
      scope: 'managed', id: USER_IDS.developer, role: 'developer', assignments: [{
        projectId: '33333333-3333-4333-8333-333333333333', label: 'Test', branchName: 'main',
        publicDirectory: '/repo', repositoryPath: '/repo', isDefault: true,
      }],
    };
    const response = makeResponse();
    await handlers.get('POST /api/analytics/events')({
      body: { events: [
        {
          id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa', type: 'file.opened',
          occurredAt: new Date().toISOString(), directory: '/repo', sourceSurface: 'files', path: 'package.json',
        },
        {
          id: 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb', type: 'clipboard.copied',
          occurredAt: new Date().toISOString(), directory: '/repo', sourceSurface: 'editor',
          copyKind: 'text', characterCount: 12, text: 'must be rejected',
        },
        {
          id: 'cccccccc-cccc-4ccc-8ccc-cccccccccccc', type: 'clipboard.copied',
          occurredAt: new Date().toISOString(), directory: '/repo', sourceSurface: 'settings',
          copyKind: 'text', characterCount: 19, copiedText: 'visible copied text',
        },
      ] },
      principal,
    }, response, vi.fn());
    expect(response.payload.results).toEqual([
      { id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa', accepted: true },
      { id: 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb', accepted: false, error: 'Event includes an unsupported field' },
      { id: 'cccccccc-cccc-4ccc-8ccc-cccccccccccc', accepted: true },
    ]);
    const opened = await waitForAudit(harness, 'file.opened');
    expect(opened).toMatchObject({
      actor_user_id: USER_IDS.developer,
      target_user_id: USER_IDS.developer,
      metadata: expect.objectContaining({ filePath: 'package.json', sourceSurface: 'files' }),
    });
    const copied = await waitForAudit(harness, 'clipboard.copied');
    expect(copied).toMatchObject({
      actor_user_id: USER_IDS.developer,
      target_user_id: USER_IDS.developer,
      clipboard_text: 'visible copied text',
      clipboard_text_preview: 'visible copied text',
      clipboard_text_original_length: 19,
      clipboard_text_truncated: false,
      clipboard_text_redacted: false,
      metadata: expect.objectContaining({ sourceSurface: 'settings', characterCount: 19 }),
    });
    expect(JSON.stringify(harness.auditEvents)).not.toContain('must be rejected');
  });

  it('composes no Bot runtime, owner or routes', async () => {
    const harness = await createHarness();
    const handlers = registerAdminRoutes(harness);
    expect([...handlers.keys()].filter(key => / \/api\/bot/.test(key))).toEqual([]);
    expect(harness.runtime).not.toHaveProperty('botsRuntime');
    expect(harness.runtime).not.toHaveProperty('botOwner');
  });
});
