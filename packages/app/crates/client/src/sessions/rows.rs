//! Projects, groups and sessions in the order of today's sidebar. Each
//! function names the TypeScript it follows, in
//! `packages/ui/src/components/session/sidebar`; `tests/oracle.rs` holds them
//! to what that code answers.
//!
//! Not here, because the server does not have it yet and the page that does
//! keeps it in the browser's storage: pinned sessions, the order a person gave
//! the groups, folders, and worktrees that are gone. The first two are inputs
//! ([`Own`]) that come empty.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use devryan_client_engine::js::Value;
use devryan_client_engine::js::collation::locale_compare;
use devryan_client_engine::js::sort_by;
use objc2_core_foundation::{CFLocale, CFRange, CFString, CFStringCompareFlags};

use super::{Dot, Group, Kind, Node, Project, Session, dot};

/// A project as the settings name it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Named {
    pub id: String,
    pub path: String,
    pub label: Option<String>,
    pub collapsed: bool,
}

/// What git says of a project's directory. A directory without one is no repository, or not known yet.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Repository {
    pub branch: Option<String>,
    /// The other worktrees that are on a branch.
    pub worktrees: Vec<Worktree>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Worktree {
    pub path: String,
    pub branch: String,
    pub label: String,
}

/// What a person arranged.
#[derive(Debug, Clone, Default)]
pub struct Own {
    pub pinned: HashSet<String>,
    /// Group ids by project id.
    pub order: HashMap<String, Vec<String>>,
}

/// What a session is doing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Doing {
    pub working: bool,
    pub questions: usize,
    pub permissions: usize,
}

pub struct Input<'a> {
    pub home: Option<&'a str>,
    pub projects: &'a [Named],
    /// By the project's normalized path.
    pub repositories: &'a HashMap<String, Repository>,
    pub active: &'a [Arc<Session>],
    pub archived: &'a [Arc<Session>],
    /// When each root session was last prompted.
    pub prompted: &'a HashMap<String, f64>,
    pub own: &'a Own,
    pub doing: &'a dyn Fn(&str) -> Doing,
}

/// `normalizePath` of `utils.tsx`.
pub fn normalized(path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let path = path.replace('\\', "/");
    let path = path.trim_end_matches('/');
    Some(if path.is_empty() { "/".into() } else { path.into() })
}

/// `formatPathForDisplay` of `lib/utils.ts`.
fn displayed(path: &str, home: Option<&str>) -> String {
    let short = |path: &str| if path == "/" { "/".to_owned() } else { path.trim_end_matches('/').to_owned() };
    let path = short(path);
    match home.filter(|home| !home.is_empty()).map(short) {
        Some(home) if home != "/" && !home.is_empty() => match path.strip_prefix(&home) {
            Some("") => "~".into(),
            Some(below) if below.starts_with('/') => format!("~{below}"),
            _ => path,
        },
        _ => path,
    }
}

/// `resolveProjectDisplayName` of `lib/projectDisplayName.ts`.
fn project_name(project: &Named, path: &str) -> String {
    match &project.label {
        Some(label) if !label.trim().is_empty() => label.clone(),
        _ => path.rsplit('/').find(|part| !part.is_empty()).unwrap_or("Root").into(),
    }
}

/// `left.localeCompare(right)`.
pub(crate) fn locale(left: &str, right: &str) -> Ordering {
    let units = |text: &str| text.encode_utf16().collect::<Vec<_>>();
    match locale_compare(&units(left), &units(right)) {
        Some(order) => order.total_cmp(&0.0),
        // Text the engine's collation does not cover. The system's is the same one (ICU's).
        None => system_compare(left, right),
    }
}

fn system_compare(left: &str, right: &str) -> Ordering {
    let (left, right, english) = (CFString::from_str(left), CFString::from_str(right), CFString::from_str("en"));
    let locale = CFLocale::new(None, Some(&english));
    let whole = CFRange::new(0, left.length());
    // SAFETY: both strings and the locale live through the call, and the range is the whole of `left`.
    let order = unsafe { left.compare_with_options_and_locale(Some(&right), whole, CFStringCompareFlags::CompareLocalized, locale.as_deref()) };
    order.0.cmp(&0)
}

/// `Array.prototype.sort`: today's comparison is no order when titles of a counsellor are mixed with others,
/// so what comes out depends on how it is sorted. The engine sorts as the page's JavaScript does.
fn sort<T: Clone>(items: &mut Vec<T>, compare: impl Fn(&T, &T) -> Ordering) {
    let at = |value: &Value| value.as_number().unwrap_or_default() as usize;
    let mut order: Vec<Value> = (0..items.len()).map(|index| Value::Number(index as f64)).collect();
    let sorted = sort_by(&mut order, &mut |left, right| Ok(f64::from(compare(&items[at(left)], &items[at(right)]) as i8)));
    if sorted.is_ok() {
        *items = order.iter().map(|index| items[at(index)].clone()).collect();
    }
}

fn down(left: f64, right: f64) -> Ordering {
    right.partial_cmp(&left).unwrap_or(Ordering::Equal)
}

struct Order<'a> {
    prompted: &'a HashMap<String, f64>,
    pinned: &'a HashSet<String>,
}

impl Order<'_> {
    /// `getSessionUserActivityAt`.
    fn prompted(&self, session: &Session) -> Option<f64> {
        if session.parent.is_some() {
            None
        } else {
            self.prompted.get(&session.id).copied()
        }
    }

    /// `compareSessionsByPinnedAndTime`.
    fn live(&self, left: &Session, right: &Session) -> Ordering {
        if let (Some(a), Some(b)) = (left.counsellor, right.counsellor) {
            return down(b, a).then_with(|| locale(&left.id, &right.id));
        }
        let pinned = |session: &Session| self.pinned.contains(&session.id);
        let (a, b) = (self.prompted(left), self.prompted(right));
        pinned(right)
            .cmp(&pinned(left))
            .then_with(|| b.is_some().cmp(&a.is_some()))
            .then_with(|| down(a.unwrap_or(left.created), b.unwrap_or(right.created)))
            .then_with(|| down(left.created, right.created))
            .then_with(|| locale(&right.id, &left.id))
    }

    /// `compareProjectSessions` of `useSessionGrouping.ts`.
    fn project(&self, left: &Session, right: &Session) -> Ordering {
        if left.archived && right.archived {
            archived(left, right)
        } else {
            self.live(left, right)
        }
    }

    /// `compareArchivedBucketSessions` of `useSessionGrouping.ts`.
    fn bucket(&self, left: &Session, right: &Session) -> Ordering {
        right.archived.cmp(&left.archived).then_with(|| self.project(left, right))
    }
}

/// `compareArchivedSessionsByParentAssistantActivity`, without the answers' times: they are not read yet.
fn archived(left: &Session, right: &Session) -> Ordering {
    down(left.archived_at, right.archived_at)
        .then_with(|| down(left.created, right.created))
        .then_with(|| locale(&left.id, &right.id))
}

/// `dedupeSessionsById`: the last of a kind, in the first one's place.
fn once<'a>(sessions: impl IntoIterator<Item = &'a Arc<Session>>) -> Vec<&'a Arc<Session>> {
    let mut places = HashMap::new();
    let mut kept: Vec<&Arc<Session>> = vec![];
    for session in sessions {
        match places.get(session.id.as_str()) {
            Some(at) => kept[*at] = session,
            None => {
                places.insert(session.id.as_str(), kept.len());
                kept.push(session);
            }
        }
    }
    kept
}

/// `buildSessionProjectOwnership`: the project of each session, by its place among the projects' paths.
fn ownership<'a>(paths: &[String], repositories: &HashMap<String, Repository>, sessions: &[&'a Arc<Session>]) -> HashMap<&'a str, String> {
    let mut owners: Vec<(String, &str)> = vec![];
    for path in paths {
        if !owners.iter().any(|(known, _)| known == path) {
            owners.push((path.clone(), path));
        }
    }
    let registered = owners.len();
    let mut trees: Vec<(String, &str)> = vec![];
    for path in owners[..registered].iter().map(|(_, path)| *path) {
        for tree in repositories.get(path).map_or(&[][..], |repository| &repository.worktrees) {
            let Some(directory) = normalized(&tree.path) else { continue };
            if owners[..registered].iter().any(|(known, _)| *known == directory) {
                continue;
            }
            match trees.iter_mut().find(|(known, _)| *known == directory) {
                Some(known) => known.1 = path,
                None => trees.push((directory, path)),
            }
        }
    }
    owners.extend(trees);
    // The longest path wins, and a project over a worktree.
    owners.sort_by_key(|owner| std::cmp::Reverse(owner.0.encode_utf16().count()));
    let mut known: HashMap<&str, Option<&str>> = HashMap::new();
    let mut owner_of = |directory: &'a str| {
        *known.entry(directory).or_insert_with(|| {
            let below = |owner: &str| directory.strip_prefix(owner).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
            owners.iter().find(|(owner, _)| below(owner)).map(|(_, path)| *path)
        })
    };

    let mut by_id: HashMap<&str, &'a Arc<Session>> = HashMap::new();
    for session in sessions {
        let kept = by_id.entry(&session.id).or_insert(session);
        if kept.directory.is_none() && session.directory.is_some() {
            *kept = session;
        }
    }
    let mut owned = HashMap::new();
    for session in by_id.values() {
        // Up through the parents, as long as nothing else says where it belongs.
        let (mut at, mut seen) = (*session, HashSet::new());
        let owner = loop {
            if let Some(directory) = at.directory.as_deref().or(at.worktree.as_deref()) {
                break owner_of(directory);
            }
            if !seen.insert(at.id.as_str()) {
                break None;
            }
            match at.parent.as_deref().and_then(|parent| by_id.get(parent)) {
                Some(parent) => at = parent,
                None => break None,
            }
        };
        if let Some(owner) = owner {
            owned.insert(session.id.as_str(), owner.to_owned());
        }
    }
    owned
}

/// `buildKnownSessionDirectories`, in lower case.
fn known_places(projects: &[Named], repositories: &HashMap<String, Repository>) -> HashSet<String> {
    let trees = repositories.values().flat_map(|repository| &repository.worktrees).map(|tree| &tree.path);
    projects
        .iter()
        .map(|project| &project.path)
        .chain(trees)
        .filter_map(|path| normalized(path))
        .map(|path| path.to_lowercase())
        .collect()
}

/// The whole list (`SessionSidebar.tsx`, from the stores to `projectSections`).
pub fn projects(input: &Input) -> Vec<Project> {
    let known = known_places(input.projects, input.repositories);
    let shown =
        |session: &&Arc<Session>| !session.hidden && (session.archived || known.is_empty() || session.place.as_ref().is_none_or(|place| known.contains(place)));
    let active: Vec<&Arc<Session>> = input.active.iter().filter(shown).collect();
    let paths: Vec<Option<String>> = input.projects.iter().map(|project| normalized(&project.path)).collect();
    let registered: Vec<String> = paths.iter().flatten().cloned().collect();
    let everything = once(active.iter().copied().chain(input.archived));
    let owned = ownership(&registered, input.repositories, &everything);
    let order = Order {
        prompted: input.prompted,
        pinned: &input.own.pinned,
    };

    // One pass over the sessions for all projects. A session is a project's when it is owned by it, or lies in
    // its directory or one of its worktrees, whoever owns that (`collectProjectSessionsForDirectories`).
    let mut places: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, path) in paths.iter().enumerate() {
        let Some(path) = path else { continue };
        places.entry(path).or_default().push(index);
    }
    let mut trees: Vec<(String, usize)> = vec![];
    for (index, path) in paths.iter().enumerate() {
        let repository = path.as_ref().and_then(|path| input.repositories.get(path));
        trees.extend(
            repository
                .iter()
                .flat_map(|repository| &repository.worktrees)
                .filter_map(|tree| Some((normalized(&tree.path)?, index))),
        );
    }
    for (path, index) in &trees {
        let at = places.entry(path).or_default();
        if !at.contains(index) {
            at.push(*index);
        }
    }
    let mut sessions: Vec<Vec<&Arc<Session>>> = vec![vec![]; paths.len()];
    let owners = |session: &Arc<Session>| owned.get(session.id.as_str()).and_then(|path| places.get(path.as_str()).map(|at| (path, at)));
    // Those in a directory of the project, then their descendants without one, then those it owns.
    let mut selected: Vec<HashSet<&str>> = vec![HashSet::new(); paths.len()];
    let mut placeless: Vec<&Arc<Session>> = vec![];
    for session in &active {
        let Some(directory) = session.directory.as_deref().or(session.worktree.as_deref()) else {
            placeless.push(session);
            continue;
        };
        for &index in places.get(directory).into_iter().flatten() {
            selected[index].insert(&session.id);
            sessions[index].push(session);
        }
    }
    for index in 0..paths.len() {
        while {
            let before = selected[index].len();
            for session in &placeless {
                if session.parent.as_deref().is_some_and(|parent| selected[index].contains(parent)) && selected[index].insert(&session.id) {
                    sessions[index].push(session);
                }
            }
            selected[index].len() > before
        } {}
    }
    for session in active.iter().copied().chain(input.archived) {
        let Some((path, at)) = owners(session) else { continue };
        for &index in at {
            if paths[index].as_ref() == Some(path) {
                sessions[index].push(session);
            }
        }
    }
    let mut out = vec![];
    for (index, project) in input.projects.iter().enumerate() {
        let Some(path) = &paths[index] else { continue };
        let mut groups = grouped(input, &order, path, once(sessions[index].iter().copied()));
        if let Some(wanted) = input.own.order.get(&project.id) {
            // `useGroupOrdering.ts`: the ones a person placed, then the rest as they were.
            let at = |group: &Group| wanted.iter().position(|id| *id == group.id).unwrap_or(usize::MAX);
            groups.sort_by_key(at);
        }
        out.push(Project {
            id: project.id.clone(),
            name: project_name(project, path),
            path: path.to_owned(),
            description: displayed(path, input.home),
            collapsed: project.collapsed,
            groups,
        });
    }
    out
}

const ARCHIVED: &str = "__archived__";

/// `buildGroupedSessions` of `useSessionGrouping.ts`.
fn grouped(input: &Input, order: &Order, root: &str, mut sessions: Vec<&Arc<Session>>) -> Vec<Group> {
    sort(&mut sessions, |left, right| order.project(left, right));
    let by_id: HashMap<&str, &Arc<Session>> = sessions.iter().map(|session| (session.id.as_str(), *session)).collect();
    let parent_of = |session: &Session| {
        let parent = by_id.get(session.parent.as_deref()?)?;
        (parent.archived == session.archived).then_some(*parent)
    };
    let mut children: HashMap<&str, Vec<&Arc<Session>>> = HashMap::new();
    for session in &sessions {
        if let Some(parent) = parent_of(session) {
            children.entry(&parent.id).or_default().push(session);
        }
    }
    children.values_mut().for_each(|list| sort(list, |left, right| order.project(left, right)));

    let repository = input.repositories.get(root);
    let mut trees: Vec<(String, &Worktree)> = repository.map_or(vec![], |repository| {
        repository
            .worktrees
            .iter()
            .map(|tree| (normalized(&tree.path).unwrap_or_default(), tree))
            .collect()
    });
    let known: HashSet<String> = trees.iter().map(|(path, _)| path.clone()).collect();
    // `getGroupKey` and `resolveSessionGroupDirectoryKey`.
    let place = |session: &Session| -> String {
        match &session.directory {
            _ if session.archived => ARCHIVED.into(),
            None => ARCHIVED.into(),
            Some(directory) if directory != root && known.contains(directory) => directory.clone(),
            Some(_) => root.into(),
        }
    };
    let mut nodes: HashMap<String, Vec<Node>> = HashMap::new();
    for session in sessions.iter().filter(|session| parent_of(session).is_none()) {
        let place = place(session);
        // Nothing reads the archived ones here; they have a tree of their own below.
        if place != ARCHIVED {
            nodes.entry(place).or_default().push(node(input.doing, session, &children, &|_| false));
        }
    }

    let is_repository = repository.is_some();
    let branch = repository.and_then(|repository| repository.branch.as_deref());
    let label = branch.filter(|branch| is_repository && *branch != "HEAD").unwrap_or_default();
    let group = |id: String, kind, label: &str, branch: Option<&str>, headed, directory: Option<&str>, description: String, sessions| Group {
        words: [label, branch.unwrap_or_default(), &description, directory.unwrap_or_default()]
            .join(" ")
            .to_lowercase(),
        name: branch.map(str::trim).filter(|branch| !branch.is_empty()).unwrap_or(label).into(),
        directory: directory.map(str::to_owned),
        id,
        kind,
        headed,
        description,
        sessions,
    };
    let main = nodes.remove(root).unwrap_or_default();
    let headed = is_repository && branch.is_some_and(|branch| !branch.is_empty());
    let mut groups = vec![group(
        "root".into(),
        Kind::Main,
        label,
        branch,
        headed,
        Some(root),
        displayed(root, input.home),
        main,
    )];

    // Worktrees with sessions first, by their last prompt; the others by name.
    let recency = |path: &str| {
        let sessions = nodes.get(path).map_or(&[][..], Vec::as_slice);
        let prompted = sessions
            .iter()
            .filter_map(|node| order.prompted(&node.session))
            .fold(None, |last: Option<f64>, at| Some(last.map_or(at, |last| last.max(at))));
        let created = || sessions.iter().map(|node| node.session.created).fold(0.0, f64::max);
        (!sessions.is_empty(), prompted.is_some(), prompted.map_or_else(created, |at| at.max(0.0)))
    };
    let recent: HashMap<String, (bool, bool, f64)> = trees.iter().map(|(path, _)| (path.clone(), recency(path))).collect();
    let named = |tree: &Worktree| {
        [&tree.label, &tree.branch, &tree.path]
            .into_iter()
            .find(|name| !name.is_empty())
            .map_or_else(String::new, |name| name.to_lowercase())
    };
    sort(&mut trees, |left, right| {
        let (a, b) = (recent[&left.0], recent[&right.0]);
        let used = if a.0 && b.0 {
            b.1.cmp(&a.1).then_with(|| down(a.2, b.2))
        } else {
            Ordering::Equal
        };
        b.0.cmp(&a.0).then(used).then_with(|| locale(&named(left.1), &named(right.1)))
    });
    for (path, tree) in trees.iter().filter(|(path, _)| path != root) {
        let label = if tree.label.is_empty() {
            path.rsplit('/').next().unwrap_or(path)
        } else {
            &tree.label
        };
        let branch = Some(tree.branch.trim()).filter(|branch| !branch.is_empty());
        let sessions = nodes.get(path).cloned().unwrap_or_default();
        groups.push(group(
            format!("worktree:{path}"),
            Kind::Worktree,
            label,
            branch,
            true,
            Some(path),
            displayed(path, input.home),
            sessions,
        ));
    }

    let bucket = archive(input.doing, order, &sessions, &by_id);
    if !bucket.is_empty() {
        groups.push(group(
            "archived".into(),
            Kind::Archived,
            "Archived",
            None,
            true,
            None,
            "Archived and unassigned sessions".into(),
            bucket,
        ));
    }
    groups
}

/// `buildArchivedSessionTree`: what is archived or has no place, and whatever is above it.
fn archive(doing: &dyn Fn(&str) -> Doing, order: &Order, sessions: &[&Arc<Session>], by_id: &HashMap<&str, &Arc<Session>>) -> Vec<Node> {
    let belongs = |session: &Session| session.archived || session.directory.is_none();
    let mut included: HashSet<&str> = HashSet::new();
    for session in sessions.iter().filter(|session| belongs(session)) {
        let mut at = Some(*session);
        while let Some(session) = at.filter(|session| included.insert(&session.id)) {
            at = session.parent.as_deref().and_then(|parent| by_id.get(parent).copied());
        }
    }
    let parent_of = |session: &'_ Session| session.parent.as_deref().and_then(|parent| included.get(parent).copied());
    let mut children: HashMap<&str, Vec<&Arc<Session>>> = HashMap::new();
    let mut roots = vec![];
    for session in sessions.iter().filter(|session| included.contains(session.id.as_str())) {
        match parent_of(session) {
            Some(parent) => children.entry(parent).or_default().push(session),
            None => roots.push(*session),
        }
    }
    children.values_mut().for_each(|list| sort(list, |left, right| order.bucket(left, right)));
    sort(&mut roots, |left, right| order.bucket(left, right));
    // `SessionGroupSection.tsx` sorts the archive's rows once more.
    sort(&mut roots, |left, right| archived(left, right));
    roots
        .into_iter()
        .map(|session| node(doing, session, &children, &|session| !belongs(session)))
        .collect()
}

fn node(doing: &dyn Fn(&str) -> Doing, session: &Arc<Session>, children: &HashMap<&str, Vec<&Arc<Session>>>, ancestor: &dyn Fn(&Session) -> bool) -> Node {
    let below: Vec<Node> = children
        .get(session.id.as_str())
        .into_iter()
        .flatten()
        .map(|child| node(doing, child, children, ancestor))
        .collect();
    let mut node = Node {
        session: session.clone(),
        dot: Dot::default(),
        permissions: 0,
        ancestor: ancestor(session),
        children: below,
    };
    mark(doing, &mut node);
    node
}

/// Sets a node's own mark from what it and the ones below it are doing (`SessionNodeItem.tsx`).
fn mark(doing: &dyn Fn(&str) -> Doing, node: &mut Node) {
    fn below(doing: &dyn Fn(&str) -> Doing, nodes: &[Node], sum: &mut (bool, usize)) {
        for node in nodes {
            let one = doing(&node.session.id);
            sum.0 |= one.working && one.permissions == 0;
            sum.1 += one.questions;
            below(doing, &node.children, sum);
        }
    }
    let own = doing(&node.session.id);
    let root = node.session.parent.is_none();
    let mut sum = (own.working && own.permissions == 0, own.questions);
    if root {
        below(doing, &node.children, &mut sum);
    }
    node.permissions = own.permissions;
    node.dot = Dot::of(dot::Facts {
        root,
        working: sum.0,
        questions: sum.1,
        ..Default::default()
    });
}

/// Sets every mark anew; the rest of the list stays.
pub fn mark_all(doing: &dyn Fn(&str) -> Doing, projects: &mut [Project]) {
    fn walk(doing: &dyn Fn(&str) -> Doing, nodes: &mut [Node]) {
        for node in nodes {
            walk(doing, &mut node.children);
            mark(doing, node);
        }
    }
    projects
        .iter_mut()
        .flat_map(|project| &mut project.groups)
        .for_each(|group| walk(doing, &mut group.sessions));
}
