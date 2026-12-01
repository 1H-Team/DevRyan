//! `readCanonicalPlanIdentity` of packages/web/server/lib/opencode/harness-task-context.js, with the host's
//! `canonical` and `unavailable` wrappers (a failed OpenCode read is `context_canonical_source_unavailable`, 503,
//! recorded as a diagnostic with its cause), as the harness composes the host (plans-composition.mjs: not
//! managed, the privileged sequence reader present, the native functions stand-ins). The file system is the
//! machine's: the local directory check resolves real paths as the JavaScript does (`fs.realpath`, a missing
//! path taken as `path.resolve` gives it).

use devryan_plans_store::{fs as nodefs, text};

use crate::client::{self, Client, ReadOptions, Stubs, Thrown};
use crate::jsv::{self, JsStr, Value, as_str, at, get, is, is_record, object, s};
use crate::plant::{self, Plant};
use crate::source;

/// What the reader returns to the route: `sessionCreated`, `sessionSlug`, the validated `content` and
/// `sourceIdentity`.
pub struct Canonical {
    pub session_created: f64,
    pub session_slug: JsStr,
    pub content: JsStr,
    pub source_identity: Value,
}

/// `/^[a-zA-Z0-9_-]{1,256}$/` on a string.
pub fn identifier(value: &Value) -> bool {
    as_str(value).is_some_and(|text| {
        (1..=256).contains(&text.len())
            && text
                .units()
                .iter()
                .all(|unit| matches!(*unit, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x5f | 0x2d))
    })
}

const MIB: usize = 1024 * 1024;

/// `fault(code)`: an Error with `code` and `statusCode` 503.
fn fault(code: &str) -> Thrown {
    Thrown::error("Error", code).with("code", s(code)).with("statusCode", Value::Number(503.0))
}

/// `canonicalFailure(error)` and the host's `unavailable(error, scope)` diagnostic.
fn unavailable(error: &Thrown, session: Option<&JsStr>) -> Thrown {
    let status = error.get("statusCode");
    let status = jsv::number(&status).filter(|n| jsv::is_integer(&Value::Number(*n)) && (400.0..=599.0).contains(n));
    let code = error.get("code");
    let name = error.get("name");
    let cause = if plant::on(Plant::CauseCategoryTransport) {
        "transport_or_unknown"
    } else if is(&name, "TimeoutError") {
        "timeout"
    } else if is(&name, "AbortError") {
        "cancelled"
    } else if is(&code, "opencode_runtime_changed") {
        "runtime_changed"
    } else if is(&code, "opencode_generation_invalid") {
        "client_unavailable"
    } else if is(&code, "opencode_response_too_large") {
        "response_too_large"
    } else if is(&code, "opencode_invalid_response") {
        "invalid_response"
    } else if status == Some(404.0) {
        "not_found"
    } else if status == Some(401.0) || status == Some(403.0) {
        "access_denied"
    } else if status.is_some() {
        "http_error"
    } else {
        "transport_or_unknown"
    };
    let mut details = vec![("causeCategory", s(cause))];
    if let Some(status) = status {
        details.push(("causeStatus", Value::Number(status)));
    }
    let failure = fault("context_canonical_source_unavailable").with("details", object(details.clone()));
    if !plant::on(Plant::CanonicalDiagnosticDropped) {
        let mut entry = vec![("type", s("lifecycle")), ("event", s("context_canonical_source_unavailable"))];
        if let Some(session) = session.filter(|session| identifier(&Value::String((*session).clone())) && !plant::on(Plant::DiagnosticSessionDropped)) {
            entry.push(("sessionID", Value::String(session.clone())));
        }
        entry.push(("payload", object(details)));
        client::record(&object(entry));
    }
    failure
}

/// `canonical(read, scope)`: a failure of the read becomes `unavailable`.
fn canonical<T>(read: Result<T, Thrown>, session: Option<&JsStr>) -> Result<T, Thrown> {
    read.map_err(|error| unavailable(&error, session))
}

/// `canonical` of `selected-revision.js`, and the local check's: `fs.realpath(value)`, or `path.resolve(value)`
/// when it does not exist.
fn real_or_resolved(value: &JsStr) -> Result<String, Thrown> {
    match nodefs::realpath(&value.to_string_lossy()) {
        Ok(real) => Ok(real),
        Err(error) if error.code == "ENOENT" => Ok(text::resolve(&text::to_path_text(value))),
        Err(error) => Err(Thrown::from(devryan_plans_store::Error::from(error))),
    }
}

/// `typeof value === 'string' && path.isAbsolute(value)`.
fn absolute(value: &Value) -> Option<&JsStr> {
    as_str(value).filter(|text| text.units().first() == Some(&u16::from(b'/')))
}

/// `assertGlobalPlanProjectScope(projectID, directory, [sessionDirectory])` of selected-revision.js.
fn assert_global_scope(project_id: &Value, directory: &JsStr, session_directory: &Value) -> Result<(), Thrown> {
    if !is(project_id, "global") {
        return Ok(());
    }
    let mismatch = |status| Thrown::plan(status, "plan_project_mismatch", None);
    let root = real_or_resolved(directory)?;
    let Some(session_directory) = absolute(session_directory) else {
        return Err(mismatch(409));
    };
    let relative = text::relative(&root, &real_or_resolved(session_directory)?);
    if relative == ".." || relative.starts_with("../") || relative.starts_with('/') {
        return Err(mismatch(403));
    }
    Ok(())
}

/// The TypeError V8 throws for a property read of `null` or `undefined`.
fn read_of(value: &Value, key: &str) -> Result<Value, Thrown> {
    match value {
        Value::Null | Value::Undefined => Err(Thrown::error(
            "TypeError",
            &format!(
                "Cannot read properties of {} (reading '{key}')",
                if matches!(value, Value::Null) { "null" } else { "undefined" }
            ),
        )),
        other => Ok(get(other, key).clone()),
    }
}

/// `readCanonicalPlanIdentity({ sessionID, sourceMessageID, directory, allowSelected })`.
pub fn read_canonical_plan_identity(
    stubs: &Stubs,
    session_id: &Value,
    source_id: &Value,
    directory: &Value,
    allow_selected: bool,
) -> Result<Canonical, Thrown> {
    let (Some(session_id), Some(source_id), Some(directory)) = (
        as_str(session_id).filter(|_| identifier(session_id)),
        as_str(source_id).filter(|_| identifier(source_id)),
        absolute(directory),
    ) else {
        return Err(Thrown::plan(400, "plan_identity_invalid", None));
    };
    let client = Client::new(stubs);
    let options = ReadOptions {
        directory: Some(directory),
        max_bytes: Some(8 * MIB),
    };
    let session = canonical(client.session(session_id, &options), Some(session_id))?;
    if jsv::truthy(get(&session, "revert")) {
        return Err(Thrown::plan(409, "plan_source_stale", None));
    }
    let created = at(&session, &["time", "created"]);
    let mismatch = || Thrown::plan(404, "plan_source_mismatch", None);
    if !jsv::strict_eq(get(&session, "id"), &Value::String(session_id.clone()))
        || jsv::truthy(at(&session, &["time", "archived"]))
        || !jsv::is_safe_integer(created)
        || jsv::number(created).is_none_or(|n| n <= 0.0)
        || as_str(get(&session, "slug")).is_none()
        || !jsv::is_nonempty_str(get(&session, "projectID"))
        || absolute(get(&session, "directory")).is_none()
    {
        return Err(mismatch());
    }
    // Promise.all([readProject(directory), readMessage(...)]): both run to their end; the project's failure first.
    let project = if plant::on(Plant::ProjectListSkipped) {
        project_location_only(&client, directory)
    } else {
        client.project(directory)
    };
    let project = canonical(project, None);
    let message = canonical(client.message(session_id, source_id, &options), Some(session_id)).and_then(|data| {
        let parts_ok = get(&data, "parts").as_array().is_some();
        if !jsv::strict_eq(at(&data, &["info", "id"]), &Value::String(source_id.clone()))
            || !jsv::strict_eq(at(&data, &["info", "sessionID"]), &Value::String(session_id.clone()))
            || !parts_ok
        {
            return Err(fault("context_message_scope_mismatch"));
        }
        Ok(data)
    });
    let project = project?;
    let message = message?;
    if !jsv::is_nonempty_str(get(&project, "id"))
        || !jsv::strict_eq(get(&project, "id"), get(&session, "projectID"))
        || !is(at(&message, &["info", "role"]), "assistant")
    {
        return Err(mismatch());
    }
    let session_directory = get(&session, "directory").clone();
    if !plant::on(Plant::RegisteredAfterSequence) {
        local_check(stubs, &session_directory, &project, directory)?;
    }
    assert_global_scope(get(&project, "id"), directory, &session_directory)?;
    let sequence = client::read_canonical_plan_sequence(stubs, session_id, &session_directory)?;
    if plant::on(Plant::RegisteredAfterSequence) {
        local_check(stubs, &session_directory, &project, directory)?;
    }
    let records = get(&sequence, "records").as_array();
    let native_sequence = get(&sequence, "nativeSequence").as_array();
    let (Some(records), Some(native_sequence)) = (records.filter(|rows| rows.len() <= 2000), native_sequence.filter(|rows| rows.len() <= 2000)) else {
        return Err(Thrown::plan(503, "plan_source_unavailable", None));
    };
    if jsv::json_length(&sequence) > 16 * MIB {
        return Err(Thrown::plan(503, "plan_source_unavailable", None));
    }
    let source_value = Value::String(source_id.clone());
    let source_index = records.iter().position(|row| jsv::strict_eq(at(row, &["info", "id"]), &source_value));
    let native_source_index = native_sequence.iter().position(|row| jsv::strict_eq(get(row, "id"), &source_value));
    // `slice(0, -1)` when the source is not found: everything but the last.
    let before = |len: usize, index: Option<usize>| index.unwrap_or(len.saturating_sub(1));
    let native_root = native_sequence[..before(native_sequence.len(), native_source_index)]
        .iter()
        .rev()
        .find(|row| is(get(row, "type"), "user"));
    let root = match native_root {
        Some(native_root) => records.iter().find(|row| jsv::strict_eq(at(row, &["info", "id"]), get(native_root, "id"))),
        None => records[..before(records.len(), source_index)].iter().rev().find(|row| {
            is(at(row, &["info", "role"]), "user")
                && get(row, "parts")
                    .as_array()
                    .unwrap_or(&[])
                    .iter()
                    .any(|part| !matches!(get(part, "synthetic"), Value::Bool(true)))
        }),
    };
    let objective = match root.map(|root| at(root, &["info", "id"])) {
        Some(id) if !jsv::is_nullish(id) => id.clone(),
        _ => at(&message, &["info", "parentID"]).clone(),
    };
    let receipts_for = |objective: &Value| -> Result<Value, Thrown> {
        let objective = if plant::on(Plant::ReceiptsForSource) {
            source_value.clone()
        } else {
            objective.clone()
        };
        let answer = client::native(stubs, "nativeStreamContinuationReceipts", vec![Value::String(session_id.clone()), objective])?;
        Ok(if jsv::is_nullish(&answer) { Value::Array(Vec::new()) } else { answer })
    };
    let (mut receipts, primary) = if plant::on(Plant::PrimaryBeforeReceipts) {
        let primary = client::native(stubs, "readPrimaryRecord", vec![Value::String(session_id.clone())])?;
        (receipts_for(&objective)?, primary)
    } else {
        let receipts = receipts_for(&objective)?;
        (receipts, client::native(stubs, "readPrimaryRecord", vec![Value::String(session_id.clone())])?)
    };
    let owned_objective = match (&primary, get(&primary, "objectiveID")) {
        (Value::Null | Value::Undefined, _) => Value::Undefined,
        (_, Value::Null | Value::Undefined) => get(&primary, "anchorID").clone(),
        (_, objective) => objective.clone(),
    };
    if identifier(&owned_objective) && !jsv::strict_eq(&owned_objective, &objective) {
        let owned = receipts_for(&owned_objective)?;
        let mut owned = owned;
        let owned: Vec<Value> = match &mut owned {
            Value::Array(items) => std::mem::take(items),
            // `for...of` a string: its code points (a lone surrogate alone).
            Value::String(text) => {
                let units = text.units();
                let mut points = Vec::new();
                let mut at = 0;
                while at < units.len() {
                    let pair = (0xd800..0xdc00).contains(&units[at]) && units.get(at + 1).is_some_and(|next| (0xdc00..0xe000).contains(next));
                    let width = if pair { 2 } else { 1 };
                    points.push(Value::String(JsStr::from_units(units[at..at + width].to_vec())));
                    at += width;
                }
                points
            }
            _ => return Err(Thrown::error("TypeError", "owned is not iterable")),
        };
        for receipt in owned {
            let Value::Array(list) = &mut receipts else {
                return Err(Thrown::error("TypeError", "receipts.some is not a function"));
            };
            let event = read_of(&receipt, "eventID")?;
            let mut known = false;
            for existing in list.iter() {
                if jsv::strict_eq(&read_of(existing, "eventID")?, &event) {
                    known = true;
                    break;
                }
            }
            if !known {
                list.push(receipt);
            }
        }
    }
    let validated = source::validate(session_id, source_id, records, &receipts, native_sequence, allow_selected)?;
    let current = validated.current != plant::on(Plant::CurrentInverted);
    let source_identity = if plant::on(Plant::CurrentInverted) {
        let mut identity = validated.source_identity.clone();
        if let Value::Object(fields) = &mut identity {
            fields.set("current", Value::Bool(current));
        }
        identity
    } else {
        validated.source_identity.clone()
    };
    let settle = (current || plant::on(Plant::SettlementOnSelected)) && !plant::on(Plant::SettlementSkipped);
    if settle {
        let input = object(vec![
            ("sessionID", Value::String(session_id.clone())),
            ("directory", session_directory.clone()),
            ("sourceIdentity", source_identity.clone()),
            ("providerID", at(&message, &["info", "providerID"]).clone()),
        ]);
        client::native(stubs, "verifyPlanSourceSettled", vec![input])?;
    }
    Ok(Canonical {
        session_created: jsv::number(created).unwrap_or_default(),
        session_slug: as_str(get(&session, "slug")).cloned().unwrap_or_default(),
        content: validated.content,
        source_identity,
    })
}

/// The project branch without its project list (the plant `project-list-skipped`).
fn project_location_only(client: &Client<'_>, directory: &JsStr) -> Result<Value, Thrown> {
    let location = client.requester.get(&client::Spec {
        label: "catalog.project",
        path: "/api/location".to_owned(),
        query: Vec::new(),
        directory: Some(directory),
        timeout_ms: 5000,
        max_bytes: None,
    })?;
    Ok(crate::projection::to_v1_current_project(&location.data(), &[]))
}

/// The local check: the requested directory's real path must be the session's, the project's worktree or a
/// registered project's.
fn local_check(stubs: &Stubs, session_directory: &Value, project: &Value, directory: &JsStr) -> Result<(), Thrown> {
    let mut allowed: Vec<Value> = vec![session_directory.clone()];
    if !is(get(project, "id"), "global") && !is(get(project, "worktree"), "/") {
        allowed.push(get(project, "worktree").clone());
    }
    let registered = client::native(stubs, "getRegisteredProjects", Vec::new())?;
    let registered = if jsv::is_nullish(&registered) { Value::Array(Vec::new()) } else { registered };
    let mut registered = registered;
    let Some(registered) = registered.take_array() else {
        return Err(Thrown::error("TypeError", "(intermediate value).map is not a function"));
    };
    for entry in &registered {
        allowed.push(read_of(entry, "path")?);
    }
    let allowed: Vec<&JsStr> = allowed.iter().filter_map(absolute).collect();
    let target = real_or_resolved(directory)?;
    let mut resolved = Vec::new();
    for value in allowed {
        resolved.push(real_or_resolved(value)?);
    }
    if !resolved.contains(&target) {
        return Err(Thrown::plan(403, "plan_project_mismatch", None));
    }
    let _ = is_record;
    Ok(())
}
