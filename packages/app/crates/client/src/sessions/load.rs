//! The server's answers as the list's plain values.

use std::collections::HashMap;

use crate::engine::{Engine, Value, elements, member, number, text};

use super::Session;
use super::rows::{Named, Repository, Worktree, normalized};

/// Sessions a person never opens (`lib/sessionVisibility.ts`, `lib/git/gitGenerationSessions.ts`).
const HIDDEN: &[&str] = &[
    "Commit generation workflow",
    "smartfetch-secondary",
    "DevRyan text generation (internal)",
    "DevRyan title generation (internal)",
];

/// One of the store's records; nothing when it has no id.
pub fn session(engine: &mut Engine, record: &Value) -> Option<Session> {
    let id = text(record, "id").filter(|id| !id.is_empty())?;
    let raw = text(record, "title").unwrap_or_default();
    let title = engine.title(record).unwrap_or_else(|_| raw.clone());
    let own = text(record, "directory");
    let worktree = text(&member(record, "project"), "worktree");
    let time = member(record, "time");
    let archived = member(&time, "archived");
    // `resolveGlobalSessionDirectory`: trimmed, unlike everywhere else.
    let place = [&own, &worktree].into_iter().flatten().map(|path| path.trim()).find_map(normalized);
    let directory = own.as_deref().and_then(normalized);
    Some(Session {
        words: format!("{title} {}", directory.as_deref().unwrap_or_default()).to_lowercase(),
        title,
        worktree: worktree.as_deref().and_then(normalized),
        place: place.map(|place| place.to_lowercase()),
        parent: text(record, "parentID").filter(|parent| !parent.is_empty()),
        counsellor: counsellor(raw.trim()),
        hidden: HIDDEN.contains(&raw.trim()),
        created: number(&member(&time, "created")).unwrap_or_default(),
        archived: devryan_client_engine::js::truthy(&archived),
        archived_at: number(&archived).unwrap_or_default(),
        directory,
        id,
    })
}

/// `/^Counsellor\s+(\d+)\s*:/i`.
fn counsellor(title: &str) -> Option<f64> {
    let rest = title.get(..10).filter(|word| word.eq_ignore_ascii_case("counsellor")).map(|_| &title[10..])?;
    let digits = rest.trim_start();
    let end = digits.find(|digit: char| !digit.is_ascii_digit())?;
    let ends = digits[end..].trim_start().starts_with(':');
    (digits.len() < rest.len() && end > 0 && ends).then(|| digits[..end].parse().ok()).flatten()
}

/// What the list takes from `GET /api/config/settings`.
#[derive(Debug, Default, PartialEq)]
pub struct Settings {
    pub home: Option<String>,
    pub projects: Vec<Named>,
    pub last_open: Option<String>,
}

pub fn settings(answer: &Value) -> Settings {
    let projects: Vec<Named> = elements(&member(answer, "projects"))
        .unwrap_or_default()
        .iter()
        .filter_map(|project| {
            Some(Named {
                id: text(project, "id").filter(|id| !id.is_empty())?,
                path: text(project, "path").filter(|path| !path.is_empty())?,
                label: text(project, "label"),
                collapsed: matches!(member(project, "sidebarCollapsed"), Value::Bool(true)),
            })
        })
        .collect();
    let active = text(answer, "activeProjectId");
    let active = projects.iter().find(|project| Some(&project.id) == active.as_ref()).or(projects.first());
    Settings {
        last_open: active.and_then(|project| normalized(&project.path)),
        home: text(answer, "homeDirectory"),
        projects,
    }
}

/// `git worktree list` of a project (`GET /api/git/worktrees`): the first is the repository's main one, whose
/// branch is the project's (`getRootBranch`). None at all: not the top of a repository.
pub fn repository(project: &str, answer: &Value) -> Option<Repository> {
    let trees = elements(answer)?;
    let branch = |tree: &Value| branch_name(&text(tree, "branch").unwrap_or_default());
    let main = trees.first()?;
    let main_path = text(main, "path").as_deref().and_then(normalized);
    let worktrees = trees
        .iter()
        .filter_map(|tree| {
            let path = text(tree, "path").as_deref().and_then(normalized)?;
            let branch = branch(tree);
            let other = path != project && Some(&path) != main_path.as_ref();
            // One on no branch is not shown (`filterBranchBackedWorktrees`).
            (other && !branch.is_empty()).then(|| Worktree {
                path,
                label: branch.clone(),
                branch,
            })
        })
        .collect();
    Some(Repository {
        branch: Some(branch(main)).filter(|branch| !branch.is_empty()),
        worktrees,
    })
}

fn branch_name(name: &str) -> String {
    let name = name.trim();
    name.strip_prefix("refs/heads/").unwrap_or(name).to_owned()
}

/// `GET /api/session-activity`: the sessions that work.
pub fn working(answer: &Value) -> Vec<(String, Value)> {
    let Some(sessions) = answer.as_object() else { return vec![] };
    devryan_client_engine::js::own_entries(sessions)
        .into_iter()
        .filter(|(_, activity)| member(activity, "type").is_str("busy"))
        .map(|(id, _)| {
            (
                String::from_utf16_lossy(&id),
                crate::engine::parse(b"{\"type\":\"busy\"}").unwrap_or(Value::Null),
            )
        })
        .collect()
}

/// The questions or permissions of a directory, by session.
pub fn waiting(answer: &Value) -> HashMap<String, Vec<Value>> {
    let mut waiting: HashMap<String, Vec<Value>> = HashMap::new();
    for request in elements(answer).unwrap_or_default() {
        if let (Some(session), Some(_)) = (text(&request, "sessionID"), text(&request, "id")) {
            waiting.entry(session).or_default().push(request);
        }
    }
    // The reducer finds one by a binary search over the ids.
    for requests in waiting.values_mut() {
        requests.sort_by_key(|request| text(request, "id").map(|id| id.encode_utf16().collect::<Vec<_>>()));
    }
    waiting
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::parse;

    #[test]
    fn a_counsellor_is_numbered_as_the_page_reads_it() {
        let read = [
            "Counsellor 12: a",
            "counsellor  3 :b",
            "Counsellor12: a",
            "Counsellor x: a",
            "Counsellor 1",
            "é",
        ]
        .map(counsellor);
        assert_eq!(read, [Some(12.0), Some(3.0), None, None, None, None]);
    }

    #[test]
    fn the_first_worktree_gives_the_branch_and_the_others_are_listed_when_on_one() {
        let answer = br#"[{"path":"/main/","branch":"refs/heads/dev"},{"path":"/code/app","branch":"mine"},{"path":"/t/a","branch":"a"},{"path":"/t/b","branch":""},{"no":1}]"#;
        let repository = repository("/code/app", &parse(answer).unwrap()).unwrap();
        assert_eq!(repository.branch.as_deref(), Some("dev"));
        assert_eq!(
            repository.worktrees,
            [Worktree {
                path: "/t/a".into(),
                branch: "a".into(),
                label: "a".into()
            }]
        );
        assert_eq!(super::repository("/x", &parse(b"[]").unwrap()), None);
    }

    #[test]
    fn answers_of_another_shape_are_an_empty_list() {
        for answer in ["null", "[]", "{\"projects\":3}", "{\"projects\":[1,{\"id\":2}]}", "\"text\""] {
            let answer = parse(answer.as_bytes()).unwrap();
            assert_eq!(settings(&answer), Settings::default());
            assert!(working(&answer).is_empty() && waiting(&answer).is_empty());
        }
    }
}
