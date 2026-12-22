//! `packages/ui/src/sync/session-worktree-contract.ts` (family `session-worktree-contract`, package C12): session
//! worktree attachments, their badge, repair actions, mutation blocks and the session target options. Its two
//! regular expressions (`/\\/g`, `/\/+$/`) run on the engine's regex engine.

use crate::js::regex::Literal;
use crate::js::{Js, Obj, Str, Value, error, get, get_opt, iterate, s, strict_equals, string, to_string, truthy, type_of};
use crate::plant;

use super::store::record;

pub const EXPORTS: &[&str] = &[
    "isWithinWorktreeRoot",
    "getAttachedSessionDirectory",
    "buildAttachmentFromCanonicalization",
    "resolveSessionWorktreeState",
    "formatSessionWorktreeBadge",
    "getSessionWorktreeRepairActions",
    "getMutationBlockingReasons",
    "buildSessionTargetOptions",
];

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let arg = |index| super::arg(args, index);
    Some(match export {
        "isWithinWorktreeRoot" => is_within_worktree_root(&arg(0), &arg(1)).map(Value::Bool),
        "getAttachedSessionDirectory" => get_attached_session_directory(&arg(0), &arg(1)),
        "buildAttachmentFromCanonicalization" => build_attachment(&arg(0), &arg(1)),
        "resolveSessionWorktreeState" => resolve_session_worktree_state(&arg(0)),
        "formatSessionWorktreeBadge" => format_badge(&arg(0)),
        "getSessionWorktreeRepairActions" => repair_actions(&arg(0)),
        "getMutationBlockingReasons" => mutation_blocking_reasons(&arg(0), &arg(1)),
        "buildSessionTargetOptions" => build_session_target_options(&arg(0)),
        _ => return None,
    })
}

static BACKSLASHES: Literal = Literal::new(r"\\", "g");
static TRAILING_SLASHES: Literal = Literal::new(r"\/+$", "");

/// `left ?? right`.
fn or(left: Value, right: impl FnOnce() -> Js) -> Js {
    if left.is_nullish() { right() } else { Ok(left) }
}

/// `normalizePath(value)`.
fn normalize_path(value: &Value) -> Js {
    if !truthy(value) {
        return Ok(Value::str(""));
    }
    let Value::String(text) = value else {
        return Err(error(
            "TypeError",
            &format!("client-engine: value.replace of a {} is not reproduced", type_of(value)),
        ));
    };
    let replaced = if plant::on("session-worktree-contract-backslashes-kept") {
        text.clone()
    } else {
        BACKSLASHES.replace(text, "/")
    };
    if replaced.iter().copied().eq("/".encode_utf16()) {
        return Ok(Value::String(replaced));
    }
    if plant::on("session-worktree-contract-trailing-slash-kept") {
        return Ok(Value::String(replaced));
    }
    let stripped = TRAILING_SLASHES.replace(&replaced, "");
    Ok(Value::String(if stripped.is_empty() { replaced } else { stripped }))
}

fn text_of(value: &Value) -> Str {
    value.as_str().cloned().unwrap_or_else(|| s(""))
}

/// `isWithinWorktreeRoot(candidate, worktreeRoot)`.
fn is_within_worktree_root(candidate: &Value, root: &Value) -> Js<bool> {
    if !truthy(candidate) || !truthy(root) {
        return Ok(false);
    }
    let (c, r) = (normalize_path(candidate)?, normalize_path(root)?);
    if strict_equals(&c, &r) {
        return Ok(true);
    }
    let prefix = if plant::on("session-worktree-contract-prefix-unbounded") {
        text_of(&r)
    } else {
        string::concat(&[&text_of(&r), &s("/")])
    };
    Ok(text_of(&c).starts_with(&prefix))
}

/// `getAttachedSessionDirectory(attachment, fallbackDirectory)`.
fn get_attached_session_directory(attachment: &Value, fallback: &Value) -> Js {
    if truthy(attachment) {
        let cwd = get(attachment, "cwd", "attachment.cwd")?;
        if (!truthy(&get(attachment, "degraded", "attachment.degraded")?) || plant::on("session-worktree-contract-degraded-cwd")) && truthy(&cwd) {
            return normalize_path(&cwd);
        }
        let root = get(attachment, "worktreeRoot", "attachment.worktreeRoot")?;
        if truthy(&root) {
            return normalize_path(&root);
        }
        let cwd = get(attachment, "cwd", "attachment.cwd")?;
        if truthy(&cwd) {
            return normalize_path(&cwd);
        }
    }
    if truthy(fallback) && !plant::on("session-worktree-contract-fallback-ignored") {
        return normalize_path(fallback);
    }
    Ok(Value::Null)
}

/// `buildAttachmentFromCanonicalization(canonical, options = {})`.
fn build_attachment(canonical: &Value, options: &Value) -> Js {
    let options = if matches!(options, Value::Undefined) { record(&[]) } else { options.clone() };
    let existing = or(get(&options, "existingAttachment", "options.existingAttachment")?, || Ok(Value::Null))?;
    let fallback = or(get(&options, "fallbackDirectory", "options.fallbackDirectory")?, || Ok(Value::Null))?;
    let c = |key: &str| get(canonical, key, "canonical");
    let degraded = truthy(&c("degraded")?) != plant::on("session-worktree-contract-preference-inverted");
    let preferred = if degraded {
        or(c("worktreeRoot")?, || or(c("cwd")?, || Ok(fallback.clone())))?
    } else {
        or(c("cwd")?, || or(c("worktreeRoot")?, || Ok(fallback.clone())))?
    };
    let worktree_root = or(c("worktreeRoot")?, || Ok(fallback.clone()))?;
    let branch = or(c("branch")?, || {
        if plant::on("session-worktree-contract-existing-branch-ignored") {
            return Ok(Value::Null);
        }
        or(get_opt(&existing, "branch"), || Ok(Value::Null))
    })?;
    let head_state = c("headState")?;
    let worktree_status = c("worktreeStatus")?;
    let source = or(get(&options, "worktreeSource", "options.worktreeSource")?, || {
        or(get_opt(&existing, "worktreeSource"), || Ok(Value::Null))
    })?;
    Ok(record(&[
        ("worktreeRoot", worktree_root),
        ("cwd", preferred),
        ("branch", branch),
        ("headState", head_state),
        ("worktreeStatus", worktree_status),
        ("worktreeSource", source),
        ("legacy", c("legacy")?),
        ("degraded", c("degraded")?),
        ("attentionReason", or(c("attentionReason")?, || Ok(Value::Null))?),
    ]))
}

/// `resolveSessionWorktreeState(input)`.
fn resolve_session_worktree_state(input: &Value) -> Js {
    let session_directory = get(input, "sessionDirectory", "input")?;
    let metadata = get(input, "metadata", "input")?;
    let cwd_exists = get(input, "cwdExists", "input")?;
    let cwd_exists = if matches!(cwd_exists, Value::Undefined) {
        Value::Bool(true)
    } else {
        cwd_exists
    };
    let runtime = get(input, "runtimeResolution", "input")?;
    let path = || get_opt(&metadata, "path");
    if truthy(&runtime) {
        let r = |key: &str| get(&runtime, key, "runtimeResolution");
        let worktree_root = or(r("worktreeRoot")?, || or(path(), || or(session_directory.clone(), || Ok(Value::Null))))?;
        let cwd = or(r("cwd")?, || or(session_directory.clone(), || or(path(), || Ok(Value::Null))))?;
        let branch = or(r("branch")?, || or(get_opt(&metadata, "branch"), || Ok(Value::Null)))?;
        let head_state = or(r("headState")?, || Ok(Value::str("branch")))?;
        let worktree_status = or(r("worktreeStatus")?, || Ok(Value::str("ready")))?;
        // `runtimeResolution.worktreeSource ?? metadata?.source === 'sdk' ? ... : ...` parses as
        // `(worktreeSource ?? (metadata?.source === 'sdk')) ? 'created-for-session' : 'existing'`.
        let chosen = if plant::on("session-worktree-contract-source-precedence-fixed") {
            or(r("worktreeSource")?, || {
                Ok(Value::str(if get_opt(&metadata, "source").is_str("sdk") {
                    "created-for-session"
                } else {
                    "existing"
                }))
            })?
        } else {
            let test = or(r("worktreeSource")?, || Ok(Value::Bool(get_opt(&metadata, "source").is_str("sdk"))))?;
            Value::str(if truthy(&test) { "created-for-session" } else { "existing" })
        };
        return Ok(record(&[
            ("worktreeRoot", worktree_root),
            ("cwd", cwd),
            ("branch", branch),
            ("headState", head_state),
            ("worktreeStatus", worktree_status),
            ("worktreeSource", chosen),
            ("legacy", Value::Bool(false)),
            ("degraded", r("degraded")?),
            ("attentionReason", or(r("attentionReason")?, || Ok(Value::Null))?),
        ]));
    }
    if !truthy(&metadata) {
        let directory = or(session_directory.clone(), || Ok(Value::Null))?;
        let status = if truthy(&session_directory) && !plant::on("session-worktree-contract-missing-metadata-not-a-repo") {
            "invalid"
        } else {
            "not-a-repo"
        };
        return Ok(record(&[
            ("worktreeRoot", directory.clone()),
            ("cwd", directory),
            ("branch", Value::Null),
            ("headState", Value::str("branch")),
            ("worktreeStatus", Value::str(status)),
            ("worktreeSource", Value::Null),
            ("legacy", Value::Bool(true)),
            ("degraded", Value::Bool(true)),
            ("attentionReason", Value::Null),
        ]));
    }
    let m = |key: &str| get(&metadata, key, "metadata");
    let worktree_root = or(m("worktreeRoot")?, || m("path"))?;
    let cwd = or(session_directory, || Ok(worktree_root.clone()))?;
    let cwd_valid = truthy(&cwd_exists)
        && (strict_equals(&cwd, &worktree_root) || is_within_worktree_root(&cwd, &worktree_root)? || plant::on("session-worktree-contract-cwd-unchecked"));
    let head_state = or(m("headState")?, || {
        Ok(Value::str(
            if truthy(&m("branch")?) || plant::on("session-worktree-contract-head-always-branch") {
                "branch"
            } else {
                "detached"
            },
        ))
    })?;
    Ok(record(&[
        ("worktreeRoot", worktree_root.clone()),
        ("cwd", if cwd_valid { cwd } else { worktree_root }),
        ("branch", or(m("branch")?, || Ok(Value::Null))?),
        ("headState", head_state),
        ("worktreeStatus", or(m("worktreeStatus")?, || Ok(Value::str("ready")))?),
        (
            "worktreeSource",
            Value::str(if m("source")?.is_str("sdk") { "created-for-session" } else { "existing" }),
        ),
        ("legacy", Value::Bool(false)),
        ("degraded", Value::Bool(!cwd_valid)),
        ("attentionReason", Value::Null),
    ]))
}

/// `formatSessionWorktreeBadge(attachment)`.
fn format_badge(attachment: &Value) -> Js {
    let a = |key: &str| get(attachment, key, "attachment");
    if truthy(&a("legacy")?) {
        return Ok(Value::str("Legacy session"));
    }
    let status = a("worktreeStatus")?;
    if status.is_str("missing") {
        return Ok(Value::str("Worktree missing"));
    }
    if status.is_str("not-a-repo") {
        return Ok(Value::str("Not a repo"));
    }
    if status.is_str("invalid") || (truthy(&a("attentionReason")?) && !plant::on("session-worktree-contract-attention-unbadged")) {
        return Ok(Value::str("Needs attention"));
    }
    let head = a("headState")?;
    if head.is_str("detached") {
        return Ok(Value::str("Detached HEAD"));
    }
    if head.is_str("unborn") && !plant::on("session-worktree-contract-unborn-unbadged") {
        return Ok(Value::str("Unborn branch"));
    }
    let branch = a("branch")?;
    if truthy(&branch) {
        return Ok(Value::String(string::concat(&[&s("Current branch: "), &to_string(&branch)?])));
    }
    Ok(Value::str("No branch"))
}

/// `getSessionWorktreeRepairActions(attachment)`.
fn repair_actions(attachment: &Value) -> Js {
    let status = get(attachment, "worktreeStatus", "attachment.worktreeStatus")?;
    let repairable = status.is_str("missing") || (status.is_str("invalid") && !plant::on("session-worktree-contract-invalid-unrepaired"));
    Ok(Value::Object(Obj::array(if repairable {
        vec![Value::str("open-without-worktree-features")]
    } else {
        Vec::new()
    })))
}

/// `getMutationBlockingReasons(attachment, gitStatus)`.
fn mutation_blocking_reasons(attachment: &Value, git_status: &Value) -> Js {
    let mut reasons = Vec::new();
    if truthy(git_status) && matches!(get(git_status, "isClean", "gitStatus.isClean")?, Value::Bool(false)) {
        let dirty_files = get_opt(&get(git_status, "files", "gitStatus.files")?, "length");
        reasons.push(if dirty_files.is_nullish() || plant::on("session-worktree-contract-dirty-count-dropped") {
            record(&[("reason", Value::str("dirty"))])
        } else {
            record(&[("reason", Value::str("dirty")), ("dirtyFiles", dirty_files)])
        });
    }
    if !truthy(attachment) {
        return Ok(Value::Object(Obj::array(reasons)));
    }
    let status = get(attachment, "worktreeStatus", "attachment.worktreeStatus")?;
    if status.is_str("missing") {
        reasons.push(record(&[("reason", Value::str("missing"))]));
    }
    if get(attachment, "worktreeStatus", "attachment.worktreeStatus")?.is_str("invalid") {
        reasons.push(record(&[("reason", Value::str("invalid"))]));
    }
    let attention = get(attachment, "attentionReason", "attachment.attentionReason")?;
    if truthy(&attention) && !plant::on("session-worktree-contract-attention-unblocked") {
        reasons.push(record(&[("reason", Value::str("attention")), ("attentionReason", attention)]));
    }
    Ok(Value::Object(Obj::array(reasons)))
}

/// `text.split('/').pop()`.
fn last_segment(value: &Value, expression: &str) -> Js {
    let Value::String(text) = value else {
        return Err(error(
            "TypeError",
            &format!("client-engine: {expression}.split of a {} is not reproduced", type_of(value)),
        ));
    };
    Ok(Value::String(string::split_by(text, &s("/")).pop().unwrap_or_else(|| s(""))))
}

/// `buildSessionTargetOptions(input)`.
fn build_session_target_options(input: &Value) -> Js {
    let mut options = Vec::new();
    let project_root = get(input, "projectRoot", "input.projectRoot")?;
    if truthy(&project_root) && !matches!(get(input, "includeRoot", "input.includeRoot")?, Value::Bool(false)) {
        let mut label = get(input, "rootBranch", "input.rootBranch")?;
        if !truthy(&label) || plant::on("session-worktree-contract-root-branch-ignored") {
            label = last_segment(&project_root, "input.projectRoot")?;
        }
        if !truthy(&label) {
            label = project_root.clone();
        }
        options.push(record(&[("value", project_root.clone()), ("label", label), ("kind", Value::str("root"))]));
    }
    let pending = get(input, "pendingBootstrapDirectory", "input.pendingBootstrapDirectory")?;
    let pending_normalized = if truthy(&pending) { normalize_path(&pending)? } else { Value::Null };
    for worktree in iterate(&get(input, "worktrees", "input.worktrees")?, "input.worktrees")? {
        let normalized = normalize_path(&get(&worktree, "path", "wt.path")?)?;
        if strict_equals(&normalized, &get(input, "projectRoot", "input.projectRoot")?) && !plant::on("session-worktree-contract-root-worktree-listed") {
            continue;
        }
        let is_pending = strict_equals(&normalized, &pending_normalized) != plant::on("session-worktree-contract-pending-inverted");
        let branch = get(&worktree, "branch", "wt.branch")?;
        let mut label = if branch.is_nullish() {
            Value::Undefined
        } else {
            Value::String(super::projection::trim_text(&branch, "wt.branch")?)
        };
        if !truthy(&label) {
            label = get(&worktree, "label", "wt.label")?;
        }
        if !truthy(&label) {
            label = last_segment(&normalized, "normalizedPath")?;
        }
        if !truthy(&label) {
            label = normalized.clone();
        }
        options.push(record(&[
            ("value", normalized),
            ("label", label),
            ("kind", Value::str("worktree")),
            ("pending", if is_pending { Value::Bool(true) } else { Value::Undefined }),
        ]));
    }
    Ok(Value::Object(Obj::array(options)))
}
