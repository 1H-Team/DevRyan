//! The designer's primary step budget (`scheduler.js:1303-1309`,
//! `4210-4281`): the control method `readPrimaryStepBudget`, and the members
//! `acceptPrimaryPrompt`, `recordPrimaryStep` and
//! `claimPrimaryStepBudgetWarning` with the notice
//! (`designer-step-budget.js`). Every await is marked `// await
//! scheduler.js:N`.

use std::rc::Rc;

use devryan_js_layer::jobs::{Resolution, async_fn};
use devryan_js_layer::js::{JsStr, number_to_string};

use super::{Op, P, Sched, done, is_terminal, js_max, js_str, num, with};
use crate::value::V;

/// `DESIGNER_PRIMARY_STEP_WARNING`, `DESIGNER_PRIMARY_STEP_EMERGENCY` (designer-step-budget.js:1-2).
const WARNING: usize = 180;
const EMERGENCY: usize = 260;

/// `typeof value === 'string' && /^[A-Za-z0-9_:-]{1,256}$/.test(value)`.
fn identifier(value: &V) -> bool {
    match value {
        V::Str(text) => {
            let units = text.units();
            !units.is_empty()
                && units.len() <= 256
                && units
                    .iter()
                    .all(|&unit| unit < 0x80 && ((unit as u8).is_ascii_alphanumeric() || b"_:-".contains(&(unit as u8))))
        }
        _ => false,
    }
}

/// `Number.isFinite(value)`.
fn finite(value: &V) -> bool {
    matches!(value, V::Num(n) if n.is_finite())
}

/// `a < b` of two numbers (false when either is not one, as for a NaN).
fn less(a: &V, b: &V) -> bool {
    matches!((a, b), (V::Num(a), V::Num(b)) if a < b)
}

impl Sched {
    /// The task an `input.taskId` names (`tasks.get(input.taskId)`).
    fn input_task(&self, input: &V) -> Option<V> {
        let id = input.get_opt("taskId");
        if matches!(id, V::Str(_)) {
            self.tasks.borrow().get(&js_str(&id))
        } else {
            None
        }
    }

    /// The guard the three members share: a designer's live task of this lease, child session and directory, not
    /// being removed or cancelled; `statuses` the ones it may have.
    fn designer_task_open(&self, task: &V, input: &V, statuses: &[&str]) -> bool {
        task.get("agent").is_str("designer")
            && !task.get("readOnly").truthy()
            && statuses.iter().any(|status| task.get("status").is_str(status))
            && task.get("leaseToken").same(&input.get_opt("leaseToken"))
            && task.get("childSessionId").same(&input.get_opt("sessionId"))
            && task.get("directory").same(&input.get_opt("directory"))
            && !self.removal_held(task)
            && !self.cancellation_promises.borrow().has(&super::task_id(task))
    }

    /// The control method `readPrimaryStepBudget()` (scheduler.js:1303-1309).
    pub(super) fn read_primary_step_budget(self: &Rc<Self>, id: JsStr, lease: V) -> P {
        let s = self.clone();
        async_fn(async move {
            let task = if s.uncommitted_read.get() {
                let wanted = V::Str(id.clone());
                s.committed_read_state
                    .borrow()
                    .get("tasks")
                    .items()
                    .into_iter()
                    .find(|task| task.get("taskId").same(&wanted))
            } else {
                s.tasks.borrow().get(&id)
            };
            let Some(task) = task else { return done(V::Null) };
            if !task.get("leaseToken").same(&lease) || is_terminal(&task) {
                return done(V::Null);
            }
            let budget = task.get("primaryStepBudget");
            let (used, user, accepted) = if budget.is_nullish() {
                (V::Num(0.0), V::Null, V::array(Vec::new()))
            } else {
                let user = budget.get("userMessageID");
                (
                    V::Num(budget.get("assistantMessageIDs").items().len() as f64),
                    if user.is_nullish() { V::Null } else { user },
                    V::array(budget.get("acceptedPrompts").items().iter().map(|prompt| prompt.get("userMessageID")).collect()),
                )
            };
            done(V::object(vec![
                ("usedSteps", used),
                ("userMessageID", user),
                ("acceptedUserMessageIDs", accepted),
            ]))
        })
    }

    /// The member `acceptPrimaryPrompt(input)` (scheduler.js:4210-4235).
    pub(super) fn accept_primary_prompt(self: &Rc<Self>, input: V) -> P {
        let s = self.clone();
        async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:4211
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let Some(task) = inner.input_task(&input) else { return done(V::Null) };
                    let created = input.get_opt("createdAt");
                    let user = input.get_opt("userMessageId");
                    if !inner.designer_task_open(&task, &input, &["starting", "running"])
                        || !finite(&created)
                        || less(&created, &task.get("createdAt"))
                        || !identifier(&user)
                    {
                        return done(V::Null);
                    }
                    let budget = task.get("primaryStepBudget");
                    let budget = if budget.is_nullish() {
                        V::object(vec![
                            ("acceptedPrompts", V::array(Vec::new())),
                            ("userMessageID", V::Null),
                            ("assistantMessageIDs", V::array(Vec::new())),
                            ("warningClaimedAt", V::Null),
                        ])
                    } else {
                        budget
                    };
                    let prompts = budget.get("acceptedPrompts").items();
                    if prompts.iter().any(|prompt| prompt.get("userMessageID").same(&user)) {
                        return done(V::Bool(true));
                    }
                    let retired = budget.get("retiredPromptThrough");
                    if prompts.iter().any(|prompt| less(&created, &prompt.get("createdAt"))) || !matches!(retired, V::Undef) && !less(&retired, &created) {
                        return done(V::Null);
                    }
                    let mut accepted = prompts.clone();
                    accepted.push(V::object(vec![("userMessageID", user.clone()), ("createdAt", created.clone())]));
                    // Keep the active prompt plus bounded future and recent acceptances (scheduler.js:4224-4227).
                    let mut retired = retired;
                    while accepted.len() > 32 {
                        let current = budget.get("userMessageID");
                        // `splice(findIndex(…), 1)`: an index of -1 takes the last one.
                        let at = accepted
                            .iter()
                            .position(|prompt| !prompt.get("userMessageID").same(&current))
                            .unwrap_or(accepted.len() - 1);
                        let removed = accepted.remove(at);
                        let through = if retired.is_nullish() { 0.0 } else { num(&retired, "retiredPromptThrough") };
                        retired = V::Num(js_max(through, num(&removed.get("createdAt"), "createdAt")));
                    }
                    let mut changes = vec![("acceptedPrompts", V::array(accepted.clone()))];
                    if !matches!(retired, V::Undef) {
                        changes.push(("retiredPromptThrough", retired));
                    }
                    let parents = budget.get("maintenanceParents");
                    if parents.truthy() {
                        let kept: Vec<V> = parents
                            .items()
                            .into_iter()
                            .filter(|parent| accepted.iter().any(|prompt| prompt.get("userMessageID").same(&parent.get("userMessageID"))))
                            .collect();
                        changes.push(("maintenanceParents", V::array(kept)));
                    }
                    let next = with(&task, vec![("primaryStepBudget", with(&budget, changes))]);
                    inner.commit_task_update_locked(task, next, true).await?; // await scheduler.js:4231
                    done(V::Bool(true))
                }))
            });
            Ok(Resolution::Promise(s.run_exclusive(operation)?))
        })
    }

    /// The member `recordPrimaryStep(input)` (scheduler.js:4237-4267).
    pub(super) fn record_primary_step(self: &Rc<Self>, input: V) -> P {
        let s = self.clone();
        async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:4238
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let Some(task) = inner.input_task(&input) else { return done(V::Null) };
                    let created = input.get_opt("createdAt");
                    let message = input.get_opt("messageId");
                    if !inner.designer_task_open(&task, &input, &["starting", "running"])
                        || !finite(&created)
                        || less(&created, &task.get("createdAt"))
                        || !identifier(&message)
                    {
                        return done(V::Null);
                    }
                    let budget = task.get("primaryStepBudget");
                    if !budget.truthy() {
                        return done(V::Null);
                    }
                    let user = input.get_opt("userMessageId");
                    let prompts = budget.get("acceptedPrompts").items();
                    let index_of = |id: &V| {
                        prompts
                            .iter()
                            .position(|prompt| prompt.get("userMessageID").same(id))
                            .map_or(-1, |at| at as i64)
                    };
                    let prompt_index = index_of(&user);
                    let current_index = index_of(&budget.get("userMessageID"));
                    if prompt_index < 0 || prompt_index < current_index {
                        return done(V::Null);
                    }
                    let budget = if budget.get("userMessageID").same(&user) {
                        budget
                    } else {
                        with(
                            &budget,
                            vec![
                                ("userMessageID", user.clone()),
                                ("assistantMessageIDs", V::array(Vec::new())),
                                ("warningClaimedAt", V::Null),
                            ],
                        )
                    };
                    let history = input.get_opt("historicalSteps");
                    let history = if history.is_nullish() { V::array(Vec::new()) } else { history };
                    let steps = history.items();
                    let parent = input.get_opt("maintenanceParentId");
                    if !history.is_array()
                        || steps.len() > EMERGENCY
                        || steps.iter().any(|step| {
                            !step.truthy()
                                || !identifier(&step.get_opt("messageId"))
                                || !finite(&step.get_opt("createdAt"))
                                || less(&step.get_opt("createdAt"), &task.get("createdAt"))
                        })
                        || !matches!(parent, V::Undef) && !identifier(&parent)
                    {
                        return done(V::Null);
                    }
                    let held = budget.get("assistantMessageIDs").items();
                    let mut ids: Vec<V> = Vec::new();
                    for id in held
                        .iter()
                        .cloned()
                        .chain(steps.iter().map(|step| step.get("messageId")))
                        .chain([message.clone()])
                    {
                        if !ids.iter().any(|known| known.same(&id)) {
                            ids.push(id);
                        }
                    }
                    ids.truncate(EMERGENCY);
                    // scheduler.js:4258-4260
                    let held_parents = budget.get("maintenanceParents");
                    let parents = if parent.truthy() {
                        let mut list: Vec<V> = if held_parents.is_nullish() { Vec::new() } else { held_parents.items() };
                        list.retain(|known| !known.get("parentID").same(&parent));
                        list.push(V::object(vec![("parentID", parent.clone()), ("userMessageID", user.clone())]));
                        let from = list.len().saturating_sub(32);
                        V::array(list.split_off(from))
                    } else {
                        held_parents.clone()
                    };
                    let same_parents = parents.same(&held_parents);
                    let used = V::Num(ids.len() as f64);
                    if ids.len() == held.len() && same_parents {
                        return done(V::object(vec![("usedSteps", used)]));
                    }
                    let mut changes = vec![("assistantMessageIDs", V::array(ids))];
                    if parents.truthy() {
                        changes.push(("maintenanceParents", parents));
                    }
                    let next = with(&task, vec![("primaryStepBudget", with(&budget, changes))]);
                    inner.commit_task_update_locked(task, next, true).await?; // await scheduler.js:4265
                    done(V::object(vec![("usedSteps", used)]))
                }))
            });
            Ok(Resolution::Promise(s.run_exclusive(operation)?))
        })
    }

    /// The member `claimPrimaryStepBudgetWarning(input)` (scheduler.js:4269-4281), with `designerStepBudgetNotice`.
    pub(super) fn claim_primary_step_budget_warning(self: &Rc<Self>, input: V) -> P {
        let s = self.clone();
        async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:4270
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let Some(task) = inner.input_task(&input) else { return done(V::Null) };
                    let budget = task.get("primaryStepBudget");
                    let message = input.get_opt("messageId");
                    let ids = budget.get("assistantMessageIDs").items();
                    if !inner.designer_task_open(&task, &input, &["running"])
                        || !budget.truthy()
                        || !ids.iter().any(|id| id.same(&message))
                        || ids.len() < WARNING
                        || !matches!(budget.get("warningClaimedAt"), V::Null)
                    {
                        return done(V::Null);
                    }
                    let claimed = V::Num(inner.now()?);
                    let next = with(&task, vec![("primaryStepBudget", with(&budget, vec![("warningClaimedAt", claimed)]))]);
                    inner.commit_task_update_locked(task.clone(), next, true).await?; // await scheduler.js:4278
                    let used = ids.len() as f64;
                    let notice = V::object(vec![
                        ("code", V::str("designer_step_budget_warning")),
                        ("attempt", task.get("attempt")),
                        ("usedSteps", V::Num(used)),
                        ("limit", V::Num(EMERGENCY as f64)),
                        (
                            "message",
                            V::str(&format!(
                                "Designer has used {} primary steps for this accepted prompt. Finish the assigned work and run its exact required checks; avoid further broad discovery. The native prompt cap is 240 steps and the emergency stop is {EMERGENCY}. Report remaining blockers honestly.",
                                number_to_string(used)
                            )),
                        ),
                    ]);
                    done(V::object(vec![("notice", notice)]))
                }))
            });
            Ok(Resolution::Promise(s.run_exclusive(operation)?))
        })
    }
}
