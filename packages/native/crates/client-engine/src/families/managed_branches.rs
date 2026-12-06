//! `packages/ui/src/lib/worktrees/managedBranches.ts` (family `managed-branches`, package C29): managed branch names
//! and the granted-branch filters over projects and worktrees. Pure; its five regular expressions run on the engine's
//! regex engine. A value the TypeScript calls a string method on that is no string is a TypeError of the engine's own
//! (compared by class and site, CD2).

use crate::js::regex::Literal;
use crate::js::{Js, Obj, Str, Value, error, get, get_opt, iterate, string, truthy, type_of};
use crate::plant;

pub const EXPORTS: &[&str] = &[
    "normalizeManagedBranchName",
    "isManagedBranchGranted",
    "filterBranchNamesByGrantedBranches",
    "filterBranchBackedWorktrees",
    "filterWorktreesByGrantedBranches",
];

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let arg = |index| super::arg(args, index);
    Some(match export {
        "normalizeManagedBranchName" => normalize(&arg(0)).map(Value::String),
        "isManagedBranchGranted" => is_granted(&arg(0), &arg(1)).map(Value::Bool),
        "filterBranchNamesByGrantedBranches" => filter_branch_names(&arg(0), &arg(1)),
        "filterBranchBackedWorktrees" => filter_branch_backed(&arg(0)),
        "filterWorktreesByGrantedBranches" => filter_worktrees(&arg(0), &arg(1), args.get(2).cloned().unwrap_or(Value::Undefined)),
        _ => return None,
    })
}

static REFS_HEADS: Literal = Literal::new(r"^refs\/heads\/", "");
static HEADS: Literal = Literal::new(r"^heads\/", "");
static REFS_REMOTES: Literal = Literal::new(r"^refs\/remotes\/[^/]+\/", "");
static REMOTES: Literal = Literal::new(r"^remotes\/[^/]+\/", "");
static TRAILING_SEPARATORS: Literal = Literal::new(r"[\\/]+$", "");

fn not_a_string(value: &Value, method: &str) -> Value {
    error("TypeError", &format!("client-engine: value.{method} of a {} is not reproduced", type_of(value)))
}

/// `normalizeManagedBranchName(value)`: trimmed, then each prefix rule once, in order.
fn normalize(value: &Value) -> Js<Str> {
    let Value::String(text) = value else {
        return Err(not_a_string(value, "trim"));
    };
    let mut name: Str = if plant::on("mb-untrimmed") { text.clone() } else { string::trim(text).into() };
    let mut rules = vec![&REFS_HEADS, &HEADS, &REFS_REMOTES, &REMOTES];
    if plant::on("mb-remotes-kept") {
        rules.truncate(2);
    }
    if plant::on("mb-heads-rule-first") {
        rules.swap(0, 1);
    }
    for rule in rules {
        name = rule.replace(&name, "");
    }
    Ok(name)
}

/// `normalizePath(value)`: trailing separators dropped.
fn normalize_path(value: &Value) -> Js<Str> {
    let Value::String(text) = value else {
        return Err(not_a_string(value, "replace"));
    };
    if plant::on("mb-path-separators-kept") {
        return Ok(text.clone());
    }
    Ok(TRAILING_SEPARATORS.replace(text, ""))
}

/// `value || ''`.
fn or_empty(value: Value) -> Value {
    if truthy(&value) { value } else { Value::str("") }
}

/// `array.filter`/`.map` on what is no array is a TypeError of the engine's own.
fn elements(value: &Value, expression: &str) -> Js<Vec<Value>> {
    match value {
        Value::Object(object) if object.is_array() => iterate(value, expression),
        _ => Err(error(
            "TypeError",
            &format!("client-engine: {expression} of a {} is not reproduced", type_of(value)),
        )),
    }
}

/// `grantedBranchNames(project)`: the normalized non-empty names of the project's branch rows, as a set.
fn granted_branch_names(project: &Value) -> Js<Vec<Str>> {
    let branches = or_value(get(project, "branches", "project.branches")?);
    let mut names: Vec<Str> = Vec::new();
    for branch in elements(&branches, "(project.branches || []).map")? {
        let name = get_opt(&branch, "name");
        let name = if matches!(name, Value::String(_)) && !plant::on("mb-branch-name-ignored") {
            name
        } else {
            Value::str("")
        };
        let normalized = normalize(&name)?;
        if !normalized.is_empty() && !names.contains(&normalized) {
            names.push(normalized);
        }
    }
    Ok(names)
}

/// `project.branches || []`.
fn or_value(branches: Value) -> Value {
    if truthy(&branches) { branches } else { Value::Object(Obj::array(Vec::new())) }
}

/// `isManagedBranchGranted(project, branch)`: the project is read only when the branch normalizes to a name.
fn is_granted(project: &Value, branch: &Value) -> Js<bool> {
    let normalized = normalize(&or_empty(branch.clone()))?;
    if normalized.is_empty() {
        return Ok(plant::on("mb-empty-branch-granted"));
    }
    Ok(granted_branch_names(project)?.contains(&normalized))
}

/// `filterBranchNamesByGrantedBranches(branches, project)`.
fn filter_branch_names(branches: &Value, project: &Value) -> Js {
    let granted = granted_branch_names(project)?;
    let mut kept = Vec::new();
    for branch in elements(branches, "branches.filter")? {
        let normalized = if plant::on("mb-names-unnormalized") {
            match &branch {
                Value::String(text) => text.clone(),
                other => return Err(not_a_string(other, "trim")),
            }
        } else {
            normalize(&branch)?
        };
        if granted.contains(&normalized) {
            kept.push(branch);
        }
    }
    Ok(Value::Object(Obj::array(kept)))
}

/// `filterBranchBackedWorktrees(worktrees)`.
fn filter_branch_backed(worktrees: &Value) -> Js {
    let mut kept = Vec::new();
    for worktree in elements(worktrees, "worktrees.filter")? {
        let detached = get(&worktree, "headState", "worktree.headState")?.is_str("detached");
        if detached && !plant::on("mb-detached-kept") {
            continue;
        }
        if !normalize(&or_empty(get(&worktree, "branch", "worktree.branch")?))?.is_empty() || plant::on("mb-empty-branch-backed") {
            kept.push(worktree);
        }
    }
    Ok(Value::Object(Obj::array(kept)))
}

/// `filterWorktreesByGrantedBranches(worktrees, project, visibleDirectories = [])`.
fn filter_worktrees(worktrees: &Value, project: &Value, visible: Value) -> Js {
    let granted = granted_branch_names(project)?;
    let visible = if matches!(visible, Value::Undefined) {
        Value::Object(Obj::array(Vec::new()))
    } else {
        visible
    };
    let visible_paths = match &visible {
        Value::Null => {
            return Err(error("TypeError", "client-engine: Array.from of null is not reproduced"));
        }
        _ => iterate(&visible, "Array.from(visibleDirectories, normalizePath)")?
            .iter()
            .map(normalize_path)
            .collect::<Js<Vec<Str>>>()?,
    };
    let project_root = normalize_path(&get(project, "path", "project.path")?)?;
    let mut kept = Vec::new();
    for worktree in elements(worktrees, "worktrees.filter")? {
        let branch = normalize(&or_empty(get(&worktree, "branch", "worktree.branch")?))?;
        if granted.contains(&branch) && !plant::on("mb-grants-ignored") {
            kept.push(worktree);
            continue;
        }
        let path = normalize_path(&get(&worktree, "path", "worktree.path")?)?;
        if plant::on("mb-root-visible") || path != project_root {
            let path = normalize_path(&get(&worktree, "path", "worktree.path")?)?;
            if visible_paths.contains(&path) {
                kept.push(worktree);
            }
        }
    }
    Ok(Value::Object(Obj::array(kept)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_each_prefix_once_in_order() {
        let n = |text: &str| String::from_utf16(&normalize(&Value::str(text)).unwrap()).unwrap();
        assert_eq!(n(" refs/heads/refs/remotes/origin/main "), "main");
        assert_eq!(n("refs/heads/heads/feature"), "feature");
        assert_eq!(n("refs/tags/v1"), "refs/tags/v1");
        assert_eq!(n("remotes//x"), "remotes//x");
    }
}
