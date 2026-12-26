//! From the list to the rows a window shows: what is collapsed, what is
//! searched for. Pure and cheap enough for a keystroke: a search compares
//! words that are ready in the snapshot.

use std::collections::HashSet;
use std::sync::Arc;

use super::{Dot, Group, Kind, List, Node, Project, Session};

/// A group shows this many sessions until it is asked for the others (`SessionGroupSection.tsx`).
pub const SHOWN: usize = 10;

/// What one window decided. Groups go by [`group_key`].
#[derive(Debug, Clone, Default)]
pub struct Choices {
    /// Projects whose state differs from the one the server knows.
    pub toggled_projects: HashSet<String>,
    /// Groups whose state differs from the usual one: the archive collapsed, the others not.
    pub toggled_groups: HashSet<String>,
    pub whole_groups: HashSet<String>,
    pub expanded_sessions: HashSet<String>,
    /// Trimmed and in lower case (`SessionSidebar.tsx`); empty when nothing is searched for.
    pub query: String,
}

pub fn group_key(project: &str, group: &str) -> String {
    format!("{project}:{group}")
}

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Project {
        id: String,
        name: String,
        description: String,
        collapsed: bool,
    },
    Group {
        key: String,
        name: String,
        kind: Kind,
        collapsed: bool,
    },
    Session(SessionRow),
    /// A group without sessions, in the archive's words or the others'.
    Empty {
        group: String,
        archive: bool,
    },
    /// How many more there are.
    More {
        group: String,
        count: usize,
    },
    Fewer {
        group: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    /// The archive may show a session a second time.
    pub key: String,
    pub session: Arc<Session>,
    pub dot: Dot,
    pub permissions: usize,
    pub depth: usize,
    /// Whether it has sessions below it, and whether they show.
    pub expanded: Option<bool>,
}

/// A node with the children a search left, all of them without one.
struct Found<'a> {
    node: &'a Node,
    children: Vec<Found<'a>>,
}

/// `filterSessionNodesForSearch`: one that matches keeps everything below it, one above a match keeps that.
fn found<'a>(nodes: &'a [Node], query: &str) -> Vec<Found<'a>> {
    nodes
        .iter()
        .filter_map(|node| {
            let matches = query.is_empty() || node.session.words.contains(query);
            let children = found(&node.children, if matches { "" } else { query });
            (matches || !children.is_empty()).then_some(Found { node, children })
        })
        .collect()
}

fn count(nodes: &[Found]) -> usize {
    nodes.iter().map(|found| 1 + count(&found.children)).sum()
}

/// The rows, and how many things match the search (`searchMatchCount`).
pub fn rows(list: &List, choices: &Choices) -> (Vec<Row>, usize) {
    let (mut rows, mut matches) = (vec![], 0);
    let query = choices.query.as_str();
    for project in &list.projects {
        let groups: Vec<(&Group, Vec<Found>)> = project
            .groups
            .iter()
            .filter_map(|group| {
                let sessions = found(&group.sessions, query);
                if query.is_empty() {
                    return Some((group, sessions));
                }
                let named = group.words.contains(query);
                let sum = count(&sessions) + usize::from(named);
                matches += sum;
                (sum > 0).then_some((group, sessions))
            })
            .collect();
        if groups.is_empty() && !query.is_empty() {
            continue;
        }
        let collapsed = project.collapsed != choices.toggled_projects.contains(&project.id);
        rows.push(Row::Project {
            id: project.id.clone(),
            name: project.name.clone(),
            description: project.description.clone(),
            collapsed,
        });
        if !collapsed {
            groups.iter().for_each(|(group, sessions)| add(&mut rows, project, group, sessions, choices));
        }
    }
    (rows, matches)
}

fn add(rows: &mut Vec<Row>, project: &Project, group: &Group, sessions: &[Found], choices: &Choices) {
    let key = group_key(&project.id, &group.id);
    let (archive, searching) = (group.kind == Kind::Archived, !choices.query.is_empty());
    let collapsed = !searching && archive != choices.toggled_groups.contains(&key);
    if group.headed {
        rows.push(Row::Group {
            key: key.clone(),
            name: group.name.clone(),
            kind: group.kind,
            collapsed,
        });
        if collapsed {
            return;
        }
    }
    if sessions.is_empty() {
        rows.push(Row::Empty { group: key, archive });
        return;
    }
    let whole = choices.whole_groups.contains(&key);
    let shown = if archive || searching || whole {
        sessions.len()
    } else {
        sessions.len().min(SHOWN)
    };
    sessions[..shown].iter().for_each(|found| walk(rows, &key, found, 0, choices));
    if shown < sessions.len() {
        rows.push(Row::More {
            group: key,
            count: sessions.len() - shown,
        });
    } else if whole && sessions.len() > SHOWN {
        rows.push(Row::Fewer { group: key });
    }
}

/// `flattenSessionRows`.
fn walk(rows: &mut Vec<Row>, group: &str, found: &Found, depth: usize, choices: &Choices) {
    let node = found.node;
    let open = !choices.query.is_empty() || choices.expanded_sessions.contains(&node.session.id);
    rows.push(Row::Session(SessionRow {
        key: format!("{group}:{}", node.session.id),
        session: node.session.clone(),
        dot: node.dot,
        permissions: node.permissions,
        depth,
        expanded: (!found.children.is_empty()).then_some(open),
    }));
    if open {
        found.children.iter().for_each(|child| walk(rows, group, child, depth + 1, choices));
    }
}

/// Where the query stands in a text, as byte ranges, to mark it (`renderHighlightedText`).
pub fn marks(text: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    let lower = text.to_lowercase();
    // A letter whose lower case is longer or shorter moves the places; then nothing is marked rather than the wrong letters.
    if query.is_empty() || lower.len() != text.len() {
        return vec![];
    }
    let ranges = lower.match_indices(query).map(|(at, found)| at..at + found.len());
    ranges
        .filter(|range| text.is_char_boundary(range.start) && text.is_char_boundary(range.end))
        .collect()
}
