//! `packages/ui/src/sync/session-plan-selection.ts` (family `session-plan-selection`, package C11): a memoised selector
//! of a session's plan selection. `createSessionPlanSelectionSelector` hands out the selector, engine code the test
//! calls with state; the selector keeps its memo (the message list, the user parts it inspected, the recorded flag and
//! its last selection) in its closure, kept here by the function's identity. The caller's plan-mode record is the
//! injected port `isRecordedPlanMode` (when given; the default `() => false` is the module's own). actionablePlan
//! inlined (the exports it reaches keep no cache).

use std::collections::HashMap;

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Props, Value, get, get_opt, s, strict_equals, truthy};
use crate::plant;

use super::actionable_plan::{is_plan_mode_user_message, is_plan_selection_maintenance_message};
use super::turn_state::{at, index};
use super::{Injected, Instance, arg};

pub const EXPORTS: &[&str] = &["createSessionPlanSelectionSelector"];

pub const INJECTED: &[Injected] = &[Injected {
    entry: "createSessionPlanSelectionSelector",
    member: None,
    arg: 1,
    key: None,
    name: "isRecordedPlanMode",
    only_function: false,
    collections: false,
}];

/// What one selector closes over.
struct Selector {
    session_id: Value,
    /// The caller's record; `None`: the default `() => false`.
    is_recorded: Option<Value>,
    previous_messages: Value,
    observed: Vec<(Value, Value)>,
    previous_recorded: Value,
    previous_selection: Value,
}

/// The family's unit: the selectors its module handed out, by the function's identity.
#[derive(Default)]
pub struct SessionPlanSelection {
    selectors: HashMap<u64, Selector>,
}

impl Selector {
    fn recorded(&self, ctx: &mut Ctx<'_>, message_id: &Value) -> Js {
        match &self.is_recorded {
            Some(callback) => ctx.call(callback, std::slice::from_ref(message_id), "isRecordedPlanMode"),
            None => Ok(Value::Bool(false)),
        }
    }

    /// The selector: `(state) => SessionPlanSelection | null`.
    fn select(&mut self, ctx: &mut Ctx<'_>, state: &Value) -> Js {
        let messages = at(state, "message", &self.session_id, "state.message[sessionID]")?;
        let recorded = if plant::on("session-plan-selection-record-not-rechecked") {
            self.previous_recorded.clone()
        } else if truthy(&self.previous_selection) {
            let message_id = get(&self.previous_selection, "messageID", "previousSelection.messageID")?;
            self.recorded(ctx, &message_id)?
        } else {
            Value::Bool(false)
        };
        if strict_equals(&messages, &self.previous_messages)
            && strict_equals(&recorded, &self.previous_recorded)
            && !plant::on("session-plan-selection-memo-off")
        {
            let mut unchanged = true;
            for (message_id, parts) in &self.observed {
                if !strict_equals(&at(state, "part", message_id, "state.part[messageID]")?, parts) {
                    unchanged = false;
                    break;
                }
            }
            if unchanged {
                return Ok(self.previous_selection.clone());
            }
        }
        self.previous_messages = messages.clone();
        self.observed.clear();
        let length = get_opt(&messages, "length");
        let length = if length.is_nullish() { 0.0 } else { crate::js::to_number(&length) };
        let mut at_index = length - 1.0;
        while at_index >= 0.0 {
            let message = index(&messages, at_index, "messages[index]")?;
            at_index -= 1.0;
            if !get(&message, "role", "message.role")?.is_str("user") {
                continue;
            }
            let message_id = get(&message, "id", "message.id")?;
            let parts = at(state, "part", &message_id, "state.part[message.id]")?;
            self.observed.push((message_id.clone(), parts.clone()));
            if !truthy(&parts) && !plant::on("session-plan-selection-missing-parts-skipped") {
                break;
            }
            if !truthy(&parts) {
                continue;
            }
            if is_plan_selection_maintenance_message(&parts)? && !plant::on("session-plan-selection-maintenance-selects") {
                continue;
            }
            self.previous_recorded = self.recorded(ctx, &message_id)?;
            let recorded_flag = if plant::on("session-plan-selection-record-ignored") {
                Value::Bool(false)
            } else {
                self.previous_recorded.clone()
            };
            let enabled = is_plan_mode_user_message(&message, &parts, &recorded_flag)?;
            if truthy(&self.previous_selection)
                && strict_equals(&get_opt(&self.previous_selection, "messageID"), &message_id)
                && strict_equals(&get(&self.previous_selection, "enabled", "previousSelection.enabled")?, &Value::Bool(enabled))
                && !plant::on("session-plan-selection-selection-copied")
            {
                return Ok(self.previous_selection.clone());
            }
            self.previous_selection = Value::Object(Obj::object_from(vec![
                (s("messageID"), message_id),
                (s("enabled"), Value::Bool(enabled != plant::on("session-plan-selection-enabled-inverted"))),
            ]));
            return Ok(self.previous_selection.clone());
        }
        self.previous_recorded = Value::Bool(false);
        if !plant::on("session-plan-selection-stale-selection-kept") {
            self.previous_selection = Value::Null;
            return Ok(Value::Null);
        }
        Ok(self.previous_selection.clone())
    }
}

impl Instance for SessionPlanSelection {
    fn call(&mut self, _ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        if export != "createSessionPlanSelectionSelector" {
            return None;
        }
        // `isRecordedPlanMode = () => false`: the default for `undefined` only.
        let is_recorded = match arg(args, 1) {
            Value::Undefined => None,
            given => Some(given),
        };
        let made = Obj::new(Kind::Function { name: s(""), port: None }, Props::default());
        self.selectors.insert(
            made.id(),
            Selector {
                session_id: arg(args, 0),
                is_recorded,
                previous_messages: Value::Undefined,
                observed: Vec::new(),
                previous_recorded: Value::Bool(false),
                previous_selection: Value::Null,
            },
        );
        Some(Ok(Value::Object(made)))
    }

    fn invoke(&mut self, ctx: &mut Ctx<'_>, function: &Obj, args: &[Value]) -> Option<Js> {
        let selector = self.selectors.get_mut(&function.id())?;
        Some(selector.select(ctx, &arg(args, 0)))
    }

    fn owns(&self, function: &Obj) -> bool {
        self.selectors.contains_key(&function.id())
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn Instance> {
    Box::new(SessionPlanSelection::default())
}
