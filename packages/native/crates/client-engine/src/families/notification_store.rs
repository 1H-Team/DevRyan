//! `packages/ui/src/sync/notification-store.ts` (family `notification-store`, package C13): session turn-complete,
//! error and question notifications with their viewed state and an index of what is unseen per session and per
//! project, a zustand store; beside it a memo of the sessions with an unresolved failure (two `let` bindings). The Git
//! generation sessions are another module's state (a port). Inlined: actionablePlan's maintenance predicates,
//! message-order's chronology, session-failure's classification.
//!
//! Storage (package C16a): the module takes its safe storage once, while it loads (`getSafeStorage()`, an `atLoad`
//! port: a load call), and reads the persisted completions from it then (the initial list; a load call of the
//! storage's `getItem`). After each change it writes the list back inside a `try`: `removeItem` or `setItem` with the
//! list as JSON, port calls on that storage (effects of the step). A persisted list found at load would be pruned by
//! the clock with no case open, which no recording answers: the unit refuses it (the open fails). Every replayed case
//! starts from a seed.

use crate::ctx::Ctx;
use crate::js::{
    Js, Kind, Obj, Props, Proto, Str, Value, error, get, get_value_key_opt, iterate, json_stringify, s, spread_into, strict_equals, to_property_key, truthy,
};
use crate::plant;

use super::actionable_plan::{has_plan_implementation_request_part, is_plan_mode_instruction_part, is_plan_selection_maintenance_message};
use super::message_order::{array_items, compare_messages_chronologically, has_holes, present_items};
use super::projection::{greater_or_equal, numeric};
use super::session_failure::{describe_session_failure, session_failure_retry_at};
use super::store::{Callable, Core, StoreFamily, Unit, map_get_opt, map_set, new_map, new_set, read, record, set_add, set_has};

const MAX_NOTIFICATIONS: usize = 500;
const NOTIFICATION_TTL_MS: f64 = 1000.0 * 60.0 * 60.0 * 24.0 * 30.0;
const COMPLETION_NOTIFICATION_STORAGE_KEY: &str = "devryan:notification-completions:v1";

/// The port of the Git generation sessions (`lib/git/gitGenerationSessions.ts`) and the safe storage
/// (`stores/utils/safeStorage.ts`, called only while the module loads).
pub const PORTS: &[&str] = &["isGitGenerationSession", "getSafeStorage"];

/// The module: the failure memo beside the store, and the storage it took when it loaded.
pub struct NotificationStore {
    failure_index_list: Value,
    unresolved_failure_sessions: Value,
    /// `notificationStorage`: the port object the load call answered (`undefined` until the module loaded).
    storage: Value,
}

const ACTIONS: &[&str] = &[
    "append",
    "resolveErrors",
    "supersedeSessionErrors",
    "markSessionViewed",
    "markSessionsViewed",
    "markSessionCompletionsViewed",
    "removeSession",
    "markProjectViewed",
    "sessionUnseenCount",
    "sessionHasError",
    "sessionHasCompletion",
    "projectUnseenCount",
    "projectHasError",
];

/// A fresh plain object.
fn plain(props: Props) -> Value {
    Value::Object(Obj::new(Kind::Object(Proto::Object), props))
}

/// `{ ...source, key: value }`.
fn with_member(source: &Value, key: &str, value: Value) -> Value {
    let mut props = Props::default();
    spread_into(&mut props, source);
    props.set(s(key), value);
    plain(props)
}

/// The members of a list the module maps or filters (a hole, which no recorded list holds, is refused).
fn dense(list: &Value, method: &str) -> Js<Vec<Value>> {
    if has_holes(list) {
        return Err(error("TypeError", &format!("client-engine: {method} of an array with holes is not reproduced")));
    }
    array_items(list, method)
}

/// `pruneNotifications(list)`: the notifications of the last 30 days, the newest 500 of them (a clock read).
fn prune_notifications(ctx: &mut Ctx<'_>, list: &[Value]) -> Js<Vec<Value>> {
    let now = numeric(&ctx.date_now()?)?;
    let ttl = if plant::on("notification-ttl-one-day") {
        1000.0 * 60.0 * 60.0 * 24.0
    } else {
        NOTIFICATION_TTL_MS
    };
    let cutoff = Value::Number(now - ttl);
    let mut pruned = Vec::new();
    for notification in list {
        if greater_or_equal(&get(notification, "time", "n.time")?, &cutoff)? {
            pruned.push(notification.clone());
        }
    }
    if pruned.len() <= MAX_NOTIFICATIONS {
        return Ok(pruned);
    }
    let start = if plant::on("notification-keeps-oldest") {
        0
    } else {
        pruned.len() - MAX_NOTIFICATIONS
    };
    Ok(pruned[start..start + MAX_NOTIFICATIONS].to_vec())
}

/// `record[key] = (record[key] ?? 0) + 1` on an index record.
fn count(record_value: &Value, key: &Str) -> Js<()> {
    let current = get_value_key_opt(record_value, &Value::String(key.clone()))?;
    let next = crate::js::add(&if current.is_nullish() { Value::Number(0.0) } else { current }, &Value::Number(1.0))?;
    if let Value::Object(object) = record_value {
        crate::js::set(object, key.clone(), next);
    }
    Ok(())
}

fn flag(record_value: &Value, key: &Str) {
    if let Value::Object(object) = record_value {
        crate::js::set(object, key.clone(), Value::Bool(true));
    }
}

fn empty_scope() -> Value {
    record(&[
        ("unseenCount", record(&[])),
        ("unseenHasError", record(&[])),
        ("unseenHasCompletion", record(&[])),
    ])
}

/// `buildIndex(list)`.
fn build_index(list: &[Value]) -> Js<Value> {
    let (session, project) = (empty_scope(), empty_scope());
    for n in list {
        if truthy(&get(n, "viewed", "n.viewed")?) {
            continue;
        }
        let kind = get(n, "type", "n.type")?;
        for (scope, member) in [(&session, "session"), (&project, "directory")] {
            let owner = get(n, member, &format!("n.{member}"))?;
            if !truthy(&owner) || (member == "directory" && plant::on("notification-project-unindexed")) {
                continue;
            }
            let key = to_property_key(&owner)?;
            count(&get(scope, "unseenCount", "index.unseenCount")?, &key)?;
            if kind.is_str("error") && (!truthy(&get(n, "resolvedByMessageId", "n.resolvedByMessageId")?) || plant::on("notification-resolved-still-red")) {
                flag(&get(scope, "unseenHasError", "index.unseenHasError")?, &key);
            }
            if kind.is_str("turn-complete") {
                flag(&get(scope, "unseenHasCompletion", "index.unseenHasCompletion")?, &key);
            }
        }
    }
    Ok(record(&[("session", session), ("project", project)]))
}

/// `storedFailure(error, time)`: `{ ...describeSessionFailure(error), ...(retryAt === undefined ? {} : { retryAt }) }`.
fn stored_failure(error: &Value, time: &Value) -> Js {
    let retry_at = session_failure_retry_at(error, time)?;
    let (code, message) = describe_session_failure(error)?;
    let mut members = vec![("code", Value::str(&code)), ("message", Value::str(&message))];
    if !matches!(retry_at, Value::Undefined) && !plant::on("notification-persist-retry-dropped") {
        members.push(("retryAt", retry_at));
    }
    Ok(record(&members))
}

/// `persistCompletionNotifications(list)`: inside `try`, the questions filtered out, the rest pruned (a clock read)
/// and each error's failure reduced to its stored form; none left: `removeItem(key)`, else `setItem(key, JSON)` on the
/// module's storage (port effects). What throws is swallowed; a halt unwinds.
fn persist(ctx: &mut Ctx<'_>, storage: &Value, list: &[Value]) -> Js<()> {
    let attempt = |ctx: &mut Ctx<'_>| -> Js<()> {
        let mut kept = Vec::new();
        for notification in list {
            if !get(notification, "type", "notification.type")?.is_str("question") || plant::on("notification-persist-question-kept") {
                kept.push(notification.clone());
            }
        }
        let pruned = if plant::on("notification-persist-unpruned") {
            kept
        } else {
            prune_notifications(ctx, &kept)?
        };
        let mut completions = Vec::with_capacity(pruned.len());
        for notification in &pruned {
            if get(notification, "type", "notification.type")?.is_str("error") && !plant::on("notification-persist-failure-raw") {
                let error = get(notification, "error", "notification.error")?;
                let time = get(notification, "time", "notification.time")?;
                completions.push(with_member(notification, "error", stored_failure(&error, &time)?));
            } else {
                completions.push(notification.clone());
            }
        }
        let key = Value::str(COMPLETION_NOTIFICATION_STORAGE_KEY);
        if completions.is_empty() && !plant::on("notification-persist-empty-written") {
            let remove = ctx.member(storage, "removeItem", "notificationStorage.removeItem")?;
            ctx.call(&remove, &[key], "notificationStorage.removeItem")?;
            return Ok(());
        }
        let text = json_stringify(&Value::Object(Obj::array(completions)))?.map_or(Value::Undefined, Value::String);
        let set_item = ctx.member(storage, "setItem", "notificationStorage.setItem")?;
        ctx.call(&set_item, &[key, text], "notificationStorage.setItem")?;
        Ok(())
    };
    match attempt(ctx) {
        Err(thrown) if ctx.halted() => Err(thrown),
        _ => Ok(()),
    }
}

/// `set({ list: next, index: buildIndex(next) }); persistCompletionNotifications(next)`.
fn commit(unit: &mut Unit<NotificationStore>, ctx: &mut Ctx<'_>, next: Vec<Value>) -> Js<()> {
    let index = build_index(&next)?;
    let list = Value::Object(Obj::array(next.clone()));
    unit.core.set(ctx, record(&[("list", list), ("index", index)]), &Value::Undefined)?;
    let storage = unit.family.storage.clone();
    persist(ctx, &storage, &next)
}

/// `notification.messageId ?? (notification.type === "error" ? notification.failedUserMessageId : undefined)`.
fn attempt_of(notification: &Value) -> Js {
    let message_id = get(notification, "messageId", "notification.messageId")?;
    if !message_id.is_nullish() {
        return Ok(message_id);
    }
    if get(notification, "type", "notification.type")?.is_str("error") {
        get(notification, "failedUserMessageId", "notification.failedUserMessageId")
    } else {
        Ok(Value::Undefined)
    }
}

/// `describeSessionFailure(error).code`.
fn failure_code(error: &Value) -> Js<String> {
    Ok(describe_session_failure(error)?.0)
}

/// `Number.isFinite(value) && value > 0` (the checks the actions make of a time).
fn positive_finite(value: &Value) -> bool {
    matches!(value, Value::Number(number) if number.is_finite() && *number > 0.0)
}

impl NotificationStore {
    fn list(unit: &Unit<Self>, expression: &str) -> Js<Value> {
        read(&unit.core.state(), "list", expression)
    }

    /// `append(notification)`.
    fn append(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, notification: &Value) -> Js<()> {
        let session = get(notification, "session", "notification.session")?;
        if truthy(&session) && truthy(&ctx.port("isGitGenerationSession", std::slice::from_ref(&session))?) {
            return Ok(());
        }
        let current = Self::list(unit, "get().list")?;
        let attempt = attempt_of(notification)?;
        if truthy(&attempt) && truthy(&get(notification, "session", "notification.session")?) && !plant::on("notification-duplicates-kept") {
            let kind = get(notification, "type", "notification.type")?;
            for existing in present_items(&current, "current.some")? {
                let same = strict_equals(&get(&existing, "type", "existing.type")?, &kind)
                    && strict_equals(&get(&existing, "session", "existing.session")?, &session)
                    && strict_equals(&attempt_of(&existing)?, &attempt);
                if !same {
                    continue;
                }
                let existing_kind = get(&existing, "type", "existing.type")?;
                let codes_agree = !existing_kind.is_str("error")
                    || !kind.is_str("error")
                    || plant::on("notification-error-code-ignored")
                    || failure_code(&get(&existing, "error", "existing.error")?)? == failure_code(&get(notification, "error", "notification.error")?)?;
                if codes_agree {
                    return Ok(());
                }
            }
        }
        let mut combined = iterate(&current, "...current")?;
        combined.push(notification.clone());
        let next = prune_notifications(ctx, &combined)?;
        commit(unit, ctx, next)
    }

    /// `resolveErrors(errors, messageId, completedAt)`.
    fn resolve_errors(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, errors: &Value, message_id: &Value, completed_at: &Value) -> Js<()> {
        if !truthy(message_id) || !positive_finite(completed_at) || numeric(&get(errors, "length", "errors.length")?)? == 0.0 {
            return Ok(());
        }
        let captured = iterate(errors, "new Set(errors)")?;
        let current = Self::list(unit, "get().list")?;
        let mut changed = false;
        let mut next = Vec::new();
        for notification in dense(&current, "current.map")? {
            let skip = !get(&notification, "type", "notification.type")?.is_str("error")
                || truthy(&get(&notification, "resolvedByMessageId", "notification.resolvedByMessageId")?)
                || (!captured.iter().any(|known| crate::js::same_value_zero(known, &notification)) && !plant::on("notification-resolve-uncaptured"))
                || greater_or_equal(&get(&notification, "time", "notification.time")?, completed_at)?;
            if skip {
                next.push(notification);
                continue;
            }
            changed = true;
            next.push(with_member(&notification, "resolvedByMessageId", message_id.clone()));
        }
        if changed {
            commit(unit, ctx, next)?;
        }
        Ok(())
    }

    /// `supersedeSessionErrors(sessionId, userMessageId, createdAt, messages)`.
    fn supersede(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let arg = |index| super::arg(args, index);
        let (session_id, user_message_id, created_at, messages) = (arg(0), arg(1), arg(2), arg(3));
        if !truthy(&session_id) || !truthy(&user_message_id) || !positive_finite(&created_at) {
            return Ok(());
        }
        let current = Self::list(unit, "get().list")?;
        let mut changed = false;
        let mut next = Vec::new();
        for n in dense(&current, "current.map")? {
            let failed_user = get(&n, "failedUserMessageId", "notification.failedUserMessageId")?;
            if !get(&n, "type", "notification.type")?.is_str("error")
                || truthy(&get(&n, "resolvedByMessageId", "notification.resolvedByMessageId")?)
                || !strict_equals(&get(&n, "session", "notification.session")?, &session_id)
                || strict_equals(&failed_user, &user_message_id)
            {
                next.push(n);
                continue;
            }
            let message_id = get(&n, "messageId", "notification.messageId")?;
            let failed_message = if truthy(&message_id) {
                map_get_opt(&messages, &message_id, "messages")?
            } else {
                Value::Undefined
            };
            let failed_user_id = if failed_user.is_nullish() {
                if failed_message.is_nullish() {
                    Value::Undefined
                } else {
                    get(&failed_message, "parentID", "failedMessage?.parentID")?
                }
            } else {
                failed_user
            };
            if strict_equals(&failed_user_id, &user_message_id) {
                next.push(n);
                continue;
            }
            let created = |message: &Value, expression: &str| -> Js {
                if message.is_nullish() {
                    return Ok(Value::Undefined);
                }
                get(&get(message, "time", expression)?, "created", expression)
            };
            let mut failed_at = if truthy(&failed_user_id) {
                created(
                    &map_get_opt(&messages, &failed_user_id, "messages")?,
                    "messages?.get(failedUserId)?.time.created",
                )?
            } else {
                Value::Undefined
            };
            if failed_at.is_nullish() {
                failed_at = get(&n, "failedUserCreatedAt", "notification.failedUserCreatedAt")?;
            }
            if failed_at.is_nullish() && !plant::on("notification-message-time-ignored") {
                failed_at = created(&failed_message, "failedMessage?.time.created")?;
            }
            if matches!(failed_at, Value::Undefined) || !positive_finite(&failed_at) || greater_or_equal(&failed_at, &created_at)? {
                next.push(n);
                continue;
            }
            changed = true;
            next.push(with_member(&n, "resolvedByMessageId", user_message_id.clone()));
        }
        if changed {
            commit(unit, ctx, next)?;
        }
        Ok(())
    }

    /// `markSessionsViewed(sessionIds)`.
    fn mark_sessions_viewed(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_ids: &Value) -> Js<()> {
        let current = unit.core.state();
        let mut ids: Vec<Value> = Vec::new();
        for id in present_items(session_ids, "sessionIds.filter")? {
            if truthy(&id) && !ids.iter().any(|known| crate::js::same_value_zero(known, &id)) {
                ids.push(id);
            }
        }
        if ids.is_empty() {
            return Ok(());
        }
        let unseen = get(
            &get(&read(&current, "index", "current.index")?, "session", "current.index.session")?,
            "unseenCount",
            "current.index.session.unseenCount",
        )?;
        let mut has_unseen = false;
        for id in &ids {
            let seen = get_value_key_opt(&unseen, id)?;
            let seen = if seen.is_nullish() { Value::Number(0.0) } else { seen };
            if crate::js::less_than(&Value::Number(0.0), &seen)? {
                has_unseen = true;
                break;
            }
        }
        if !has_unseen && !plant::on("notification-viewed-always-written") {
            return Ok(());
        }
        let list = read(&current, "list", "current.list")?;
        let mut next = Vec::new();
        for n in dense(&list, "current.list.map")? {
            let session = get(&n, "session", "n.session")?;
            let hit = truthy(&session) && ids.iter().any(|known| crate::js::same_value_zero(known, &session)) && !truthy(&get(&n, "viewed", "n.viewed")?);
            next.push(if hit { with_member(&n, "viewed", Value::Bool(true)) } else { n });
        }
        commit(unit, ctx, next)
    }

    /// `markSessionCompletionsViewed(sessionId)`.
    fn mark_completions_viewed(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value) -> Js<()> {
        let current = unit.core.state();
        let completions = get(
            &get(&read(&current, "index", "current.index")?, "session", "current.index.session")?,
            "unseenHasCompletion",
            "current.index.session.unseenHasCompletion",
        )?;
        if !truthy(session_id) || !truthy(&get_value_key_opt(&completions, session_id)?) {
            return Ok(());
        }
        let list = read(&current, "list", "current.list")?;
        let mut next = Vec::new();
        for n in dense(&list, "current.list.map")? {
            let hit = strict_equals(&get(&n, "session", "n.session")?, session_id)
                && (get(&n, "type", "n.type")?.is_str("turn-complete") || plant::on("notification-completions-any-type"))
                && !truthy(&get(&n, "viewed", "n.viewed")?);
            next.push(if hit { with_member(&n, "viewed", Value::Bool(true)) } else { n });
        }
        commit(unit, ctx, next)
    }

    /// `removeSession(sessionId)`.
    fn remove_session(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value) -> Js<()> {
        if !truthy(session_id) {
            return Ok(());
        }
        let list = Self::list(unit, "current.list")?;
        let mut next = Vec::new();
        for n in present_items(&list, "current.list.filter")? {
            if !strict_equals(&get(&n, "session", "notification.session")?, session_id) || plant::on("notification-remove-kept") {
                next.push(n);
            }
        }
        if (next.len() as f64) == numeric(&get(&list, "length", "current.list.length")?)? {
            return Ok(());
        }
        commit(unit, ctx, next)
    }

    /// `markProjectViewed(directory)`.
    fn mark_project_viewed(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, directory: &Value) -> Js<()> {
        let current = unit.core.state();
        let unseen = get(
            &get(&read(&current, "index", "current.index")?, "project", "current.index.project")?,
            "unseenCount",
            "current.index.project.unseenCount",
        )?;
        let count = get_value_key_opt(&unseen, directory)?;
        let count = if count.is_nullish() { Value::Number(0.0) } else { count };
        if strict_equals(&count, &Value::Number(0.0)) {
            return Ok(());
        }
        let list = read(&current, "list", "current.list")?;
        let mut next = Vec::new();
        for n in dense(&list, "current.list.map")? {
            let hit = strict_equals(&get(&n, "directory", "n.directory")?, directory) && !truthy(&get(&n, "viewed", "n.viewed")?);
            next.push(if hit { with_member(&n, "viewed", Value::Bool(true)) } else { n });
        }
        commit(unit, ctx, next)
    }

    /// The selectors: `get().index.<scope>.<member>[key] ?? fallback`.
    fn select(unit: &Unit<Self>, scope: &str, member: &str, key: &Value, fallback: Value) -> Js {
        let index = read(&unit.core.state(), "index", "get().index")?;
        let table = get(&get(&index, scope, "get().index.scope")?, member, "get().index.scope.member")?;
        let found = get_value_key_opt(&table, key)?;
        Ok(if found.is_nullish() { fallback } else { found })
    }

    /// `hasUnresolvedSessionError(sessionId)`: the memo rebuilt when the list changed identity.
    fn has_unresolved(unit: &mut Unit<Self>, session_id: &Value) -> Js<bool> {
        let list = Self::list(unit, "useNotificationStore.getState().list")?;
        if !strict_equals(&list, &unit.family.failure_index_list) || plant::on("notification-memo-always-rebuilt") {
            let mut sessions = Vec::new();
            for n in present_items(&list, "list.flatMap")? {
                if get(&n, "type", "notification.type")?.is_str("error") && !truthy(&get(&n, "resolvedByMessageId", "notification.resolvedByMessageId")?) {
                    let session = get(&n, "session", "notification.session")?;
                    if truthy(&session) {
                        sessions.push(session);
                    }
                }
            }
            let set = new_set();
            for session in sessions {
                set_add(&set, session, "unresolvedFailureSessions")?;
            }
            if !plant::on("notification-memo-stale") {
                unit.family.failure_index_list = list;
                unit.family.unresolved_failure_sessions = set;
            }
        }
        set_has(&unit.family.unresolved_failure_sessions, session_id, "unresolvedFailureSessions")
    }

    /// `reconcileSessionFailureNotifications(sessionId, records)`.
    fn reconcile(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value, records: &Value) -> Js<()> {
        let notifications = unit.core.state();
        if !Self::has_unresolved(unit, session_id)? {
            return Ok(());
        }
        let mut latest = Value::Undefined;
        let items = iterate(records, "records")?;
        for item in &items {
            let info = get(item, "info", "{ info, parts }")?;
            let parts = get(item, "parts", "{ info, parts }")?;
            if !strict_equals(&get(&info, "sessionID", "info.sessionID")?, session_id)
                || !get(&info, "role", "info.role")?.is_str("user")
                || !truthy(&parts)
                || is_plan_selection_maintenance_message(&parts)?
            {
                continue;
            }
            if numeric(&get(&parts, "length", "parts.length")?)? > 0.0 && !plant::on("notification-synthetic-counts") {
                let mut all_synthetic = true;
                for part in present_items(&parts, "parts.every")? {
                    if !(get(&part, "type", "part.type")?.is_str("text") && strict_equals(&get(&part, "synthetic", "part.synthetic")?, &Value::Bool(true))) {
                        all_synthetic = false;
                        break;
                    }
                }
                if all_synthetic {
                    let mut instruction = false;
                    for part in present_items(&parts, "parts.some")? {
                        if is_plan_mode_instruction_part(&part)? {
                            instruction = true;
                            break;
                        }
                    }
                    if !instruction && !has_plan_implementation_request_part(&parts)? {
                        continue;
                    }
                }
            }
            if !truthy(&latest) || compare_messages_chronologically(&latest, &info)? < 0.0 {
                latest = info;
            }
        }
        if !truthy(&latest) {
            return Ok(());
        }
        let messages = new_map();
        for item in present_items(records, "records.map")? {
            let info = get(&item, "info", "{ info }")?;
            map_set(&messages, get(&info, "id", "info.id")?, info, "new Map")?;
        }
        let created = get(&get(&latest, "time", "latest.time")?, "created", "latest.time.created")?;
        let args = [session_id.clone(), get(&latest, "id", "latest.id")?, created, messages];
        let supersede = get(&notifications, "supersedeSessionErrors", "notifications.supersedeSessionErrors")?;
        match &supersede {
            Value::Object(function) => match unit.invoke(ctx, function, &args) {
                Some(result) => result.map(|_| ()),
                None => ctx.call(&supersede, &args, "notifications.supersedeSessionErrors").map(|_| ()),
            },
            _ => ctx.call(&supersede, &args, "notifications.supersedeSessionErrors").map(|_| ()),
        }
    }
}

impl StoreFamily for NotificationStore {
    const STORE: &'static str = "useNotificationStore";
    const EXPORTS: &'static [&'static str] = &[
        "hasUnresolvedSessionError",
        "reconcileSessionFailureNotifications",
        "appendNotification",
        "markSessionViewed",
        "markSessionsViewed",
        "markSessionCompletionsViewed",
    ];
    const BINDINGS: &'static [&'static str] = &["failureIndexList", "unresolvedFailureSessions"];
    const LET_BINDINGS: &'static [&'static str] = &["failureIndexList", "unresolvedFailureSessions"];

    fn load(core: &mut Core) -> Self {
        let mut members: Vec<(&str, Value)> = vec![("list", Value::Object(Obj::array(Vec::new())))];
        members.push(("index", build_index(&[]).unwrap_or(Value::Undefined)));
        for action in ACTIONS {
            members.push((action, core.action(action, action)));
        }
        core.init(record(&members));
        NotificationStore {
            failure_index_list: Value::Undefined,
            unresolved_failure_sessions: new_set(),
            storage: Value::Undefined,
        }
    }

    const LOADS_THROUGH_PORTS: bool = true;

    /// `const notificationStorage = getSafeStorage()`, then `readPersistedCompletionNotifications()`: inside `try`, the
    /// storage's `getItem(key)`; nothing stored (or a throw) leaves the list empty. A stored list would be parsed and
    /// pruned by the clock while no case is open, which no recording answers: refused.
    fn loaded(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<()> {
        let storage = ctx.port("getSafeStorage", &[])?;
        unit.family.storage = storage.clone();
        let read = |ctx: &mut Ctx<'_>| -> Js {
            let get_item = ctx.member(&storage, "getItem", "notificationStorage.getItem")?;
            ctx.call(&get_item, &[Value::str(COMPLETION_NOTIFICATION_STORAGE_KEY)], "notificationStorage.getItem")
        };
        match read(ctx) {
            Err(thrown) if ctx.halted() => Err(thrown),
            Err(_) => Ok(()),
            Ok(raw) if !truthy(&raw) => Ok(()),
            Ok(_) => Err(ctx.refuse("a persisted notification list while the module loads, which its prune reads the clock for with no case open".into())),
        }
    }

    fn bindings(&self) -> Vec<Value> {
        vec![self.failure_index_list.clone(), self.unresolved_failure_sessions.clone()]
    }

    fn assign(&mut self, name: &str, value: Value) {
        match name {
            "failureIndexList" => self.failure_index_list = value,
            "unresolvedFailureSessions" => self.unresolved_failure_sessions = value,
            _ => {}
        }
    }

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let first = super::arg(args, 0);
        let undefined = |result: Js<()>| result.map(|()| Value::Undefined);
        match callable {
            Callable::Action("append") => undefined(Self::append(unit, ctx, &first)),
            Callable::Action("resolveErrors") => undefined(Self::resolve_errors(unit, ctx, &first, &super::arg(args, 1), &super::arg(args, 2))),
            Callable::Action("supersedeSessionErrors") => undefined(Self::supersede(unit, ctx, args)),
            Callable::Action("markSessionViewed") => {
                let ids = Value::Object(Obj::array(vec![first]));
                unit.call_state(ctx, "markSessionsViewed", &[ids], "get().markSessionsViewed")
                    .map(|_| Value::Undefined)
            }
            Callable::Action("markSessionsViewed") => undefined(Self::mark_sessions_viewed(unit, ctx, &first)),
            Callable::Action("markSessionCompletionsViewed") => undefined(Self::mark_completions_viewed(unit, ctx, &first)),
            Callable::Action("removeSession") => undefined(Self::remove_session(unit, ctx, &first)),
            Callable::Action("markProjectViewed") => undefined(Self::mark_project_viewed(unit, ctx, &first)),
            Callable::Action("sessionUnseenCount") => Self::select(unit, "session", "unseenCount", &first, Value::Number(0.0)),
            Callable::Action("sessionHasError") => Self::select(unit, "session", "unseenHasError", &first, Value::Bool(false)),
            Callable::Action("sessionHasCompletion") => Self::select(unit, "session", "unseenHasCompletion", &first, Value::Bool(false)),
            Callable::Action("projectUnseenCount") => Self::select(unit, "project", "unseenCount", &first, Value::Number(0.0)),
            Callable::Action("projectHasError") => Self::select(unit, "project", "unseenHasError", &first, Value::Bool(false)),
            Callable::Export("hasUnresolvedSessionError") => Self::has_unresolved(unit, &first).map(Value::Bool),
            Callable::Export("reconcileSessionFailureNotifications") => undefined(Self::reconcile(unit, ctx, &first, &super::arg(args, 1))),
            Callable::Export("appendNotification") => unit
                .call_state(ctx, "append", &[first], "useNotificationStore.getState().append")
                .map(|_| Value::Undefined),
            Callable::Export("markSessionViewed") => unit
                .call_state(ctx, "markSessionViewed", &[first], "useNotificationStore.getState().markSessionViewed")
                .map(|_| Value::Undefined),
            Callable::Export("markSessionsViewed") => unit
                .call_state(ctx, "markSessionsViewed", &[first], "useNotificationStore.getState().markSessionsViewed")
                .map(|_| Value::Undefined),
            Callable::Export("markSessionCompletionsViewed") => unit
                .call_state(
                    ctx,
                    "markSessionCompletionsViewed",
                    &[first],
                    "useNotificationStore.getState().markSessionCompletionsViewed",
                )
                .map(|_| Value::Undefined),
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<NotificationStore>::load())
}
