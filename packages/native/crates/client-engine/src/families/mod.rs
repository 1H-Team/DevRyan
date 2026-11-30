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

pub mod global_sync_store;
pub mod input_store;
pub mod live_aggregate;
pub mod materialization;
pub mod message_fetch;
pub mod message_order;
pub mod native_cursor_text;
pub mod optimistic;
pub mod part_delta;
pub mod reducer;
pub mod revert_transactions;
pub mod sanitize;
pub mod selection_store;
pub mod session_diff_stats;
pub mod session_record;
pub mod session_working;
pub mod session_worktree_store;
pub mod store;
pub mod tool_output;
pub mod tool_status;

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

/// An injected port: the function an entry's argument holds (at `key` of the object at `arg`) is the port `name`.
#[derive(Debug, PartialEq, Eq)]
pub struct Injected {
    pub entry: &'static str,
    pub arg: usize,
    pub key: &'static str,
    pub name: &'static str,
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
