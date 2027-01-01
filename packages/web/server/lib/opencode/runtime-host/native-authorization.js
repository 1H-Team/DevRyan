import { DEFAULT_HELPER_MODEL_SELECTION, parseHelperModelSelection } from '@devryan/shared-runtime';
import { AsyncLocalStorage } from 'node:async_hooks';
import fs from 'node:fs/promises';
import path from 'node:path';
import { isDirectoryAllowed } from '../../multi-user/path-translation.js';
import { projectLeftOutError } from './startup-notices.js';

const fail = (code, status = 403) => Object.assign(new Error(code), { code, status, statusCode: status });
const stable = value => JSON.stringify(value, (_key, item) => item && typeof item === 'object' && !Array.isArray(item)
  ? Object.fromEntries(Object.keys(item).sort().map(key => [key, item[key]])) : item);
const DETACHED = new Set(['runner.drain','store.claim','store.countResume','execution.resume']);

/** Original web callers and detached native work have separate, fresh grant checks. */
export function createNativeAuthorization({ locations, manifest, getRequestPrincipal, getMultiUserRuntime, captureLocalAuthorization, readHelperSettings,
  getProjectsLeftOut, waitForProjectCheck }) {
  if (!Array.isArray(locations) || !locations.length || !Array.isArray(manifest.inputs?.nativeRegistrations)
    || typeof getRequestPrincipal !== 'function' || typeof getMultiUserRuntime !== 'function') throw fail('native_authorization_configuration_invalid');
  const origins = new Map([...manifest.inputs.nativeRegistrations.map(origin => [{ kind: 'native', ...origin }, origin.id]),
    ...manifest.inputs.reviewedPlugins.map(origin => [{ kind: 'plugin', ...origin }, origin.id])].map(([origin, id]) => [id, stable(origin)]));
  const isOpen = directory => locations.some(location=>location.directory===directory);
  const assertOpen = async directory => {
    // A project just added may still be judged; until then nobody knows which answer it gets.
    if (!isOpen(directory)) await waitForProjectCheck?.();
    // Registered, but not in this launch. Another user learns no more than for any other directory.
    if (getProjectsLeftOut?.()?.directories.includes(directory)
      && (!getMultiUserRuntime()?.enabled || getRequestPrincipal()?.role === 'admin'))
      throw projectLeftOutError(getProjectsLeftOut().faults?.[directory]);
    if (!isOpen(directory)) throw fail('native_session_directory_mismatch');
  };
  const directoryAllowed = async directory => {
    await assertOpen(directory);
    if (await fs.realpath(directory) !== directory) throw fail('native_session_directory_mismatch');
  };
  // Work of this computer's owner while no web request exists.
  const assertLocalAccess = (multiUser, code = 'native_session_access_revoked') => {
    const connection = multiUser.connection;
    if (connection?.isLocalAccessActive?.() !== true
      || connection.configured && (!connection.ownerPrincipal?.()?.id || connection.ownerPrincipal()?.role !== 'admin')) throw fail(code);
  };
  const detached = async session => {
    if (!session?.id || session.time?.archived) throw fail('native_session_owner_required');
    await directoryAllowed(session.directory);
    const multiUser = getMultiUserRuntime();
    if (!multiUser) throw fail('native_session_owner_unavailable');
    if (multiUser.enabled) {
      const context = await multiUser.resolveSessionPlanContext({ sessionID: session.id, directory: session.directory });
      if (!context || await fs.realpath(context.directory) !== session.directory) throw fail('native_session_access_revoked');
    } else assertLocalAccess(multiUser);
    // With local authentication the verified bundle and canonical session own
    // detached work; a missing HTTP principal never creates a web grant.
  };
  // One run of one scheduled task. The grant lives in this closure and in the async context of that run only.
  const scheduledRun = new AsyncLocalStorage();
  const scheduledGrant = () => { const grant = scheduledRun.getStore(); return grant?.open ? grant : null; };
  const assertScheduledTask = async (task, sessionID) => {
    await directoryAllowed(task.directory).catch(cause => { throw cause?.code === 'ENOENT' ? fail('scheduled_task_folder_missing') : cause; });
    const multiUser = getMultiUserRuntime();
    if (!multiUser) throw fail('native_session_owner_unavailable');
    if (!multiUser.enabled) {
      if (task.ownerUserId) throw fail('scheduled_task_accounts_off');
      return assertLocalAccess(multiUser, 'scheduled_task_local_access_inactive');
    }
    if (!task.ownerUserId) throw fail('scheduled_task_owner_missing');
    const context = await multiUser.resolveScheduledTaskAuthority?.({ ownerUserId: task.ownerUserId, projectId: task.projectID,
      branchName: task.branchName, ...(sessionID ? { sessionID, directory: task.directory } : {}) });
    if (!context) throw fail('scheduled_task_access_revoked');
    // Managed sessions run in the project folder only; `detached` would refuse every later step anywhere else.
    if (await fs.realpath(context.directory) !== task.directory) throw fail('scheduled_task_worktree_unavailable');
  };
  const captureScheduledTask = (grant, request, session) => {
    const { task } = grant, directory = session?.directory ?? request.directory;
    const own = session && session.id === grant.sessionID && request.sessionID === grant.sessionID && !session.parentID;
    const step = `${grant.step}:${request.operation}`;
    if (directory !== task.directory) throw fail('scheduled_task_scope_denied');
    if (step === 'new:sessions.create' && !session && !request.sessionID && request.method === 'POST'
      && typeof request.body?.id === 'string' && request.body.id && request.body.parentID === undefined) {
      grant.step = 'created'; grant.sessionID = request.body.id;
    } else if (own && step === 'created:admission.command.selection') grant.step = 'command';
    else if (own && ['created:admission.prompt', 'command:admission.command'].includes(step)) grant.step = 'sending';
    // Only a session that received nothing; its owner may have lost access in the meantime, which is why it goes.
    else if (own && ['created:sessions.remove', 'command:sessions.remove', 'refused:sessions.remove'].includes(step)) grant.step = 'removed';
    else throw fail('scheduled_task_scope_denied');
    let current = grant.step;
    return async () => {
      // The accepted turn asks on while it works, also after the run handed it over. It gets this answer and nothing else:
      // no operation starts from 'sent'. The task's rights and the owner's hold on the session are asked each time.
      if (current === 'sent') return assertScheduledTask(task, grant.sessionID);
      if (!grant.open || grant.step !== current) throw fail('scheduled_task_grant_closed');
      if (current === 'removed') return directoryAllowed(task.directory);
      try { await assertScheduledTask(task, current === 'created' ? undefined : grant.sessionID); }
      catch (cause) { if (current === 'sending') grant.step = 'refused'; throw cause; }
      // From here on the prompt may have reached the session, which then stays.
      if (current === 'sending') grant.step = current = 'sent';
      if (!grant.open) throw fail('scheduled_task_grant_closed');
    };
  };
  const authorization = {
    /** May this scheduled task run now? Asked before its occurrence is claimed. */
    assertScheduledTask: task => assertScheduledTask(task),
    /** Host constructor only. Runs `action` with the authority of the task: one session in its project, then one
     * prompt or command there, or the removal of that still empty session. A web principal never counts inside. */
    withScheduledTask: async (task, action) => {
      const { projectID, taskID, directory, ownerUserId, branchName } = task;
      if (![projectID, taskID, directory].every(value => typeof value === 'string' && value)) throw fail('scheduled_task_scope_denied');
      const grant = { task: Object.freeze({ projectID, taskID, directory, ownerUserId, branchName }), step: 'new', open: true };
      return scheduledRun.run(grant, async () => {
        try { return await action({ mayHaveSent: () => grant.step === 'sent' }); } finally { grant.open = false; }
      });
    },
    /** The scheduled task whose own session this is, for the command admission of the same run. */
    scheduledTaskFor: ({ sessionID, directory }) => {
      const grant = scheduledGrant();
      return grant && grant.sessionID === sessionID && grant.task.directory === directory ? grant.task : null;
    },
    /** Before any request that makes the controller open a location. A released controller ends when it is asked
     * for one outside its configuration, so the host never asks. */
    assertOpenLocation: async directory => {
      if (isOpen(directory)) return;
      await assertOpen(await fs.realpath(directory).catch(() => directory));
      // The folder is open, but the controller compares the text and this is not the one of its launch.
      if (!isOpen(directory)) throw fail('native_session_directory_mismatch');
    },
    /** The path this launch has for an open project that is asked for under another spelling: a link, another letter
     * case, `/var` for `/private/var`. The controller compares the text. Any other directory comes back exactly as given:
     * the text was checked before, and any clean-up here would name a folder nobody checked. A limited person's rights
     * are asked for the path returned, the one that is sent, so a link changed after the first check gives nothing. */
    launchDirectory: async directory => {
      if (typeof directory !== 'string' || !path.isAbsolute(directory)) return directory;
      const real = isOpen(directory) ? directory : await fs.realpath(directory).catch(() => undefined);
      const sent = real !== undefined && isOpen(real) ? real : directory;
      if (!await isDirectoryAllowed(getRequestPrincipal(), sent)) throw fail('native_session_directory_mismatch');
      return sent;
    },
    captureManagedCatalogAuthorization: async session => {
      if (!session?.id || session.parentID || session.time?.archived || session.revert) throw fail('native_managed_catalog_scope_invalid');
      await detached(session); return () => detached(session);
    },
    captureTitleHelperAuthorization: async session=>{
      if(session?.revert)throw fail('native_title_scope_invalid');
      await detached(session);return ()=>detached(session);
    },
    captureWebAuthorization: async (request, session) => {
      const scheduled = scheduledGrant();
      if (scheduled) return captureScheduledTask(scheduled, request, session);
      const principal = getRequestPrincipal();
      if (!principal) throw fail('native_web_principal_required');
      // Ask the authenticator while this is still its exact private principal.
      // Public clones and matching identity fields cannot manufacture a grant.
      const local = principal.scope === 'local-admin' ? await captureLocalAuthorization?.(principal) : null;
      const original = structuredClone(principal);
      let settingsAccess;
      if (request.operation === 'provider.configuration') {
        if (!['read', 'auth', 'user', 'project', 'custom', 'all'].includes(request.scope)) throw fail('native_settings_scope_invalid');
        settingsAccess = { page: 'providers', mode: request.scope === 'read' ? 'read' : 'edit' };
      } else if (['mcp', 'openai', 'cursor', 'provider', 'claude'].includes(request.kind)) {
        if (!['GET', 'POST', 'PATCH', 'DELETE'].includes(request.method)) throw fail('native_settings_scope_invalid');
        settingsAccess = { page: request.kind === 'mcp' ? 'mcp' : 'providers', mode: request.method === 'GET' ? 'read' : 'edit' };
      }
      const directory = session?.directory ?? request.directory, sessionID = request.sessionID;
      await directoryAllowed(directory);
      return async () => {
        await directoryAllowed(directory);
        const multiUser = getMultiUserRuntime();
        if (!multiUser) throw fail('native_session_owner_unavailable');
        if (original.scope === 'managed') {
          const context = await multiUser.resolveCurrentNativeOperationContext?.({ principal: original, sessionID, directory, ...(settingsAccess ? { settingsAccess } : {}) });
          if (!context || context.directory !== directory) throw fail('native_session_access_revoked');
        } else if (original.scope !== 'local-admin' || multiUser.enabled || typeof local !== 'function' || await local() !== true) {
          throw fail('native_web_principal_denied');
        }
      };
    },
    captureHelperSelection: async (input, session) => {
      // Notifications carry no web request principal: devryan-notify follows
      // the detached title path (bound to the canonical session, session required).
      const detachedHelper = ['devryan-title', 'devryan-notify'].includes(input.agent);
      if (!['devryan-title', 'devryan-commit', 'devryan-pr', 'devryan-branch', 'devryan-notify'].includes(input.agent)
        || !['configured', 'active'].includes(input.selectionMode ?? 'configured') || detachedHelper && !session) throw fail('native_helper_selection_invalid');
      const principal = detachedHelper ? null : structuredClone(getRequestPrincipal());
      const reauthorize = detachedHelper ? await (async () => { await detached(session); return () => detached(session); })()
        : await (async () => {
          // Capture before any async settings read; reuse the exact web grant.
          const original = getRequestPrincipal();
          if (!original) throw fail('native_web_principal_required');
          return authorization.captureWebAuthorization({ operation: 'helper.generate', directory: input.directory, sessionID: input.sessionID }, session);
        })();
      const read = async () => {
        await reauthorize();
        if (input.selectionMode === 'active') {
          if (!session?.model?.providerID || !(session.model.id ?? session.model.modelID)) throw fail('native_helper_active_selection_required');
          const variant = session.model.variant;
          if (variant !== undefined && (typeof variant !== 'string' || !variant)) throw fail('native_helper_active_selection_required');
          return { providerID: session.model.providerID, modelID: session.model.id ?? session.model.modelID, ...(variant ? { variant } : {}), revision: 'active-session' };
        }
        const multiUser = getMultiUserRuntime();
        if (!multiUser?.enabled && typeof readHelperSettings !== 'function') throw fail('native_helper_settings_unavailable', 503);
        const settings = multiUser?.enabled
          ? await multiUser.resolveNativeHelperSettings?.({ sessionID: session?.id, directory: input.directory, principal, detached: detachedHelper })
          : await readHelperSettings?.();
        if (!settings) throw fail('native_helper_settings_unavailable', 503);
        await reauthorize();
        const saved = settings?.helperModelSelection;
        const selection = parseHelperModelSelection(saved);
        if (saved !== undefined && !selection) throw fail('native_helper_selection_invalid', 400);
        return selection ?? DEFAULT_HELPER_MODEL_SELECTION;
      };
      // Notification summaries run at Default reasoning: a reasoning variant can
      // spend the whole small output cap before any summary text (empty_output).
      const effective = async () => {
        const value = await read();
        if (input.agent !== 'devryan-notify' || value.variant === undefined) return value;
        const { variant: _reasoning, ...rest } = value;
        return rest;
      };
      const selection = Object.freeze(await effective());
      return { selection, recheck: async () => {
        if (stable(await effective()) !== stable(selection)) throw fail('native_helper_selection_changed');
        await reauthorize();
      } };
    },
    /** Constructor-only document ancestry read. A parent ID never grants another owner's data. */
    authorizeRelatedSessionRead: async ({session, source, parent}) => {
      if(!session?.id || !source?.id || !parent?.id || source.parentID!==parent.id || session.directory!==source.directory
        || session.directory!==parent.directory || [session,source,parent].some(row=>row.time?.archived || row.revert))throw fail('native_related_session_scope_invalid');
      for(const row of [session,source,parent])await detached(row);
      const multiUser=getMultiUserRuntime();
      if(!multiUser)throw fail('native_session_owner_unavailable');
      if(multiUser.enabled){
        const grants=await Promise.all([session,source,parent].map(row=>multiUser.resolveSessionPlanContext({sessionID:row.id,directory:row.directory})));
        const first=grants[0];
        if(!first || typeof first.ownerKey!=='string' || !first.ownerKey || typeof first.projectId!=='string'
          || grants.some(value=>!value || value.ownerKey!==first.ownerKey || value.projectId!==first.projectId || value.directory!==session.directory))
          throw fail('native_related_session_access_denied');
      }
      for(const row of [session,source,parent])await detached(row);
    },
    authorizeOperation: async (request, session) => {
      if (request.operation === 'tool.execute') {
        const provenance = request.input?.provenance;
        if (!provenance || origins.get(provenance.id) !== stable(provenance)) throw fail('native_registration_origin_denied');
        if (provenance.kind === 'plugin' && !(provenance.id === 'devryan.managed-task' && ['devryan_task','devryan_plan_read'].includes(request.input.toolID)
          || provenance.id === 'devryan.council' && request.input.toolID === 'council_session'
          || provenance.id === 'devryan.harness-context' && ['todoread', 'todowrite'].includes(request.input.toolID)
          || provenance.id === 'devryan.browser' && request.input.toolID === 'devryan_browser'
          || provenance.id === 'devryan.document-reader' && request.input.toolID === 'devryan_document'
          || provenance.id === 'opencode-gpt-imagegen' && request.input.toolID === 'gpt_imagegen'
          || provenance.id === 'devryan.slim' && ['ast_grep_search', 'ast_grep_replace','webfetch'].includes(request.input.toolID))) {
          throw fail('native_tool_capability_unavailable');
        }
      } else if (request.operation === 'primary.step') {
        if (request.parentAuthorization?.operation !== 'runner.drain') throw fail('native_primary_origin_required');
      } else if (!DETACHED.has(request.operation)) {
        throw fail('native_owned_operation_required');
      }
      await detached(session);
    },
  };
  return authorization;
}
