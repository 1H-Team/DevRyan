//! The list against what today's sidebar makes of the same sessions.
//! `session-rows.json` is written by
//! `packages/ui/src/components/session/sidebar/appSessionRows.oracle.test.tsx`,
//! which also fails when the sidebar no longer answers the same.

use std::collections::HashMap;
use std::sync::Arc;

use devryan_app_client::engine::{Engine, parse};
use devryan_app_client::sessions::dot::{Dot, Facts, Plan};
use devryan_app_client::sessions::rows::{Doing, Input, Named, Own, Repository, Worktree, normalized, projects};
use devryan_app_client::sessions::view::{Choices, Row, rows};
use devryan_app_client::sessions::{Group, Kind, List, Node, Project, Session, load};
use serde_json::{Value, json};

fn oracle() -> Value {
    serde_json::from_str(include_str!("session-rows.json")).unwrap()
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn sessions(engine: &mut Engine, records: &Value) -> Vec<Arc<Session>> {
    let records = records.as_array().unwrap().iter();
    records
        .map(|record| Arc::new(load::session(engine, &parse(record.to_string().as_bytes()).unwrap()).unwrap()))
        .collect()
}

fn list(engine: &mut Engine, case: &Value) -> Vec<Project> {
    let named = |project: &Value| Named {
        id: text(&project["id"]).unwrap(),
        path: text(&project["path"]).unwrap(),
        label: text(&project["label"]),
        collapsed: false,
    };
    let tree = |tree: &Value| Worktree {
        path: text(&tree["path"]).unwrap(),
        branch: text(&tree["branch"]).unwrap(),
        label: text(&tree["label"]).unwrap(),
    };
    let repositories: HashMap<String, Repository> = case["repositories"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(path, repository)| {
            let worktrees = repository["worktrees"].as_array().unwrap().iter().map(tree).collect();
            (
                path.clone(),
                Repository {
                    branch: text(&repository["branch"]),
                    worktrees,
                },
            )
        })
        .collect();
    let strings = |value: &Value| value.as_array().unwrap().iter().filter_map(text).collect::<Vec<_>>();
    projects(&Input {
        home: case["home"].as_str(),
        projects: &case["projects"].as_array().unwrap().iter().map(named).collect::<Vec<_>>(),
        repositories: &repositories,
        active: &sessions(engine, &case["active"]),
        archived: &sessions(engine, &case["archived"]),
        prompted: &case["activity"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(id, at)| (id.clone(), at.as_f64().unwrap()))
            .collect(),
        own: &Own {
            pinned: strings(&case["pinned"]).into_iter().collect(),
            order: case["groupOrder"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(id, order)| (id.clone(), strings(order)))
                .collect(),
        },
        doing: &|_| Doing::default(),
    })
}

fn tree(nodes: &[Node]) -> Value {
    let one = |node: &Node| {
        let mut one = json!({ "id": node.session.id });
        if node.ancestor {
            one["ancestor"] = json!(true);
        }
        if !node.children.is_empty() {
            one["children"] = tree(&node.children);
        }
        one
    };
    Value::Array(nodes.iter().map(one).collect())
}

fn group(group: &Group, sessions: Value) -> Value {
    json!({ "id": group.id, "name": group.name, "description": group.description, "directory": group.directory, "sessions": sessions })
}

fn all(projects: &[Project]) -> Value {
    let one = |project: &Project| json!({ "id": project.id, "name": project.name, "groups": project.groups.iter().map(|one| group(one, tree(&one.sessions))).collect::<Vec<_>>() });
    json!({ "projects": projects.iter().map(one).collect::<Vec<_>>() })
}

/// The rows of a search, as the tree they stand for.
fn searched(list: &List, query: &str) -> Value {
    let (rows, matches) = rows(
        list,
        &Choices {
            query: query.into(),
            ..Choices::default()
        },
    );
    let mut found: Vec<Value> = vec![];
    let mut groups: Vec<(String, Vec<(usize, String)>)> = vec![];
    let nested = |rows: &[(usize, String)]| {
        fn at(rows: &[(usize, String)], depth: usize) -> Vec<Value> {
            let starts: Vec<usize> = (0..rows.len()).filter(|index| rows[*index].0 == depth).collect();
            let ends = starts.iter().skip(1).copied().chain([rows.len()]);
            starts
                .iter()
                .zip(ends)
                .map(|(start, end)| {
                    let below = at(&rows[start + 1..end], depth + 1);
                    if below.is_empty() {
                        json!({ "id": rows[*start].1 })
                    } else {
                        json!({ "id": rows[*start].1, "children": below })
                    }
                })
                .collect()
        }
        Value::Array(at(rows, 0))
    };
    for project in &list.projects {
        // A search is over all groups, so a group's rows are found by its key; an unheaded one has none.
        groups.clear();
        for row in &rows {
            match row {
                Row::Session(row) => {
                    for group in &project.groups {
                        if row.key == format!("{}:{}:{}", project.id, group.id, row.session.id) {
                            match groups.iter_mut().find(|(id, _)| *id == group.id) {
                                Some((_, sessions)) => sessions.push((row.depth, row.session.id.clone())),
                                None => groups.push((group.id.clone(), vec![(row.depth, row.session.id.clone())])),
                            }
                        }
                    }
                }
                Row::Group { key, .. } | Row::Empty { group: key, .. } => {
                    if let Some(id) = key.strip_prefix(&format!("{}:", project.id))
                        && project.groups.iter().any(|group| group.id == id)
                        && !groups.iter().any(|(known, _)| known == id)
                    {
                        groups.push((id.into(), vec![]));
                    }
                }
                _ => {}
            }
        }
        if !groups.is_empty() {
            let of = |id: &str| project.groups.iter().find(|group| group.id == id).unwrap();
            let groups: Vec<Value> = groups.iter().map(|(id, sessions)| group(of(id), nested(sessions))).collect();
            found.push(json!({ "id": project.id, "name": project.name, "groups": groups }));
        }
    }
    json!({ "query": query, "matches": matches, "projects": found })
}

/// The oracle tells of ancestors in a search too, which no row of it shows.
fn without_ancestors(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.remove("ancestor");
            object.values_mut().for_each(without_ancestors);
        }
        Value::Array(list) => list.iter_mut().for_each(without_ancestors),
        _ => {}
    }
}

fn assert_same(what: &str, ours: &Value, theirs: &Value) {
    if ours == theirs {
        return;
    }
    let lines = |value: &Value| serde_json::to_string_pretty(value).unwrap();
    let (ours, theirs) = (lines(ours), lines(theirs));
    let at = ours.lines().zip(theirs.lines()).position(|(ours, theirs)| ours != theirs).unwrap_or_default();
    let around = |text: &str| text.lines().skip(at.saturating_sub(12)).take(24).collect::<Vec<_>>().join("\n");
    panic!(
        "{what}, from line {at}\n--- the app\n{}\n--- today's sidebar\n{}",
        around(&ours),
        around(&theirs)
    );
}

#[test]
fn projects_groups_and_sessions_stand_as_in_todays_sidebar() {
    let mut engine = Engine::new().unwrap();
    for case in oracle()["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let projects = list(&mut engine, case);
        assert_same(name, &all(&projects), &case["expected"]["rows"]);
        assert!(projects.iter().zip(case["projects"].as_array().unwrap()).all(|(ours, theirs)| {
            let repository = &case["repositories"][normalized(theirs["path"].as_str().unwrap()).unwrap()];
            ours.groups
                .iter()
                .all(|group| group.headed == (group.kind != Kind::Main || repository["branch"].is_string()))
        }));
    }
}

#[test]
fn a_search_leaves_what_todays_leaves() {
    let mut engine = Engine::new().unwrap();
    for case in oracle()["cases"].as_array().unwrap() {
        let list = List {
            projects: list(&mut engine, case),
            last_open: None,
        };
        for expected in case["expected"]["searches"].as_array().unwrap() {
            let (query, mut expected) = (expected["query"].as_str().unwrap(), expected.clone());
            without_ancestors(&mut expected);
            assert_same(&format!("{} searched for {query}", case["name"]), &searched(&list, query), &expected);
        }
    }
}

#[test]
fn every_dot_is_todays() {
    let dots = oracle()["dots"].as_array().unwrap().clone();
    assert_eq!(dots.len(), 512);
    for dot in dots {
        let dot: Value = serde_json::from_str(dot.as_str().unwrap()).unwrap();
        let is = |key: &str| dot[key].as_bool().unwrap();
        let shown = Dot::of(Facts {
            root: is("root"),
            working: is("working"),
            questions: dot["questions"].as_u64().unwrap() as usize,
            open: is("active"),
            unread: is("unread"),
            completed: is("completed"),
            error: is("error"),
            plan: match dot["plan"].as_str() {
                None => Plan::None,
                Some("proposed") => Plan::Proposed,
                Some("implementing") => Plan::Implementing,
                Some(_) => Plan::Completed,
            },
        });
        let name = match shown {
            Dot::Idle => "idle",
            Dot::Working => "working",
            Dot::Question => "questionRequired",
            Dot::PlanReady => "planReady",
            Dot::PlanCompleted => "planCompleted",
            Dot::Completed => "completed",
            Dot::Error => "error",
        };
        assert_eq!(Some(name), dot["dot"].as_str(), "{dot}");
    }
}
