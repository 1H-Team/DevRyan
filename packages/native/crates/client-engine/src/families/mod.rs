//! The ported families, one module each, named as the port map names them
//! (`scripts/client-conformance/product/product-port-map.json`). Each is a
//! set of functions over JavaScript values: a call's arguments in, its result
//! or what it threw out, and the arguments changed in place where the
//! TypeScript changes them (a draft). None of them has a clock, a draw, a
//! timer or module state. The first eleven have no port either, so a call
//! makes no other observable; `part-delta` and `message-fetch` log through
//! the debug port `syncDebug` (a port object: a member read, then a port
//! call, both effects of the call's group). The `reducer` (package C3) calls
//! module ports (the abort guard, the committed revert resends, the debug
//! log), the callbacks the caller hands in (injected ports), reads the clock
//! (`Date.now`, an effect answered with the step's time) and keeps a memo
//! keyed by object identity in its instance. The four store families
//! (package C4: `global-sync-store`, `session-worktree-store`,
//! `selection-store`, `input-store`) are zustand stores with module bindings
//! beside them (`store`): their state is the family's, their notifications
//! are effects, and `input-store` reads the storage principal through a port.
//! The time-driven families (package C5) set and clear timers (effects; a
//! timer's firing is an input) and hand out closures the test calls back
//! (`directory-disposal`), which the unit keeps by identity (`Instance::invoke`). The async families (packages C6,
//! C7) run on the engine's promise model (`crate::promise`): `abort-guard`, `session-creation`,
//! `directory-bootstrap-request` (a race of a retried request against an abort) and `claude-catalog-recovery` (whose
//! handed-out `check` a test calls back from inside a port call). `event-pipeline` (package C8) adds the
//! transports: the SDK's stream (port objects, an async iterator), the platform WebSocket (`new`, its handlers
//! written as `set` effects), reads of the platform's globals, and wrapped promise answers. `bootstrap` (package C9)
//! joins them: `Promise.allSettled` over retried SDK requests, the global `fetch` of `/health`, and the directory
//! requests handed to `directoryBootstrapRequest` (a module port) with work functions this engine made.
//! The projection families of package C12 (research file 34 §1.2) are mostly pure; `reconnect-recovery` queries the
//! abort guard through a module port, `session-children` holds the caller's fetch promise in the caller's `Map`, and
//! `client-message-id` keeps module bindings and reads the clock and a byte draw. `projection.rs` holds what they share.
//! Package C13 (research file 34 §1.3) adds two stores, `streaming` and `notification-store` (module bindings, a module
//! port, clock reads), `pending-part-deltas` (the caller's Maps as drafts, the debug port), and two families of
//! handed-out functions over injected dependencies on the promise model, `provider-catalog-recovery` and
//! `integration-ui-events`. Package CT1b adds `session-prefetch-cache` (three module Maps and a counter, a clock read). Package C14 (research file 34 §1.4)
//! adds two stores, `primary-recovery-store` (a hand-written zod schema, `JSON.stringify` bounds) and
//! `provider-recovery-store`, the pure `synthetic` and `transient-recovery` (an injected parts reader), and two async
//! functions over injected dependencies on the promise model, `provider-stall-recovery` (with a module port to the
//! primary recovery store) and `long-running-tool-recovery`. Package C15 adds the `feature-flags-store` store (the
//! session message loader's fast-load flag); the loader and the session history are not families yet (C15 report).
//! Package C16a adds `message-pagination-store` (a vanilla store in a module binding, `StoreFamily::STORE_BINDING`) and
//! `notification-store`'s storage writes, through the load it runs against the recording's load calls
//! (`Instance::load`). Package C16b adds `session-history` (a class over port objects: the child store manager, the
//! loader and the SDK `getSdk` answers; its metadata promise's `.finally` an engine-dependent site, decision CD6).
//! Package C16c adds `session-materializer` and `session-message-loader` (a class over the child store manager, the
//! scoped SDK and the stores of other families, all port objects; a spread of a port object's state is a `keys` effect;
//! three `.finally` sites engine-dependent).
//! Package C18 adds `session-folders-store` (two debounce timers whose handles live in `let` bindings a seed restores,
//! an earlier case's handle cleared as such), `session-change-attribution` (a projection over a caller's port object,
//! tool and path names on the in-house regular expressions, the tool status a port to the tool-status family) and
//! `session-change-attribution-store` (a Map of those projections; the session message loader's crossing).
//! Package C20 adds `model-context-capacity` (its unavailable constant kept by identity), `context-usage` (token
//! breakdowns and capacities inlined, the clock, the caller's messages reader as an injected port) and
//! `provider-context-usage-store` (the runtime APIs a port; its request chain's promise jobs share the unit).
//! Package C21 adds `session-tree-changes-store` (two listeners handed to ports while the module loads, which later
//! callback inputs name; `AbortController`s, debounce timers in a Map, `instanceof` of a port class, a read loop
//! awaiting another async function).
//! Package C22 adds `directory-store` (reads of globals while the module loads, each a load read of the recording's; a
//! window or a process read in a step refused).
//! Package C23 adds `permission-store` (a stored copy hydrated through the store's own `merge` while the module loads,
//! judged as the first case's entry state; the global `fetch` of the server mirror; the directory stores in a Map a
//! port answered, each a port).
//! Package C24 adds `global-sessions-store` (seven module bindings, two of them Maps of overlays; paging with a retry
//! whose sleep is a timer; a refresh queue whose `.finally` is an engine-dependent site).
//! Package C25 adds `projects-store` (the numeric, case-blind collator of `js::collation`; an updater the module hands
//! another store's `setState`, which that store calls back inside the call; a `queueMicrotask` job).
//! Package C26 adds `managed-orchestration-store` (a factory of zustand stores beside the module's own, each with its
//! own closure state and injected API; a namespace export of selector factories; calls back into the store from inside
//! its port calls; the root collation of `js::collation` for task ids).
//! Package C27 adds `context-store` (a store of Maps behind the persist middleware with the store's own `migrate`, whose
//! stored copy of an older version is migrated, merged and written back while the module loads; a `queueMicrotask`
//! job and poll timers held in a module Map of per-session work that clearing a session cancels).
//! It also adds `session-message-records`, the two pure selectors of `sync-context.tsx`, a partial family (the rest of
//! that module is unmapped): a WeakMap of filtered part arrays kept by the array's identity.
//! Package C28 adds `sync-context-handlers`, three handlers of `sync-context.tsx`, a partial family: two injected
//! foreground closures it hands out, the notification handler's plan-ready ingestion and delivery gates.
//! Package C29 adds the helpers of research file 34 §1.8: `managed-branches` and `message-text` (pure, on the regex
//! engine), `managed-task-dispatch` (pure over five injected wave readers), `pending-draft-worktree` (a module Map of
//! deferred promises, ids from the clock and a draw) and `managed-branch-target` (an async POST over the global fetch).
//! Package C31 adds `session-actions`, the imperative session actions of `sync/session-actions.ts` (a partial family:
//! the exports the map inlines are refused): the SDK, child store manager and directory the provider hands in, the
//! abort executor handed out while the module loads, and the bulk archive, delete and un-archive cascades.
//! Package C34 adds `session-ui-store`, the session UI store of `sync/session-ui-store.ts` (session switches through the
//! retention selection, new session drafts, plan indicators, completion timers and the sends), a re-entrant unit whose
//! retention reader is handed to a port while the module loads and whose module listener runs before the notification.

pub mod abort_guard;
pub mod actionable_plan;
pub mod bootstrap;
pub mod child_store;
pub mod claude_catalog_recovery;
pub mod client_message_id;
pub mod context_store;
pub mod context_usage;
pub mod directory_bootstrap_request;
pub mod directory_disposal;
pub mod directory_store;
pub mod display_session;
pub mod event_pipeline;
pub mod event_pipeline_connection_state;
pub mod eviction;
pub mod execution_failure;
pub mod feature_flags_store;
pub mod global_sessions_store;
pub mod global_sync_store;
pub mod input_store;
pub mod integration_ui_events;
pub mod live_aggregate;
pub mod long_running_tool_recovery;
pub mod managed_branch_target;
pub mod managed_branches;
pub mod managed_orchestration_store;
pub mod managed_task_dispatch;
pub mod materialization;
pub mod message_fetch;
pub mod message_order;
pub mod message_pagination_store;
pub mod message_queue_store;
pub mod message_text;
pub mod model_context_capacity;
pub mod native_cursor_text;
pub mod notification_store;
pub mod objective_verification_store;
pub mod optimistic;
pub mod part_delta;
pub mod pending_draft_worktree;
pub mod pending_part_deltas;
pub mod permission_store;
pub mod persist;
pub mod plan_completion_detection;
pub mod plan_idle_settlement;
pub mod plan_implementation_detection;
pub mod plan_indicator;
pub mod plan_proposed_detection;
pub mod plan_revisions;
pub mod primary_recovery_store;
pub mod projection;
pub mod projects_store;
pub mod provider_catalog_recovery;
pub mod provider_context_usage_store;
pub mod provider_recovery_store;
pub mod provider_stall_recovery;
pub mod provider_token_expired;
pub mod question_orphan;
pub mod reconnect_recovery;
pub mod reducer;
pub mod revert_transactions;
pub mod sanitize;
pub mod selection_store;
pub mod session_actions;
pub mod session_actions_bulk;
pub mod session_assistant_activity;
pub mod session_cache;
pub mod session_change_attribution;
pub mod session_change_attribution_store;
pub mod session_children;
pub mod session_creation;
pub mod session_diff_stats;
pub mod session_failure;
pub mod session_folders_store;
pub mod session_history;
pub mod session_materializer;
pub mod session_message_loader;
pub mod session_message_records;
pub mod session_plan_file_store;
pub mod session_plan_selection;
pub mod session_prefetch_cache;
pub mod session_recency;
pub mod session_record;
pub mod session_selectors;
pub mod session_titles;
pub mod session_tree_changes_store;
pub mod session_ui_store;
pub mod session_ui_store_drafts;
pub mod session_ui_store_send;
pub mod session_working;
pub mod session_worktree_contract;
pub mod session_worktree_store;
pub mod store;
pub mod streaming;
pub mod subtask_agent;
pub mod subtask_parent_materialization;
pub mod sync_context_handlers;
pub mod synthetic;
pub mod todos_persist_store;
pub mod tool_output;
pub mod tool_status;
pub mod transient_recovery;
pub mod turn_completion_detection;
pub mod turn_state;
pub mod user_message_history;

use crate::ctx::Ctx;
use crate::js::{Js, Value};

/// The `index`-th argument (`undefined` past the end, as in JavaScript).
pub(crate) fn arg(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Undefined)
}

/// One instance of a family (a unit: one fresh module, its module state with it), called step by step.
pub trait Instance {
    /// Calls an export with the step's context: `None` when the family has no such export.
    fn call(&mut self, ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js>;

    /// A store family's unit (package C4): its store, state and functions by identity; `None` for every other family.
    fn store(&mut self) -> Option<&mut dyn store::StoreInstance> {
        None
    }

    /// Calls a function this unit's module made (a closure it handed out or handed a port, a timer's callback;
    /// package C5): `None` for any other function.
    fn invoke(&mut self, _ctx: &mut Ctx<'_>, _function: &crate::js::Obj, _args: &[Value]) -> Option<Js> {
        None
    }

    /// Whether this unit's module made the function (engine code, not one the test handed in).
    fn owns(&self, _function: &crate::js::Obj) -> bool {
        false
    }

    /// `new <export>(...args)` (a `new` input of a class export, package C5): `None` when the module has no such class.
    fn construct(&mut self, _ctx: &mut Ctx<'_>, _export: &str, _args: &[Value]) -> Option<Js> {
        None
    }

    /// A method an object this unit made has on its prototype (`manager.ensureChild`), as a function the unit can
    /// invoke with that receiver; `None` for anything else (own members are read as data).
    fn method(&mut self, _holder: &crate::js::Obj, _key: &str) -> Option<Value> {
        None
    }

    /// Whether the module's own load makes port calls this port reproduces (package C16a): the runner then runs
    /// `load` with a context that answers them from the recording's load calls (`load.calls`), which must be made
    /// exactly, in order. `false`: the unit loads without ports (a recording's load calls are not used).
    fn loads_through_ports(&self) -> bool {
        false
    }

    /// The module's load-time port calls (package C16a), with no case open: a context whose host answers only the
    /// recording's load calls. Runs once, right after the unit is made.
    fn load(&mut self, _ctx: &mut Ctx<'_>) -> Js<()> {
        Ok(())
    }
}

impl<F: store::StoreFamily> Instance for store::Unit<F> {
    /// A plain function export, called by name.
    fn call(&mut self, ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        let Some(Value::Object(function)) = self.core.export(export) else {
            return None;
        };
        self.invoke(ctx, &function, args)
    }

    fn store(&mut self) -> Option<&mut dyn store::StoreInstance> {
        Some(self)
    }

    fn invoke(&mut self, ctx: &mut Ctx<'_>, function: &crate::js::Obj, args: &[Value]) -> Option<Js> {
        store::Unit::invoke(self, ctx, function, args)
    }

    fn owns(&self, function: &crate::js::Obj) -> bool {
        self.core.callable(function).is_some()
    }

    fn loads_through_ports(&self) -> bool {
        F::LOADS_THROUGH_PORTS
    }

    fn load(&mut self, ctx: &mut Ctx<'_>) -> Js<()> {
        F::loaded(self, ctx)
    }
}

impl<F: store::StoreFamily> Instance for store::Shared<F> {
    /// A plain function export, called by name.
    fn call(&mut self, ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        let Some(Value::Object(function)) = store::StoreInstance::export(self, export) else {
            return None;
        };
        store::StoreInstance::invoke(self, ctx, &function, args)
    }

    fn store(&mut self) -> Option<&mut dyn store::StoreInstance> {
        Some(self)
    }

    fn invoke(&mut self, ctx: &mut Ctx<'_>, function: &crate::js::Obj, args: &[Value]) -> Option<Js> {
        store::StoreInstance::invoke(self, ctx, function, args)
    }

    fn owns(&self, function: &crate::js::Obj) -> bool {
        store::StoreInstance::owns(self, function)
    }

    fn loads_through_ports(&self) -> bool {
        F::LOADS_THROUGH_PORTS
    }

    fn load(&mut self, ctx: &mut Ctx<'_>) -> Js<()> {
        self.loaded(ctx)
    }
}

/// A call of a family that keeps no module state.
pub type Call = fn(&mut Ctx<'_>, &str, &[Value]) -> Option<Js>;

/// The instance of a family without module state.
pub struct Stateless(pub Call);

impl Instance for Stateless {
    fn call(&mut self, ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        (self.0)(ctx, export, args)
    }
}

/// How a family makes a fresh instance.
pub enum Make {
    Stateless(Call),
    Stateful(fn() -> Box<dyn Instance>),
}

/// A family the engine implements.
pub struct Family {
    /// The port map's name of the family.
    pub name: &'static str,
    /// The exports a step may call (the family module's function exports).
    pub exports: &'static [&'static str],
    /// How a unit gets a fresh instance.
    pub make: Make,
    /// The module port exports the port calls, by export name (the port map must list exactly these; a call carries
    /// the port map's name of that port).
    pub ports: &'static [&'static str],
    /// The module state bindings the port keeps (the port map's `moduleState.bindings`, exactly these).
    pub module_state: &'static [&'static str],
    /// The functions the test hands in that the port map makes ports (its `injected` items, exactly these).
    pub injected: &'static [Injected],
    /// The zustand store export the port map names (`store`), for a store family.
    pub store: Option<&'static str>,
}

/// An injected port: the function an entry's argument holds (at `key` of the object at `arg`, or the argument itself)
/// is the port `name`.
#[derive(Debug, PartialEq, Eq)]
pub struct Injected {
    pub entry: &'static str,
    /// A method of what the entry handed out (`<entry>#<n>.<member>`, at any depth), when the port is that method's
    /// argument (the port map's `member`).
    pub member: Option<&'static str>,
    pub arg: usize,
    /// The member of the argument that holds the function; `None`: the argument is the function itself.
    pub key: Option<&'static str>,
    pub name: &'static str,
    /// The argument is a port only when it is a function (a partial state is data; the port map's `onlyFunction`).
    pub only_function: bool,
    /// The object handed in answers its Maps and Sets of functions as ports too (the port map's `collections`, package
    /// C30: the child store manager session actions take, its stores by directory). The runner checks the port map
    /// agrees; the recording's `port` nodes inside those collections are what the family then calls.
    pub collections: bool,
}

impl Family {
    /// A fresh instance (one unit).
    pub fn open(&self) -> Box<dyn Instance> {
        match self.make {
            Make::Stateless(call) => Box::new(Stateless(call)),
            Make::Stateful(make) => make(),
        }
    }

    /// Calls an export on a fresh instance with no host (what a vector test of a pure family does).
    pub fn call_pure(&self, export: &str, args: &[Value]) -> Option<Js> {
        let mut host = crate::ctx::NoHost;
        let mut jobs = crate::ctx::Jobs::default();
        let mut ctx = Ctx::new(None, &mut host, &mut jobs);
        self.open().call(&mut ctx, export, args)
    }
}

const fn pure(name: &'static str, exports: &'static [&'static str], call: Call) -> Family {
    Family {
        name,
        exports,
        make: Make::Stateless(call),
        ports: &[],
        module_state: &[],
        injected: &[],
        store: None,
    }
}

/// Every family the engine implements, in the design's order of purity.
pub const FAMILIES: &[Family] = &[
    pure("native-cursor-text", native_cursor_text::EXPORTS, native_cursor_text::call),
    pure("tool-status", tool_status::EXPORTS, tool_status::call),
    pure("sanitize", sanitize::EXPORTS, sanitize::call),
    pure("tool-output", tool_output::EXPORTS, tool_output::call),
    pure("message-order", message_order::EXPORTS, message_order::call),
    pure("session-diff-stats", session_diff_stats::EXPORTS, session_diff_stats::call),
    pure("session-working", session_working::EXPORTS, session_working::call),
    pure("live-aggregate", live_aggregate::EXPORTS, live_aggregate::call),
    pure("optimistic", optimistic::EXPORTS, optimistic::call),
    pure("revert-transactions", revert_transactions::EXPORTS, revert_transactions::call),
    pure("materialization", materialization::EXPORTS, materialization::call),
    with_debug_port("part-delta", part_delta::EXPORTS, part_delta::call),
    with_debug_port("message-fetch", message_fetch::EXPORTS, message_fetch::call),
    Family {
        name: "reducer",
        exports: reducer::EXPORTS,
        make: Make::Stateful(reducer::instance),
        ports: reducer::PORTS,
        module_state: &[],
        injected: reducer::INJECTED,
        store: None,
    },
    store_family("global-sync-store", &["useGlobalSyncStore"], &[], &[], global_sync_store::instance),
    store_family(
        "session-worktree-store",
        &["useSessionWorktreeStore"],
        &[],
        &[],
        session_worktree_store::instance,
    ),
    store_family(
        "selection-store",
        &["useSelectionStore"],
        &[],
        &[
            "agentModelVariantSelections",
            "restoredSessionUserChoices",
            "restoredSessionPlanModes",
            "sessionModelSelectionIntents",
        ],
        selection_store::instance,
    ),
    store_family(
        "input-store",
        &[
            "useInputStore",
            "getAttachmentMutationRevision",
            "getSessionComposerRevision",
            "markSessionComposerEdited",
            "setActiveComposerSession",
            "waitForComposerAttachmentPersistenceForTests",
            "resetComposerAttachmentRuntimeForTests",
        ],
        &[
            "getStoragePrincipal",
            "readComposerAttachmentsAtKey",
            "writeComposerAttachmentsAtKey",
            "removeComposerAttachmentsAtKey",
        ],
        &[
            "attachmentReadGeneration",
            "sessionComposerRevisions",
            "activeComposerSessionId",
            "attachmentCache",
            "attachmentInvalidationGenerations",
            "attachmentMutationRevisions",
            "attachmentPersistenceQueues",
            "activeAttachmentTargetKey",
            "attachmentTargetActivation",
            "attachmentPersistenceWarningReported",
            "attachmentRuntimePrincipal",
        ],
        input_store::instance,
    ),
    Family {
        name: "directory-disposal",
        exports: directory_disposal::EXPORTS,
        make: Make::Stateful(directory_disposal::instance),
        ports: &[],
        module_state: &[],
        injected: directory_disposal::INJECTED,
        store: None,
    },
    Family {
        name: "abort-guard",
        exports: abort_guard::EXPORTS,
        make: Make::Stateful(abort_guard::instance),
        ports: &[],
        module_state: &["records", "abortExecutor"],
        injected: abort_guard::INJECTED,
        store: None,
    },
    Family {
        name: "session-creation",
        exports: session_creation::FAMILY_EXPORTS,
        make: Make::Stateful(session_creation::instance),
        ports: session_creation::PORTS,
        module_state: &["runtimePrincipal", "recentTimings"],
        injected: session_creation::INJECTED,
        store: Some("useSessionCreationStore"),
    },
    Family {
        name: "directory-bootstrap-request",
        exports: directory_bootstrap_request::EXPORTS,
        make: Make::Stateless(directory_bootstrap_request::call),
        ports: &[],
        module_state: &[],
        injected: directory_bootstrap_request::INJECTED,
        store: None,
    },
    Family {
        name: "claude-catalog-recovery",
        exports: claude_catalog_recovery::EXPORTS,
        make: Make::Stateful(claude_catalog_recovery::instance),
        ports: &[],
        module_state: &[],
        injected: claude_catalog_recovery::INJECTED,
        store: None,
    },
    Family {
        name: "event-pipeline",
        exports: event_pipeline::EXPORTS,
        make: Make::Stateful(event_pipeline::instance),
        ports: event_pipeline::PORTS,
        module_state: &[],
        injected: event_pipeline::INJECTED,
        store: None,
    },
    Family {
        name: "bootstrap",
        exports: bootstrap::EXPORTS,
        make: Make::Stateless(bootstrap::call),
        ports: bootstrap::PORTS,
        module_state: &[],
        injected: bootstrap::INJECTED,
        store: None,
    },
    Family {
        name: "child-store",
        exports: child_store::EXPORTS,
        make: Make::Stateful(child_store::instance),
        ports: child_store::PORTS,
        module_state: &[],
        injected: child_store::INJECTED,
        store: None,
    },
    stateful("actionable-plan", actionable_plan::EXPORTS, actionable_plan::instance),
    stateful("plan-revisions", plan_revisions::EXPORTS, plan_revisions::instance),
    Family {
        name: "session-titles",
        exports: session_titles::EXPORTS,
        make: Make::Stateless(session_titles::call),
        ports: &[],
        module_state: &[],
        injected: &[],
        store: None,
    },
    pure("plan-indicator", plan_indicator::EXPORTS, plan_indicator::call),
    pure("plan-idle-settlement", plan_idle_settlement::EXPORTS, plan_idle_settlement::call),
    stateful(
        "plan-implementation-detection",
        plan_implementation_detection::EXPORTS,
        plan_implementation_detection::instance,
    ),
    Family {
        name: "plan-proposed-detection",
        exports: plan_proposed_detection::EXPORTS,
        make: Make::Stateful(plan_proposed_detection::instance),
        ports: &[],
        module_state: &[],
        injected: plan_proposed_detection::INJECTED,
        store: None,
    },
    Family {
        name: "plan-completion-detection",
        exports: plan_completion_detection::EXPORTS,
        make: Make::Stateful(plan_completion_detection::instance),
        ports: &[],
        module_state: &[],
        injected: plan_completion_detection::INJECTED,
        store: None,
    },
    Family {
        name: "turn-completion-detection",
        exports: turn_completion_detection::EXPORTS,
        make: Make::Stateless(turn_completion_detection::call),
        ports: &[],
        module_state: &[],
        injected: turn_completion_detection::INJECTED,
        store: None,
    },
    Family {
        name: "session-plan-selection",
        exports: session_plan_selection::EXPORTS,
        make: Make::Stateful(session_plan_selection::instance),
        ports: &[],
        module_state: &[],
        injected: session_plan_selection::INJECTED,
        store: None,
    },
    pure(
        "event-pipeline-connection-state",
        event_pipeline_connection_state::EXPORTS,
        event_pipeline_connection_state::call,
    ),
    pure(
        "subtask-parent-materialization",
        subtask_parent_materialization::EXPORTS,
        subtask_parent_materialization::call,
    ),
    pure(
        "session-assistant-activity",
        session_assistant_activity::EXPORTS,
        session_assistant_activity::call,
    ),
    Family {
        name: "session-selectors",
        exports: session_selectors::EXPORTS,
        make: Make::Stateful(session_selectors::instance),
        ports: &[],
        module_state: &[],
        injected: session_selectors::INJECTED,
        store: None,
    },
    Family {
        name: "eviction",
        exports: eviction::EXPORTS,
        make: Make::Stateless(eviction::call),
        ports: &[],
        module_state: &[],
        injected: eviction::INJECTED,
        store: None,
    },
    pure("session-cache", session_cache::EXPORTS, session_cache::call),
    pure("question-orphan", question_orphan::EXPORTS, question_orphan::call),
    Family {
        name: "subtask-agent",
        exports: subtask_agent::EXPORTS,
        make: Make::Stateful(subtask_agent::instance),
        ports: &[],
        module_state: &[],
        injected: subtask_agent::INJECTED,
        store: None,
    },
    pure("session-failure", session_failure::EXPORTS, session_failure::call),
    pure("execution-failure", execution_failure::EXPORTS, execution_failure::call),
    pure("provider-token-expired", provider_token_expired::EXPORTS, provider_token_expired::call),
    pure("session-worktree-contract", session_worktree_contract::EXPORTS, session_worktree_contract::call),
    stateful("user-message-history", user_message_history::EXPORTS, user_message_history::instance),
    pure("display-session", display_session::EXPORTS, display_session::call),
    pure("session-recency", session_recency::EXPORTS, session_recency::call),
    Family {
        name: "reconnect-recovery",
        exports: reconnect_recovery::EXPORTS,
        make: Make::Stateless(reconnect_recovery::call),
        ports: reconnect_recovery::PORTS,
        module_state: &[],
        injected: &[],
        store: None,
    },
    pure("session-children", session_children::EXPORTS, session_children::call),
    Family {
        name: "client-message-id",
        exports: client_message_id::EXPORTS,
        make: Make::Stateful(client_message_id::instance),
        ports: &[],
        module_state: &["lastTimestamp", "counter"],
        injected: &[],
        store: None,
    },
    Family {
        name: "provider-catalog-recovery",
        exports: provider_catalog_recovery::EXPORTS,
        make: Make::Stateful(provider_catalog_recovery::instance),
        ports: &[],
        module_state: &[],
        injected: provider_catalog_recovery::INJECTED,
        store: None,
    },
    Family {
        name: "integration-ui-events",
        exports: integration_ui_events::EXPORTS,
        make: Make::Stateful(integration_ui_events::instance),
        ports: &[],
        module_state: &[],
        injected: integration_ui_events::INJECTED,
        store: None,
    },
    store_family(
        "streaming",
        &["useStreamingStore", "settleStreamingSessions", "updateStreamingState"],
        &[],
        &[],
        streaming::instance,
    ),
    with_debug_port("pending-part-deltas", pending_part_deltas::EXPORTS, pending_part_deltas::call),
    store_family(
        "notification-store",
        &[
            "useNotificationStore",
            "hasUnresolvedSessionError",
            "reconcileSessionFailureNotifications",
            "appendNotification",
            "markSessionViewed",
            "markSessionsViewed",
            "markSessionCompletionsViewed",
        ],
        notification_store::PORTS,
        &["failureIndexList", "unresolvedFailureSessions"],
        notification_store::instance,
    ),
    Family {
        name: "session-prefetch-cache",
        exports: session_prefetch_cache::EXPORTS,
        make: Make::Stateful(session_prefetch_cache::instance),
        ports: &[],
        module_state: &["cache", "inflight", "rev", "nextRevision"],
        injected: &[],
        store: None,
    },
    Family {
        name: "session-history",
        exports: session_history::EXPORTS,
        make: Make::Stateful(session_history::instance),
        ports: session_history::PORTS,
        module_state: &[],
        injected: session_history::INJECTED,
        store: None,
    },
    Family {
        name: "session-materializer",
        exports: session_materializer::EXPORTS,
        make: Make::Stateful(session_materializer::instance),
        ports: &[],
        module_state: &["owner"],
        injected: session_materializer::INJECTED,
        store: None,
    },
    Family {
        name: "session-message-loader",
        exports: session_message_loader::EXPORTS,
        make: Make::Stateful(session_message_loader::instance),
        ports: session_message_loader::PORTS,
        module_state: &[],
        injected: session_message_loader::INJECTED,
        store: None,
    },
    Family {
        name: "message-pagination-store",
        exports: message_pagination_store::EXPORTS,
        make: Make::Stateful(message_pagination_store::instance),
        ports: &[],
        module_state: &["paginationStore", "inflight", "activeTokens", "nextToken"],
        injected: &[],
        store: None,
    },
    store_family(
        "primary-recovery-store",
        &["usePrimaryRecoveryStore", "hostOwnsPrimaryRecovery", "primaryRecoveryDefersToHost"],
        &[],
        &[],
        primary_recovery_store::instance,
    ),
    store_family(
        "provider-recovery-store",
        &["useProviderRecoveryStore", "providerRecoverySelector"],
        &[],
        &[],
        provider_recovery_store::instance,
    ),
    pure("synthetic", synthetic::EXPORTS, synthetic::call),
    store_family("feature-flags-store", &["useFeatureFlagsStore"], &[], &[], feature_flags_store::instance),
    store_family(
        "session-plan-file-store",
        &["useSessionPlanFileStore"],
        &[],
        &[],
        session_plan_file_store::instance,
    ),
    store_family(
        "todos-persist-store",
        &["useTodosPersistStore"],
        &["getSafeStorage"],
        &[],
        todos_persist_store::instance,
    ),
    store_family(
        "message-queue-store",
        &["useMessageQueueStore", "trackQueuedDispatch"],
        &["getSafeStorage", "updateDesktopSettings"],
        &["dispatches", "durableClaims"],
        message_queue_store::instance,
    ),
    store_family(
        "session-folders-store",
        &["useSessionFoldersStore"],
        &["getSafeStorage"],
        &["persistFoldersTimer", "persistCollapsedTimer", "pendingFoldersMap", "pendingCollapsedIds"],
        session_folders_store::instance,
    ),
    Family {
        name: "session-change-attribution",
        exports: session_change_attribution::EXPORTS,
        make: Make::Stateful(session_change_attribution::instance),
        ports: session_change_attribution::PORTS,
        module_state: &[],
        injected: &[],
        store: None,
    },
    store_family(
        "session-change-attribution-store",
        &[
            "useSessionChangeAttributionStore",
            "getSessionChangeAttributionKey",
            "reconcileSessionChangeAttribution",
            "clearSessionChangeAttribution",
            "clearDirectorySessionChangeAttributions",
        ],
        session_change_attribution::PORTS,
        &[],
        session_change_attribution_store::instance,
    ),
    store_family(
        "objective-verification-store",
        &["useObjectiveVerificationStore", "objectiveVerificationKey"],
        objective_verification_store::PORTS,
        &["pending", "sequence"],
        objective_verification_store::instance,
    ),
    stateful("model-context-capacity", model_context_capacity::EXPORTS, model_context_capacity::instance),
    Family {
        name: "context-usage",
        exports: context_usage::EXPORTS,
        make: Make::Stateless(context_usage::call),
        ports: &[],
        module_state: &[],
        injected: context_usage::INJECTED,
        store: None,
    },
    store_family(
        "provider-context-usage-store",
        &[
            "useProviderContextUsageStore",
            "getProviderContextUsageStoreKey",
            "refreshProviderContextUsage",
            "invalidateProviderContextUsageForCompaction",
            "clearAllProviderContextUsageForSession",
        ],
        provider_context_usage_store::PORTS,
        &["inFlight"],
        provider_context_usage_store::instance,
    ),
    Family {
        name: "session-tree-changes-store",
        exports: &[
            "useSessionTreeChangesStore",
            "getSessionTreeChangesKey",
            "setSessionTreeChangesFetcher",
            "setSessionTreeChangesDebounceForTests",
            "refreshSessionTreeChanges",
            "requestSessionTreeChangesRefresh",
            "observeSessionTreeActivity",
            "observeSessionTreeMembers",
            "subscribeSessionTreeChanges",
            "clearSessionTreeChanges",
            "clearDirectorySessionTreeChanges",
            "resetSessionTreeChanges",
            "resetSessionTreeChangesForTests",
        ],
        make: Make::Stateful(session_tree_changes_store::instance),
        ports: session_tree_changes_store::PORTS,
        module_state: session_tree_changes_store::BINDINGS,
        injected: &[Injected {
            entry: "setSessionTreeChangesFetcher",
            member: None,
            arg: 0,
            key: None,
            name: "fetcher",
            only_function: true,
            collections: false,
        }],
        store: Some("useSessionTreeChangesStore"),
    },
    store_family(
        "directory-store",
        &["useDirectoryStore"],
        directory_store::PORTS,
        &["cachedHomeDirectory"],
        directory_store::instance,
    ),
    store_family(
        "permission-store",
        &["usePermissionStore"],
        permission_store::PORTS,
        &["autoAcceptMirrorTailBySession"],
        permission_store::instance,
    ),
    store_family(
        "global-sessions-store",
        &[
            "useGlobalSessionsStore",
            "resolveGlobalSessionDirectory",
            "applyGlobalSessionLifecycleEvent",
            "captureGlobalSessionLifecycleRevision",
            "isGlobalSessionDeletionPending",
            "resetGlobalSessionLifecycleOverlayForTest",
            "beginGlobalSessionMembershipMutation",
            "settleGlobalSessionMembershipMutation",
            "queueGlobalSessionsRefreshAfterMutation",
            "ensureGlobalSessionsLoaded",
            "refreshGlobalSessions",
        ],
        global_sessions_store::PORTS,
        global_sessions_store::BINDINGS,
        global_sessions_store::instance,
    ),
    store_family(
        "projects-store",
        &[
            "useProjectsStore",
            "isIntegrateTempProjectPath",
            "normalizeGeneratedProjectLabels",
            "sortProjectsAlphabetically",
            "projectManagedAssignments",
        ],
        projects_store::PORTS,
        projects_store::BINDINGS,
        projects_store::instance,
    ),
    Family {
        name: "managed-orchestration-store",
        exports: &["useManagedOrchestrationStore", "createManagedOrchestrationStore"],
        make: Make::Stateful(managed_orchestration_store::instance),
        ports: managed_orchestration_store::PORTS,
        module_state: managed_orchestration_store::BINDINGS,
        injected: managed_orchestration_store::INJECTED,
        store: Some("useManagedOrchestrationStore"),
    },
    store_family(
        "context-store",
        &["useContextStore", "migratePersistedContextUsage"],
        context_store::PORTS,
        context_store::BINDINGS,
        context_store::instance,
    ),
    stateful("session-message-records", session_message_records::EXPORTS, session_message_records::instance),
    Family {
        name: "sync-context-handlers",
        exports: sync_context_handlers::EXPORTS,
        make: Make::Stateful(sync_context_handlers::instance),
        ports: sync_context_handlers::PORTS,
        module_state: &[],
        injected: sync_context_handlers::INJECTED,
        store: None,
    },
    Family {
        name: "transient-recovery",
        exports: transient_recovery::EXPORTS,
        make: Make::Stateless(transient_recovery::call),
        ports: &[],
        module_state: &[],
        injected: transient_recovery::INJECTED,
        store: None,
    },
    Family {
        name: "provider-stall-recovery",
        exports: provider_stall_recovery::EXPORTS,
        make: Make::Stateless(provider_stall_recovery::call),
        ports: provider_stall_recovery::PORTS,
        module_state: &[],
        injected: provider_stall_recovery::INJECTED,
        store: None,
    },
    Family {
        name: "long-running-tool-recovery",
        exports: long_running_tool_recovery::EXPORTS,
        make: Make::Stateless(long_running_tool_recovery::call),
        ports: &[],
        module_state: &[],
        injected: long_running_tool_recovery::INJECTED,
        store: None,
    },
    pure("managed-branches", managed_branches::EXPORTS, managed_branches::call),
    pure("message-text", message_text::EXPORTS, message_text::call),
    Family {
        name: "managed-task-dispatch",
        exports: managed_task_dispatch::EXPORTS,
        make: Make::Stateless(managed_task_dispatch::call),
        ports: &[],
        module_state: &[],
        injected: managed_task_dispatch::INJECTED,
        store: None,
    },
    Family {
        name: "pending-draft-worktree",
        exports: pending_draft_worktree::EXPORTS,
        make: Make::Stateful(pending_draft_worktree::instance),
        ports: &[],
        module_state: &["requests"],
        injected: &[],
        store: None,
    },
    pure("managed-branch-target", managed_branch_target::EXPORTS, managed_branch_target::call),
    Family {
        name: "session-actions",
        exports: session_actions::EXPORTS,
        make: Make::Stateful(session_actions::instance),
        ports: session_actions::PORTS,
        module_state: session_actions::BINDINGS,
        injected: session_actions::INJECTED,
        store: None,
    },
    store_family(
        "session-ui-store",
        session_ui_store::EXPORTS,
        session_ui_store::PORTS,
        session_ui_store::BINDINGS,
        session_ui_store::instance,
    ),
];

/// A store family (package C4): `exports` are the module's function exports, the store first (its API and actions are
/// reached through it); no injected port beyond the store's own (`updater`, `subscriber`, which the runner hands in).
const fn store_family(
    name: &'static str,
    exports: &'static [&'static str],
    ports: &'static [&'static str],
    module_state: &'static [&'static str],
    make: fn() -> Box<dyn Instance>,
) -> Family {
    Family {
        name,
        exports,
        make: Make::Stateful(make),
        ports,
        module_state,
        injected: &[],
        store: Some(exports[0]),
    }
}

/// A family with no port, no injected item and no store whose unit keeps module state (caches keyed by identity).
const fn stateful(name: &'static str, exports: &'static [&'static str], make: fn() -> Box<dyn Instance>) -> Family {
    Family {
        name,
        exports,
        make: Make::Stateful(make),
        ports: &[],
        module_state: &[],
        injected: &[],
        store: None,
    }
}

/// A family without module state whose one module port is the debug log `syncDebug` (`sync/debug.ts`).
const fn with_debug_port(name: &'static str, exports: &'static [&'static str], call: Call) -> Family {
    Family {
        name,
        exports,
        make: Make::Stateless(call),
        ports: &["syncDebug"],
        module_state: &[],
        injected: &[],
        store: None,
    }
}

/// The family of that name, if the engine implements it.
pub fn family(name: &str) -> Option<&'static Family> {
    FAMILIES.iter().chain(crate::toys::TOYS).find(|family| family.name == name)
}
