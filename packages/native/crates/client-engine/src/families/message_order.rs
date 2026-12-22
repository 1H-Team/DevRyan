//! `packages/ui/src/sync/message-order.ts` (family `message-order`; inlined by `optimistic`, `revert-transactions`).

use std::collections::HashMap;
use std::rc::Rc;

use crate::js::{Elements, Js, Kind, Obj, Str, Value, error, get, get_key, get_opt, id_epoch, is_finite_number, less_than, sort_by, strict_equals, with_units};
use crate::plant;

pub const EXPORTS: &[&str] = &[
    "compareMessagesChronologically",
    "findMessageIndex",
    "insertMessageChronologically",
    "messagesBefore",
    "messagesFrom",
    "sortMessagesChronologically",
];

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let (first, second) = (super::arg(args, 0), super::arg(args, 1));
    Some(match export {
        "compareMessagesChronologically" => compare_messages_chronologically(&first, &second).map(Value::Number),
        "sortMessagesChronologically" => sort_messages_chronologically(&first).map(Value::Object),
        "insertMessageChronologically" => insert_message_chronologically(&first, &second).map(Value::Object),
        "findMessageIndex" => find_message_index(&first, &second).map(|index| Value::Number(index as f64)),
        "messagesBefore" => messages_before(&first, &second),
        "messagesFrom" => messages_from(&first, &second),
        _ => return None,
    })
}

/// An array's members as `[...messages]`, a loop over its indices or a callback method sees them (holes as `undefined`).
pub(crate) fn array_items(value: &Value, method: &str) -> Js<Vec<Value>> {
    match value.as_object().and_then(Obj::elements) {
        Some(items) => items,
        None => Err(error(
            "TypeError",
            &format!("client-engine: {method} of a value that is no array is not reproduced"),
        )),
    }
}

/// An array's members as `some`, `filter` and `forEach` visit them (holes skipped).
pub(crate) fn present_items(value: &Value, method: &str) -> Js<Vec<Value>> {
    let Some(object) = value.as_object().filter(|object| object.is_array()) else {
        return Err(error(
            "TypeError",
            &format!("client-engine: {method} of a value that is no array is not reproduced"),
        ));
    };
    Ok(object.present_elements().unwrap_or_default())
}

/// `new Map(list.map((item) => [item.id, item]))`: the callback reads each present member's `id` in order (a hole is
/// skipped and kept), then the Map reads the mapped array, where a kept hole is no entry: a TypeError (the C0i
/// review's S4(b)). `expression` names the member read.
pub(crate) fn map_by_id(list: &Value, method: &str, expression: &str) -> Js<crate::js::JsMap> {
    let Some(object) = list.as_object().filter(|object| object.is_array()) else {
        return Err(error("TypeError", &format!("client-engine: {method} of a value that is no array")));
    };
    let (present, len) = match &object.borrow().kind {
        Kind::Array { elements, .. } => (elements.present().map(|(_, item)| item.clone()).collect::<Vec<_>>(), elements.len()),
        _ => (Vec::new(), 0),
    };
    let mut pairs = Vec::with_capacity(present.len());
    for item in present {
        pairs.push((get(&item, "id", expression)?, item));
    }
    if pairs.len() < len as usize {
        return Err(error("TypeError", "client-engine: a hole in the entries of new Map"));
    }
    let mut map = crate::js::JsMap::default();
    for (key, value) in pairs {
        map.set(key, value);
    }
    Ok(map)
}

/// Whether an array has a hole (an index below its length with no member).
pub(crate) fn has_holes(value: &Value) -> bool {
    matches!(value.as_object().map(|object| object.borrow()), Some(data) if matches!(&data.kind, Kind::Array { elements, .. } if elements.present().count() < elements.len() as usize))
}

/// `createdAt`: a finite `time.created`, else 0.
fn created_at(message: &Value) -> Js<f64> {
    let time = get(message, "time", "message.time")?;
    let value = get_opt(&time, "created");
    Ok(
        if is_finite_number(&value) || (plant::on("message-order-infinite-time") && value.as_number().is_some()) {
            value.as_number().unwrap_or(0.0)
        } else {
            0.0
        },
    )
}

fn compare_ids(left: &Value, right: &Value) -> Js<f64> {
    if plant::on("message-order-ids-reversed") {
        return Ok(if less_than(left, right)? {
            1.0
        } else if less_than(right, left)? {
            -1.0
        } else {
            0.0
        });
    }
    Ok(if less_than(left, right)? {
        -1.0
    } else if less_than(right, left)? {
        1.0
    } else {
        0.0
    })
}

pub fn compare_messages_chronologically(left: &Value, right: &Value) -> Js<f64> {
    let time_delta = created_at(left)? - created_at(right)?;
    if time_delta == 0.0 && !plant::on("message-order-ids-ignored") {
        return compare_ids(&get(left, "id", "left.id")?, &get(right, "id", "right.id")?);
    }
    Ok(time_delta)
}

pub fn sort_messages_chronologically(messages: &Value) -> Js<Obj> {
    let mut items = array_items(messages, "a spread")?;
    if plant::on("message-order-sort-unstable") {
        items.reverse();
    }
    sort_by(&mut items, &mut |a, b| compare_messages_chronologically(a, b))?;
    Ok(Obj::array(items))
}

pub fn insert_message_chronologically(messages: &Value, message: &Value) -> Js<Obj> {
    let items = array_items(messages, "insertMessageChronologically")?;
    let (mut low, mut high) = (0usize, items.len());
    while low < high {
        let middle = (low + high) / 2;
        let order = compare_messages_chronologically(&items[middle], message)?;
        let after = if plant::on("message-order-insert-before-equal") {
            order < 0.0
        } else {
            order <= 0.0
        };
        if after {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    let mut next = items;
    next.insert(low, message.clone());
    Ok(Obj::array(next))
}

pub fn find_message_index(messages: &Value, message_id: &Value) -> Js<i64> {
    // `findIndex` visits every index, a hole as `undefined` (whose `id` read throws), as `array_items` gives them; the
    // members are read where the array holds them, not copied out first (a session's list has thousands).
    let Some(object) = messages.as_object().filter(|object| object.is_array()) else {
        return array_items(messages, "findIndex").map(|_| -1);
    };
    let data = object.borrow();
    let Kind::Array { elements, .. } = &data.kind else {
        return Ok(-1);
    };
    if elements.len() > crate::js::ITERATION_LIMIT {
        return elements.values().map(|_| -1);
    }
    if let Some(index) = indexed_position(elements, message_id) {
        return Ok(index);
    }
    with_units("id", |id| {
        let mut found = -1;
        let mut present = elements.present().peekable();
        for index in 0..elements.len() {
            let message = match present.peek() {
                Some((at, _)) if *at == index => present.next().map_or(&Value::Undefined, |(_, message)| message),
                _ => &Value::Undefined,
            };
            // A record (an object of no other kind) answers `id` from its own members or not at all (`id` is no
            // index and no member of Object.prototype): read in place; anything else through the general read.
            let record = match message {
                Value::Object(object) => {
                    let data = object.borrow();
                    matches!(data.kind, Kind::Object(_)).then(|| {
                        data.props
                            .get_named(id)
                            .map_or(matches!(message_id, Value::Undefined), |value| strict_equals(value, message_id))
                    })
                }
                _ => None,
            };
            let matched = match record {
                Some(matched) => matched,
                None => strict_equals(&get_key(message, id, "message.id")?, message_id),
            };
            if matched {
                found = i64::from(index) + i64::from(plant::on("message-order-find-index-one-based"));
                if !plant::on("message-order-find-last") {
                    break;
                }
            }
        }
        Ok(found)
    })
}

/// Where `findIndex` finds the message `id` in a list it scanned before, from the positions kept with the list
/// (`Elements::memo`): `None` when the scan must answer (the id is no string, a planted difference is on, or the list
/// is not one the positions describe), the scan's own answer otherwise. A session's list is read once per streamed
/// delta and holds thousands of messages.
///
/// The positions are what the scan would answer, and stay so: they are made only for a list whose every index holds
/// a record (an object of no other kind) with an own string `id`, the first index of each id; the list drops them at
/// its next write (`Elements::written`), and they are used only while no listed record's `id` has been written,
/// deleted or dropped since (`Props::watch_id`, `id_epoch`). A record's kind is not rewritten once it is listed.
fn indexed_position(elements: &Elements, message_id: &Value) -> Option<i64> {
    let Value::String(wanted) = message_id else { return None };
    if plant::on("message-order-find-index-one-based") || plant::on("message-order-find-last") {
        return None;
    }
    let epoch = id_epoch();
    let kept = elements.memo().and_then(|memo| memo.downcast::<IdPositions>().ok());
    let positions = match kept {
        Some(kept) if kept.epoch == epoch => kept,
        _ => {
            let made = Rc::new(IdPositions::of(elements, epoch));
            elements.set_memo(made.clone());
            made
        }
    };
    let first = positions.first.as_ref()?;
    Some(first.get(wanted).map_or(-1, |at| i64::from(*at)))
}

/// The first index of each message id in a list (`indexed_position`), and the `id` epoch they were taken at; no
/// positions when the list is not every index a record with an own string `id`.
struct IdPositions {
    epoch: u64,
    first: Option<HashMap<Str, u32>>,
}

impl IdPositions {
    fn of(elements: &Elements, epoch: u64) -> IdPositions {
        let first = with_units("id", |id| {
            let mut first: HashMap<Str, u32> = HashMap::with_capacity(elements.len() as usize);
            let mut members = 0usize;
            for (index, message) in elements.present() {
                members += 1;
                let Value::Object(object) = message else { return None };
                let data = object.borrow();
                if !matches!(data.kind, Kind::Object(_)) {
                    return None;
                }
                let Some(Value::String(key)) = data.props.get_named(id) else { return None };
                data.props.watch_id();
                first.entry(key.clone()).or_insert(index);
            }
            // As many members as indices: no hole anywhere, a trailing one included.
            (members == elements.len() as usize).then_some(first)
        });
        IdPositions { epoch, first }
    }
}

/// `messages.slice(start, end)`: holes kept.
fn slice(messages: &Value, start: u32, end: Option<u32>) -> Value {
    let Some(object) = messages.as_object() else { return Value::Undefined };
    let elements = match &object.borrow().kind {
        Kind::Array { elements, .. } => elements.clone(),
        _ => Elements::default(),
    };
    let end = end.unwrap_or(elements.len()).min(elements.len());
    let start = start.min(end);
    Value::Object(Obj::array_of(elements.slice(start, end)))
}

pub fn messages_before(messages: &Value, marker_id: &Value) -> Js {
    let index = find_message_index(messages, marker_id)?;
    if index < 0 {
        return Ok(if plant::on("message-order-before-copies") {
            slice(messages, 0, None)
        } else {
            messages.clone()
        });
    }
    let end = if plant::on("message-order-before-includes-marker") {
        index as u32 + 1
    } else {
        index as u32
    };
    Ok(slice(messages, 0, Some(end)))
}

pub fn messages_from(messages: &Value, marker_id: &Value) -> Js {
    let index = find_message_index(messages, marker_id)?;
    if index < 0 {
        return Ok(if plant::on("message-order-from-missing-keeps-all") {
            messages.clone()
        } else {
            Value::Object(Obj::array(Vec::new()))
        });
    }
    let start = if plant::on("message-order-from-excludes-marker") {
        index as u32 + 1
    } else {
        index as u32
    };
    Ok(slice(messages, start, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::s;

    fn message(id: &str) -> Value {
        Value::Object(Obj::object_from(vec![(s("id"), Value::str(id))]))
    }

    fn class(thrown: &Value) -> String {
        match &thrown.as_object().expect("an error").borrow().kind {
            Kind::Error { class, .. } => String::from_utf16_lossy(class),
            _ => "no error".to_owned(),
        }
    }

    /// `findIndex((message) => message.id === id)` read the long way, as the reference for the kept positions.
    fn scanned(messages: &Value, id: &Value) -> Option<i64> {
        let items = messages.as_object()?.elements()?.ok()?;
        for (index, item) in items.iter().enumerate() {
            if strict_equals(&get_key(item, &s("id"), "message.id").ok()?, id) {
                return Some(index as i64);
            }
        }
        Some(-1)
    }

    fn found(messages: &Value, id: &str) -> Option<i64> {
        find_message_index(messages, &Value::str(id)).ok()
    }

    fn list(ids: &[&str]) -> (Obj, Value) {
        let array = Obj::array(ids.iter().map(|id| message(id)).collect());
        let value = Value::Object(array.clone());
        (array, value)
    }

    fn element(array: &Obj, index: u32) -> Obj {
        match &array.borrow().kind {
            Kind::Array { elements, .. } => elements.get(index).and_then(Value::as_object).cloned().expect("a record"),
            _ => panic!("an array"),
        }
    }

    fn write(array: &Obj, edit: impl FnOnce(&mut Elements)) {
        if let Kind::Array { elements, .. } = &mut array.borrow_mut().kind {
            edit(elements);
        }
    }

    #[test]
    fn kept_positions_follow_every_write_that_moves_or_removes_a_message() {
        let (array, messages) = list(&["a", "b", "c"]);
        assert_eq!(found(&messages, "c"), Some(2), "the first read keeps the positions");
        write(&array, |elements| {
            elements.insert_at(0, message("z"));
        });
        assert_eq!(found(&messages, "c"), Some(3), "an insertion moves the later messages");
        write(&array, |elements| elements.remove_at(1));
        assert_eq!((found(&messages, "a"), found(&messages, "c")), (Some(-1), Some(2)), "a removal");
        write(&array, |elements| elements.set(0, message("b")));
        assert_eq!(found(&messages, "b"), Some(0), "a replaced member");
        write(&array, |elements| {
            elements.push(message("d"));
        });
        assert_eq!(found(&messages, "d"), Some(3), "a push");
        write(&array, |elements| elements.delete(0));
        assert!(
            find_message_index(&messages, &Value::str("b")).is_err(),
            "a hole now comes first, and its id read throws"
        );
        array.set_elements(vec![message("e")]);
        assert_eq!((found(&messages, "e"), found(&messages, "b")), (Some(0), Some(-1)), "the members replaced");
    }

    #[test]
    fn kept_positions_follow_a_listed_record_whose_id_changes_or_whose_members_are_replaced() {
        let (array, messages) = list(&["a", "b", "a"]);
        assert_eq!(found(&messages, "a"), Some(0), "the first of two equal ids");
        let first = element(&array, 0);
        first.borrow_mut().props.set(s("id"), Value::str("x"));
        assert_eq!((found(&messages, "a"), found(&messages, "x")), (Some(2), Some(0)), "an id written in place");
        first.borrow_mut().props.remove(&s("id"));
        assert_eq!(found(&messages, "x"), Some(-1), "an id deleted in place");
        assert_eq!(find_message_index(&messages, &Value::Undefined).ok(), Some(0), "the record without an id");
        let (array, messages) = list(&["a", "b"]);
        assert_eq!(found(&messages, "b"), Some(1));
        element(&array, 1).borrow_mut().props = crate::js::Props::default();
        assert_eq!(found(&messages, "b"), Some(-1), "the members replaced wholesale");
    }

    #[test]
    fn a_list_with_a_hole_or_a_member_that_is_no_record_is_scanned() {
        let (array, messages) = list(&["a", "b"]);
        write(&array, |elements| {
            elements.push_holes(1);
        });
        assert_eq!(found(&messages, "b"), Some(1));
        assert!(find_message_index(&messages, &Value::str("c")).is_err(), "the trailing hole's id read throws");
        let messages = Value::Object(Obj::array(vec![message("a"), Value::Null, message("b")]));
        assert_eq!(found(&messages, "a"), Some(0));
        assert!(find_message_index(&messages, &Value::str("b")).is_err(), "null's id read throws before b");
    }

    #[test]
    fn kept_positions_answer_as_the_scan_through_random_writes() {
        let ids = ["a", "b", "c", "d", "e"];
        let (array, messages) = list(&ids);
        let mut seed: u64 = 0x5EED_0002;
        let mut next = |bound: u32| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((seed >> 33) as u32) % bound.max(1)
        };
        for step in 0..4_000 {
            let len = array.array_len().unwrap_or(0);
            let id = ids[next(ids.len() as u32) as usize];
            match next(8) {
                0 => write(&array, |elements| {
                    elements.insert_at(next(len + 1), message(id));
                }),
                1 if len > 0 => write(&array, |elements| elements.remove_at(next(len))),
                2 => write(&array, |elements| elements.set(next(len + 1), message(id))),
                3 if len > 0 => {
                    let record = element(&array, next(len));
                    record.borrow_mut().props.set(s("id"), Value::str(id));
                }
                4 if len > 8 => array.set_elements(Vec::new()),
                _ => {}
            }
            for wanted in ids {
                let wanted = Value::str(wanted);
                assert_eq!(find_message_index(&messages, &wanted).ok(), scanned(&messages, &wanted), "step {step}");
            }
        }
    }

    #[test]
    fn find_message_index_visits_every_index_and_reads_a_hole_as_undefined() {
        let mut elements = Elements::from_values(vec![message("a"), Value::Undefined, message("b")]);
        elements.delete(1);
        let messages = Value::Object(Obj::array_of(elements));
        assert_eq!(find_message_index(&messages, &Value::str("a")).ok(), Some(0));
        // The hole comes before "b": its `id` is read off `undefined`, which throws there.
        let thrown = find_message_index(&messages, &Value::str("b")).expect_err("the hole's id read throws");
        assert_eq!(class(&thrown), "TypeError");
        let dense = Value::Object(Obj::array(vec![message("a"), message("b")]));
        assert_eq!(find_message_index(&dense, &Value::str("b")).ok(), Some(1));
        assert_eq!(find_message_index(&dense, &Value::str("c")).ok(), Some(-1));
        let thrown = find_message_index(&Value::Object(Obj::object()), &Value::str("a")).expect_err("no array");
        assert_eq!(class(&thrown), "TypeError");
    }
}
