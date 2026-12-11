//! `packages/ui/src/stores/usePrimaryRecoveryStore.ts` (family `primary-recovery-store`, package C14): the host's
//! primary recovery snapshot per session, a zustand store whose one action `accept(sessionID, value)` validates the
//! value with the module's zod schema (`primaryRecoverySchema.safeParse`), drops a stale projection, keeps the retained
//! input on a partial snapshot, skips a snapshot equal by `JSON.stringify`, and bounds the map (256 sessions, 1 MiB of
//! JSON). `hostOwnsPrimaryRecovery(sessionID)` reads the store.
//!
//! The schema is written by hand after zod 4.6.5 (`v4/core/schemas.js`, the parse path `safeParse` takes): an object
//! is `typeof "object"`, not `null`, not an array; its output is a fresh object with the shape's keys in shape order
//! (unknown keys stripped), an optional key absent from the input left out and one present with `undefined` kept; a
//! required key must be present and valid; `z.number()` is a finite number, `.int()` a safe integer; `z.string().max(n)`
//! counts UTF-16 units; `z.literal` and `z.enum` compare by SameValueZero; `.nullable()` passes `null`; an array is a
//! fresh array of its parsed items. Only success or failure is observable (`accept` returns before any write on
//! failure), so no issue is built. `primaryRecoveryDefersToHost` (no judged case) refuses.

use crate::ctx::Ctx;
use crate::js::regex::Literal;
use crate::js::{
    Js, Kind, Obj, Props, Proto, Value, get, get_value_key_opt, has_property, json_stringify, own_keys, s, spread_into, strict_equals, to_property_key, truthy,
};
use crate::plant;

use super::store::{Callable, Core, StoreFamily, Unit, read, record};

pub struct PrimaryRecoveryStore;

static INPUT_HASH: Literal = Literal::new(r"^[a-f0-9]{64}$", "");

/// One schema of the module's zod tree.
enum Schema {
    /// `z.string()` with an optional `.max(n)` and an optional `.regex(INPUT_HASH)`.
    Str {
        max: Option<usize>,
        hash: bool,
    },
    /// `z.number()`, with `.int()` and its bounds (`min`, `max` inclusive; `positive`: greater than 0).
    Num {
        int: bool,
        min: Option<f64>,
        max: Option<f64>,
        positive: bool,
    },
    Bool,
    /// `z.literal(value)` / `z.enum([...])`: one of these values.
    OneOf(&'static [Lit]),
    Nullable(&'static Schema),
    /// `.optional()` (only meaningful as an object member).
    Optional(&'static Schema),
    /// `z.union([...])`: the first option that parses.
    Union(&'static [Schema]),
    Object(&'static [(&'static str, Schema)]),
    /// `z.array(item).max(n)`.
    Array(&'static Schema, usize),
}

#[derive(Clone, Copy)]
enum Lit {
    Text(&'static str),
    Number(f64),
    Bool(bool),
}

use Schema::{Bool, Nullable, Num, OneOf, Optional};

const LABEL: Schema = Schema::Str { max: Some(256), hash: false };
const NULL_LABEL: Schema = Nullable(&LABEL);
const HASH: Schema = Schema::Str { max: None, hash: true };

const DESCRIPTOR: &[(&str, Schema)] = &[
    ("messageID", LABEL),
    ("payloadHash", HASH),
    (
        "type",
        OneOf(&[Lit::Text("user"), Lit::Text("synthetic"), Lit::Text("compaction"), Lit::Text("move")]),
    ),
    ("delivery", OneOf(&[Lit::Text("queue"), Lit::Text("steer")])),
    ("location", OneOf(&[Lit::Text("queued"), Lit::Text("promoted")])),
    ("preview", Schema::Str { max: Some(160), hash: false }),
    (
        "attachmentCount",
        Num {
            int: true,
            min: Some(0.0),
            max: Some(128.0),
            positive: false,
        },
    ),
    ("canResume", Bool),
    ("canDiscard", Bool),
    ("reason", NULL_LABEL),
];

const RECORD: &[(&str, Schema)] = &[
    ("sessionID", LABEL),
    ("anchorID", LABEL),
    ("failedID", NULL_LABEL),
    ("recoveryID", NULL_LABEL),
    (
        "state",
        OneOf(&[
            Lit::Text("observing"),
            Lit::Text("stopping"),
            Lit::Text("reconciling"),
            Lit::Text("recovery_reserved"),
            Lit::Text("recovering"),
            Lit::Text("completed"),
            Lit::Text("needs_attention"),
            Lit::Text("cancelled"),
            Lit::Text("superseded"),
        ]),
    ),
    (
        "revision",
        Num {
            int: true,
            min: None,
            max: None,
            positive: true,
        },
    ),
    (
        "attemptCount",
        Num {
            int: true,
            min: Some(0.0),
            max: Some(1.0),
            positive: false,
        },
    ),
    ("maxAttempts", OneOf(&[Lit::Number(1.0)])),
    ("readOnly", Bool),
    ("providerID", LABEL),
    ("modelID", LABEL),
    ("agent", LABEL),
    ("variant", NULL_LABEL),
    ("reason", NULL_LABEL),
    (
        "updatedAt",
        Num {
            int: false,
            min: None,
            max: None,
            positive: false,
        },
    ),
    ("failureObserved", Optional(&Bool)),
    ("collectionIssue", Optional(&Nullable(&Schema::Object(&[("taskId", LABEL), ("code", LABEL)])))),
    (
        "failureKind",
        Optional(&Nullable(&OneOf(&[
            Lit::Text("provider_transport"),
            Lit::Text("provider_usage_limit"),
            Lit::Text("provider_authentication"),
            Lit::Text("provider_prompt_rejected"),
            Lit::Text("model_unavailable"),
            Lit::Text("deadline_exceeded"),
        ]))),
    ),
];

const SNAPSHOT: &[(&str, Schema)] = &[
    ("schemaVersion", OneOf(&[Lit::Number(1.0)])),
    ("mode", OneOf(&[Lit::Text("off"), Lit::Text("observe"), Lit::Text("enforce")])),
    ("supported", Bool),
    ("enforced", Bool),
    (
        "progressTimeoutMs",
        Schema::Union(&[
            Num {
                int: false,
                min: None,
                max: None,
                positive: false,
            },
            OneOf(&[Lit::Bool(false)]),
        ]),
    ),
    ("automaticRecoveryPending", Optional(&Bool)),
    ("record", Nullable(&Schema::Object(RECORD))),
    (
        "recoveredInput",
        Optional(&Schema::Object(&[
            ("revision", HASH),
            ("state", OneOf(&[Lit::Text("paused"), Lit::Text("resuming"), Lit::Text("discarding")])),
            ("inputs", Schema::Array(&Schema::Object(DESCRIPTOR), 128)),
        ])),
    ),
    ("recoveredInputPartial", Optional(&OneOf(&[Lit::Bool(true)]))),
];

/// SameValueZero of a value and a literal.
fn same_literal(value: &Value, literal: Lit) -> bool {
    match (value, literal) {
        (Value::String(text), Lit::Text(expected)) => text[..] == s(expected)[..],
        (Value::Number(number), Lit::Number(expected)) => *number == expected,
        (Value::Bool(flag), Lit::Bool(expected)) => *flag == expected,
        _ => false,
    }
}

/// zod's `isObject`: `typeof "object"`, not `null`, not an array.
fn zod_object(value: &Value) -> Option<&Obj> {
    match value {
        Value::Object(object) if !object.is_array() && !object.is_function() => Some(object),
        _ => None,
    }
}

/// `schema.safeParse(value)`: the parsed value, or `None` on any issue.
fn parse(schema: &Schema, value: &Value) -> Js<Option<Value>> {
    Ok(match schema {
        Schema::Str { max, hash } => match value {
            Value::String(text) => {
                let too_long = max.is_some_and(|max| text.len() > max) && !plant::on("primary-recovery-label-unbounded");
                let off_pattern = *hash && !INPUT_HASH.test(text) && !plant::on("primary-recovery-hash-unchecked");
                (!too_long && !off_pattern).then(|| value.clone())
            }
            _ => None,
        },
        Num { int, min, max, positive } => match value {
            Value::Number(number) if number.is_finite() => {
                let integer_ok = !*int || (number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0);
                let in_range = min.is_none_or(|min| *number >= min) && max.is_none_or(|max| *number <= max) && (!*positive || *number > 0.0);
                (integer_ok && in_range).then(|| value.clone())
            }
            _ => None,
        },
        Bool => matches!(value, Value::Bool(_)).then(|| value.clone()),
        OneOf(literals) => literals.iter().any(|literal| same_literal(value, *literal)).then(|| value.clone()),
        Nullable(inner) => {
            if matches!(value, Value::Null) {
                Some(Value::Null)
            } else {
                parse(inner, value)?
            }
        }
        Optional(inner) => {
            if matches!(value, Value::Undefined) {
                Some(Value::Undefined)
            } else {
                parse(inner, value)?
            }
        }
        Schema::Union(options) => {
            for option in options.iter() {
                if let Some(parsed) = parse(option, value)? {
                    return Ok(Some(parsed));
                }
            }
            None
        }
        Schema::Object(shape) => {
            let Some(object) = zod_object(value) else {
                return Ok(None);
            };
            let mut props = Props::default();
            for (key, member) in shape.iter() {
                let present = has_property(object, &s(key));
                let optional = matches!(member, Optional(_));
                let absent_kept = plant::on("primary-recovery-absent-optional-kept");
                if !present && optional && !absent_kept {
                    continue;
                }
                let input = get(value, key, "input[key]")?;
                let Some(parsed) = parse(member, &input)? else {
                    return Ok(None);
                };
                if !present && !optional {
                    return Ok(None);
                }
                if !matches!(parsed, Value::Undefined) || present || absent_kept {
                    props.set(s(key), parsed);
                }
            }
            Some(Value::Object(Obj::new(Kind::Object(Proto::Object), props)))
        }
        Schema::Array(item, max) => {
            let Value::Object(object) = value else {
                return Ok(None);
            };
            if !object.is_array() {
                return Ok(None);
            }
            // `for (let i = 0; i < input.length; i++)`: a hole is `undefined`, which no item schema here accepts.
            let items = object.elements().unwrap_or_else(|| Ok(Vec::new()))?;
            let mut parsed_items = Vec::with_capacity(items.len());
            for item_value in &items {
                let Some(parsed) = parse(item, item_value)? else {
                    return Ok(None);
                };
                parsed_items.push(parsed);
            }
            (items.len() <= *max || plant::on("primary-recovery-inputs-unbounded")).then(|| Value::Object(Obj::array(parsed_items)))
        }
    })
}

/// `state.snapshots[sessionID]`.
fn snapshot_of(state: &Value, session_id: &Value) -> Js {
    let snapshots = read(state, "snapshots", "state.snapshots")?;
    if snapshots.is_nullish() {
        return Err(crate::js::not_an_object(&snapshots, "state.snapshots[sessionID]"));
    }
    get_value_key_opt(&snapshots, session_id)
}

/// `snapshot?.<key>`.
fn member_opt(value: &Value, key: &str) -> Js {
    if value.is_nullish() {
        Ok(Value::Undefined)
    } else {
        get(value, key, "snapshot")
    }
}

/// `snapshotOwnsPrimaryRecovery(snapshot)`.
fn owns(snapshot: &Value) -> Js<bool> {
    if truthy(&member_opt(snapshot, "recoveredInput")?) {
        return Ok(true);
    }
    let record_value = member_opt(snapshot, "record")?;
    if !truthy(&record_value) {
        return Ok(false);
    }
    Ok(truthy(&get(snapshot, "enforced", "snapshot.enforced")?)
        || (truthy(&get(&record_value, "readOnly", "snapshot.record.readOnly")?) && !plant::on("primary-recovery-read-only-ignored"))
        || get(&record_value, "reason", "snapshot.record.reason")?.is_str("managed_repeated_preexecution_rejection"))
}

/// `JSON.stringify(value).length`, the units of what it writes (`undefined` has no length: the engine's TypeError).
fn json_length(value: &Value) -> Js<usize> {
    match json_stringify(value)? {
        Some(text) => Ok(text.len()),
        None => Err(crate::js::not_an_object(&Value::Undefined, "JSON.stringify(snapshots).length")),
    }
}

impl PrimaryRecoveryStore {
    /// `accept(sessionID, value)`.
    fn accept(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: Value, value: Value) -> Js<()> {
        let Some(parsed) = parse(&Schema::Object(SNAPSHOT), &value)? else {
            return Ok(());
        };
        let parsed_record = get(&parsed, "record", "parsed.data.record")?;
        if truthy(&parsed_record)
            && !strict_equals(&get(&parsed_record, "sessionID", "parsed.data.record.sessionID")?, &session_id)
            && !plant::on("primary-recovery-session-unchecked")
        {
            return Ok(());
        }
        unit.core.update(ctx, |state| {
            let previous = snapshot_of(state, &session_id)?;
            let previous_record = member_opt(&previous, "record")?;
            if truthy(&previous_record) && truthy(&parsed_record) {
                let same_anchor = strict_equals(
                    &get(&previous_record, "anchorID", "previous.record.anchorID")?,
                    &get(&parsed_record, "anchorID", "parsed.data.record.anchorID")?,
                );
                let newer = |key: &str| -> Js<bool> {
                    crate::js::less_than(
                        &get(&parsed_record, key, "parsed.data.record")?,
                        &get(&previous_record, key, "previous.record")?,
                    )
                };
                if same_anchor && newer("revision")? && !plant::on("primary-recovery-stale-revision-accepted") {
                    return Ok(state.clone());
                }
                if !same_anchor && newer("updatedAt")? && !plant::on("primary-recovery-stale-update-accepted") {
                    return Ok(state.clone());
                }
            }
            let snapshot =
                if truthy(&get(&parsed, "recoveredInputPartial", "parsed.data.recoveredInputPartial")?) && !plant::on("primary-recovery-partial-replaces") {
                    let mut props = Props::default();
                    spread_into(&mut props, &parsed);
                    props.set(s("recoveredInput"), member_opt(&previous, "recoveredInput")?);
                    Value::Object(Obj::new(Kind::Object(Proto::Object), props))
                } else {
                    parsed.clone()
                };
            if json_stringify(&previous)? == json_stringify(&snapshot)? && !plant::on("primary-recovery-equal-rewritten") {
                return Ok(state.clone());
            }
            let mut props = Props::default();
            spread_into(&mut props, &read(state, "snapshots", "state.snapshots")?);
            let own_key = to_property_key(&session_id)?;
            props.set(own_key.clone(), snapshot);
            let snapshots = Obj::new(Kind::Object(Proto::Object), props);
            let count_limit = if plant::on("primary-recovery-count-off-by-one") { 255 } else { 256 };
            for key in own_keys(&snapshots) {
                let whole = Value::Object(snapshots.clone());
                if own_keys(&snapshots).len() <= count_limit && json_length(&whole)? <= 1_048_576 {
                    break;
                }
                if key != own_key || plant::on("primary-recovery-own-evicted") {
                    crate::js::delete(&snapshots, &key);
                }
            }
            Ok(record(&[("snapshots", Value::Object(snapshots))]))
        })
    }
}

impl StoreFamily for PrimaryRecoveryStore {
    const STORE: &'static str = "usePrimaryRecoveryStore";
    const EXPORTS: &'static [&'static str] = &["hostOwnsPrimaryRecovery", "primaryRecoveryDefersToHost"];
    const BINDINGS: &'static [&'static str] = &[];
    const LET_BINDINGS: &'static [&'static str] = &[];

    fn load(core: &mut Core) -> Self {
        let accept = core.action("accept", "accept");
        core.init(record(&[("snapshots", record(&[])), ("accept", accept)]));
        PrimaryRecoveryStore
    }

    fn bindings(&self) -> Vec<Value> {
        Vec::new()
    }

    fn assign(&mut self, _name: &str, _value: Value) {}

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let arg = |index| super::arg(args, index);
        match callable {
            Callable::Action("accept") => {
                Self::accept(unit, ctx, arg(0), arg(1))?;
                Ok(Value::Undefined)
            }
            Callable::Export("hostOwnsPrimaryRecovery") => {
                let state = unit.core.state();
                let snapshot = snapshot_of(&state, &arg(0))?;
                Ok(Value::Bool(owns(&snapshot)? != plant::on("primary-recovery-ownership-inverted")))
            }
            Callable::Export("primaryRecoveryDefersToHost") => Err(ctx.refuse("primaryRecoveryDefersToHost is called by no judged case".into())),
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<PrimaryRecoveryStore>::load())
}
