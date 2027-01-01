//! The session list: projects, groups and sessions as today's sidebar has
//! them (`packages/ui/src/components/session/sidebar`), with its measures. The
//! page holds what this window decided (what is open, what is searched for,
//! where the keyboard stands); the list comes from the client, and `rows`
//! makes one of the two.
//!
//! The list is one stop of the Tab key. Arrow keys move in it, and since only
//! the rows in view exist, the list itself keeps the focus and names the row.

use std::rc::Rc;
use std::sync::Arc;

use devryan_app_client::Watching;
use devryan_app_client::sessions::rows::normalized;
use devryan_app_client::sessions::view::{Choices, Row, SessionRow, marks, rows};
use devryan_app_client::sessions::{Dot, Kind as Group, List, Sessions};
use devryan_app_ui::controls::{Kind, button};
use devryan_app_ui::{Theme, icons, screens, theme, type_};
use rune::{Cx, Cycle, El, GrowthSpec, Key, KeyEvent, LiveRegion, ScrollSpec, TextEdit, TextHighlight, Tx, col, el, row, text, text_input};

use crate::command::Command;
use crate::launch_report::milestone;
use crate::page::{Page, on};
use crate::server::Server;
use crate::shell::{MAIN, Shell};

const LIST: &str = "sessions";
const SEARCH: &str = "session-search";
/// Of the list; the rest of the window is for the session that is open.
const WIDTH: f32 = 320.0;
/// `SessionStatusDot.tsx`: 2.4 s between 1 and 0.2, all in step.
const BLINK: Cycle = Cycle {
    period: 2.4,
    phase: 0.0,
    stops: &[(0.0, 1.0), (0.5, 0.2), (1.0, 1.0)],
    still: 0.6,
    fps: 15.0,
};

/// A row as it is shown: with its name for the window and its place among its siblings.
#[derive(Debug, Clone, PartialEq)]
struct Line {
    key: String,
    row: Row,
    level: usize,
    place: (usize, usize),
    /// The last of its group, which has room below.
    last: bool,
}

#[derive(Default)]
pub struct SessionsPage {
    server: Option<Server>,
    watching: Option<Watching<Sessions>>,
    sessions: Option<Arc<Sessions>>,
    choices: Choices,
    search: TextEdit,
    lines: Rc<Vec<Line>>,
    matches: usize,
    /// How often `lines` changed.
    version: u64,
    /// The row the keyboard is on.
    cursor: Option<String>,
    focused: bool,
    /// The session that is open.
    current: Option<String>,
    /// The server has not told its list yet: one on the screen is from before its restart.
    awaits: bool,
    /// The directory of a project to show once it has.
    wanted: Option<String>,
}

impl SessionsPage {
    fn list(&self) -> Option<&List> {
        match self.sessions.as_deref() {
            Some(Sessions::Ready(list)) => Some(list),
            _ => None,
        }
    }

    fn lay_out(&mut self) {
        let (rows, matches) = self.list().map_or((vec![], 0), |list| rows(list, &self.choices));
        self.matches = matches;
        let lines = lines(rows);
        if *self.lines != lines {
            self.lines = Rc::new(lines);
            self.version += 1;
        }
        if !self.lines.iter().any(|line| Some(&line.key) == self.cursor.as_ref()) {
            self.cursor = None;
        }
    }

    fn at(&self, key: &str) -> Option<usize> {
        self.lines.iter().position(|line| line.key == key)
    }

    /// Whether a row is open; nothing for one that cannot be.
    fn expanded(row: &Row) -> Option<bool> {
        match row {
            Row::Project { collapsed, .. } | Row::Group { collapsed, .. } => Some(!collapsed),
            Row::Session(session) => session.expanded,
            _ => None,
        }
    }

    fn toggle(&mut self, key: &str) {
        let Some(at) = self.at(key) else { return };
        let searching = !self.choices.query.is_empty();
        let (set, id) = match &self.lines[at].row {
            Row::Project { id, .. } => (&mut self.choices.toggled_projects, id),
            // While something is searched for, these are all open.
            Row::Group { .. } | Row::Session(_) if searching => return,
            Row::Group { key, .. } => (&mut self.choices.toggled_groups, key),
            Row::Session(row) => (&mut self.choices.expanded_sessions, &row.session.id),
            _ => return,
        };
        if !set.remove(id) {
            set.insert(id.clone());
        }
        self.lay_out();
    }

    /// Shows the project of this directory, if the list has it. Nobody else hears of it: a link names it, and
    /// whoever writes a web page writes links.
    fn find(&mut self, directory: &str) {
        let wanted = normalized(directory);
        let found = self
            .list()
            .and_then(|list| list.projects.iter().find(|project| Some(&project.path) == wanted.as_ref()));
        let Some(key) = found.map(|project| format!("project:{}", project.id)) else {
            return eprintln!("devryan-app: a project that is not in the list was not opened");
        };
        self.search = TextEdit::default();
        self.searched();
        if self.at(&key).is_some_and(|at| Self::expanded(&self.lines[at].row) == Some(false)) {
            self.toggle(&key);
        }
        self.cursor = Some(key);
    }

    /// Tells a new client which directories are open: the one the person had open last, and the open session's.
    /// Only what its own list has: another's may be nobody's business here.
    fn open(&self) {
        let (Some(list), Some(server)) = (self.list(), &self.server) else { return };
        let session = self.lines.iter().find_map(|line| match &line.row {
            Row::Session(row) if Some(&row.session.id) == self.current.as_ref() => row.session.directory.as_deref(),
            _ => None,
        });
        list.last_open
            .as_deref()
            .into_iter()
            .chain(session)
            .for_each(|directory| server.client().open(directory));
    }

    /// What a click on a row does, and Return on it.
    fn press(&mut self, key: &str) {
        let Some(at) = self.at(key) else { return };
        self.cursor = Some(key.to_owned());
        match &self.lines[at].row {
            Row::Project { .. } | Row::Group { .. } => self.toggle(key),
            Row::Session(row) => {
                self.current = Some(row.session.id.clone());
                // While the new list is awaited, `open` does this once it is there.
                if let (Some(server), Some(directory), false) = (&self.server, &row.session.directory, self.awaits) {
                    server.client().open(directory);
                }
            }
            Row::More { group, .. } => {
                self.choices.whole_groups.insert(group.clone());
                self.lay_out();
            }
            Row::Fewer { group } => {
                self.choices.whole_groups.remove(group);
                self.lay_out();
            }
            Row::Empty { .. } => {}
        }
        // "Show more" is another row now, or none.
        if self.cursor.is_none() {
            self.cursor = self.lines.get(at).or(self.lines.last()).map(|line| line.key.clone());
        }
    }

    fn key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let mods = event.mods;
        if self.lines.is_empty() || mods.cmd || mods.ctrl || mods.alt {
            return false;
        }
        let last = self.lines.len() - 1;
        let at = self.cursor.as_deref().and_then(|key| self.at(key)).unwrap_or(0);
        let (key, open) = (self.lines[at].key.clone(), Self::expanded(&self.lines[at].row));
        let to = match &event.key {
            Key::Up => at.saturating_sub(1),
            Key::Down => (at + 1).min(last),
            Key::Home => 0,
            Key::End => last,
            Key::PageUp => at.saturating_sub(10),
            Key::PageDown => (at + 10).min(last),
            Key::Right if open == Some(false) => {
                self.toggle(&key);
                at
            }
            Key::Right if open == Some(true) => (at + 1).min(last),
            Key::Left if open == Some(true) && self.choices.query.is_empty() => {
                self.toggle(&key);
                at
            }
            Key::Left => (0..at).rev().find(|above| self.lines[*above].level < self.lines[at].level).unwrap_or(at),
            Key::Enter => {
                self.press(&key);
                return true;
            }
            Key::Text(space) if space == " " => {
                self.press(&key);
                return true;
            }
            _ => return false,
        };
        self.stand(to, tx);
        true
    }

    fn stand(&mut self, at: usize, tx: &mut Tx) {
        if let Some(line) = self.lines.get(at) {
            tx.scroll_into_view_in(LIST, line.key.clone());
            self.cursor = Some(line.key.clone());
        }
    }

    fn searched(&mut self) {
        self.choices.query = self.search.text.trim().to_lowercase();
        self.lay_out();
    }

    fn notice(&self, theme: &Theme) -> El {
        let failure = match self.sessions.as_deref() {
            Some(Sessions::Failed(failure)) => Some(failure),
            _ => None,
        };
        let waiting = if matches!(self.sessions.as_deref(), Some(Sessions::Loading)) {
            "Loading sessions…"
        } else {
            "Starting OpenCode…"
        };
        let words = failure.map_or(waiting.into(), screens::described);
        let colour = if failure.is_some() { theme.error } else { theme.foreground };
        let words = text(words).key("status").role("status").live_region(LiveRegion::Polite);
        let notice = col()
            .center()
            .gap(16.0)
            .px(24.0)
            .child(words.font(type_::TITLE).color(colour.into()).align(rune::Align::Center));
        if failure.is_none() {
            return notice;
        }
        let retry = |page: &mut SessionsPage, _: &mut Tx| {
            if let Some(server) = &page.server {
                server.client().retry();
            }
        };
        notice.child(button(theme, "retry", "Retry", Kind::Default, on(retry)))
    }

    /// `SessionSearchDialog.tsx`'s field, over the list it filters.
    fn field(&self, theme: &Theme, window: String) -> El {
        let input = text_input(&self.search, type_::line())
            .single_line()
            .key(SEARCH)
            .role("searchbox")
            .label("Search sessions...")
            .controls(LIST)
            .placeholder("Search sessions...", theme.muted.into())
            .caret(theme.foreground.into(), theme.primary.faded(0.3).into())
            .color(theme.foreground.into())
            .grow(1.0)
            .min_w(0.0)
            .on_edit_opt(move |shell: &mut Shell| shell.page_mut::<SessionsPage>(Some(&window)).map(|page| &mut page.search))
            .on_input_change(|shell: &mut Shell, tx: &mut Tx| {
                if let Some(page) = shell.page_mut::<SessionsPage>(tx.window_key()) {
                    page.searched();
                }
            })
            .on_input_key(|shell: &mut Shell, event, tx| {
                let Some(page) = shell.page_mut::<SessionsPage>(tx.window_key()) else {
                    return false;
                };
                match event.key {
                    Key::Down if !page.lines.is_empty() => {
                        page.stand(0, tx);
                        tx.focus(LIST, true);
                    }
                    Key::Escape if !page.search.text.is_empty() => {
                        page.search = TextEdit::default();
                        page.searched();
                    }
                    _ => return false,
                }
                true
            });
        let field = row()
            .items_center()
            .h(32.0)
            .px(8.0)
            .gap(8.0)
            .radius(8.0)
            .border(1.0, theme.border.into())
            .fill(theme.background.into())
            .child(icons::SEARCH.show(16.0, theme.muted))
            .child(input);
        if self.choices.query.is_empty() {
            return field;
        }
        let matches = if self.matches == 1 {
            "1 match".into()
        } else {
            format!("{} matches", self.matches)
        };
        let clear = |page: &mut SessionsPage, tx: &mut Tx| {
            page.search = TextEdit::default();
            page.searched();
            tx.focus(SEARCH, false);
        };
        field
            .child(
                text(matches)
                    .font(type_::line())
                    .color(theme.muted.into())
                    .nowrap()
                    .role("status")
                    .live_region(LiveRegion::Polite),
            )
            .child(
                el().key("clear-search")
                    .role("button")
                    .label("Clear Search")
                    .center()
                    .w(20.0)
                    .h(20.0)
                    .radius(4.0)
                    .hover_fill(theme.hover.into())
                    .focusable(true)
                    .on_press(on(clear))
                    .child(icons::CLOSE.show(14.0, theme.muted)),
            )
    }

    fn rows(&self, theme: &Theme) -> El {
        if self.lines.is_empty() {
            let (title, body) = if self.choices.query.is_empty() {
                ("No sessions yet", "Create your first session to start coding.")
            } else {
                ("No matching sessions", "Try a different title, branch, folder, or path.")
            };
            let words = |words: &str| text(words).font(type_::line()).color(theme.muted.into()).align(rune::Align::Center);
            return col()
                .key(LIST)
                .role("status")
                .grow(1.0)
                .items_center()
                .px(12.0)
                .py(24.0)
                .gap(4.0)
                .child(words(title))
                .child(words(body));
        }
        let (lines, dark) = (self.lines.clone(), theme.dark);
        let look = Look {
            query: self.choices.query.clone().into(),
            cursor: self.cursor.clone().filter(|_| self.focused).map(Into::into),
            current: self.current.clone().map(Into::into),
        };
        let (keys, heights) = (lines.clone(), lines.clone());
        let list = col()
            .key("session-rows")
            .growth(GrowthSpec::default())
            .instant_changes()
            .instant_entrances()
            .virtual_rows_key_with(
                lines.len(),
                32.0,
                move |_: &Shell, at, emit| emit(keys.get(at).map_or("", |line| &line.key)),
                move |_: &Shell, at| lines.get(at).map_or_else(el, |line| line.show(Theme::of(dark), &look)),
            )
            .virtual_rows_version(self.version)
            .virtual_row_heights(move |_: &Shell, at| heights.get(at).map(Line::height));
        col()
            .key(LIST)
            .role("tree")
            .label("Sessions")
            .focusable(true)
            .active_descendant(self.cursor.clone().unwrap_or_default())
            .on_focus_change(|shell: &mut Shell, focused, tx| {
                let Some(page) = shell.page_mut::<SessionsPage>(tx.window_key()) else {
                    return;
                };
                page.focused = focused && tx.focus_visible();
                if focused && page.cursor.is_none() {
                    page.stand(0, tx);
                }
            })
            .on_key(|shell: &mut Shell, event, tx| {
                let page = shell.page_mut::<SessionsPage>(tx.window_key());
                page.is_some_and(|page| {
                    page.focused = true;
                    page.key(event, tx)
                })
            })
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .scroll_anchor()
            .child(list)
    }
}

/// What the rows look at beside themselves.
struct Look {
    query: Rc<str>,
    cursor: Option<Rc<str>>,
    current: Option<Rc<str>>,
}

fn lines(rows: Vec<Row>) -> Vec<Line> {
    let mut lines: Vec<Line> = vec![];
    let mut headed = false;
    for row in rows {
        let (key, level) = match &row {
            Row::Project { id, .. } => {
                headed = false;
                (format!("project:{id}"), 1)
            }
            Row::Group { key, .. } => {
                headed = true;
                (format!("group:{key}"), 2)
            }
            Row::Session(row) => (format!("session:{}", row.key), 2 + usize::from(headed) + row.depth),
            Row::Empty { group, .. } => (format!("empty:{group}"), 2 + usize::from(headed)),
            Row::More { group, .. } => (format!("more:{group}"), 2 + usize::from(headed)),
            Row::Fewer { group } => (format!("fewer:{group}"), 2 + usize::from(headed)),
        };
        lines.push(Line {
            key,
            row,
            level,
            place: (0, 0),
            last: false,
        });
    }
    // Places among siblings: a row above on the same level is one until a higher row comes between.
    let mut open: Vec<Vec<usize>> = vec![];
    let close = |lines: &mut Vec<Line>, siblings: Vec<usize>| {
        let count = siblings.len();
        siblings.into_iter().enumerate().for_each(|(at, line)| lines[line].place = (at + 1, count));
    };
    for at in 0..lines.len() {
        let level = lines[at].level;
        while open.len() > level {
            let siblings = open.pop().unwrap_or_default();
            close(&mut lines, siblings);
        }
        open.resize(level, vec![]);
        open[level - 1].push(at);
        let ends = lines.get(at + 1).is_none_or(|next| matches!(next.row, Row::Project { .. } | Row::Group { .. }));
        lines[at].last = ends && !matches!(lines[at].row, Row::Project { .. } | Row::Group { .. });
    }
    open.into_iter().for_each(|siblings| close(&mut lines, siblings));
    lines
}

fn words_of(dot: Dot) -> Option<&'static str> {
    Some(match dot {
        Dot::Idle => return None,
        Dot::Working => "Session active",
        Dot::Question => "Question requires answer",
        Dot::PlanReady => "Plan ready for review",
        Dot::PlanCompleted => "Plan completed",
        Dot::Completed => "Session complete",
        Dot::Error => "Session error",
    })
}

fn dot(theme: &Theme, dot: Dot) -> El {
    let round = el().w(6.0).h(6.0).radius(3.0);
    let colour = match dot {
        Dot::Idle => return round.border(1.0, theme.muted.faded(0.6).into()),
        Dot::Working => return round.fill(theme.muted.into()).cycle(BLINK),
        Dot::Question => theme.info,
        Dot::PlanReady => theme.warning,
        Dot::PlanCompleted | Dot::Completed => theme.success,
        Dot::Error => theme.error,
    };
    round.fill(colour.into())
}

impl Line {
    fn height(&self) -> f32 {
        let own = match &self.row {
            // The first four points are the room between projects.
            Row::Project { .. } => 30.0,
            Row::Group { .. } => 28.0,
            Row::Session(_) => 32.0,
            _ => 28.0,
        };
        own + if self.last { 12.0 } else { 0.0 }
    }

    /// Words with the parts that were searched for marked.
    fn words(theme: &Theme, words: &str, query: &str, colour: theme::Tone) -> El {
        let marked = marks(words, query).into_iter();
        text(words)
            .color(colour.into())
            .nowrap()
            .truncate()
            .text_highlights(marked.map(|range| TextHighlight::new(range, theme.primary.into()).color(theme.on_primary.into())))
    }

    fn show(&self, theme: &'static Theme, look: &Look) -> El {
        let query = &*look.query;
        // `SidebarProjectsList.tsx` (12) and `SessionGroupSection.tsx` (14); a session below another stands under it.
        const INDENT: f32 = 12.0 + 14.0;
        let (content, name, top) = match &self.row {
            Row::Project { name, .. } => {
                let icon = icons::FOLDER.show(14.7, theme.muted.faded(0.8));
                let words = Self::words(theme, name, "", theme.foreground).font(type_::project());
                (row().pl(2.0).gap(6.0).child(icon).child(words), name.clone(), 4.0)
            }
            Row::Group { name, kind, .. } => {
                let icon = if *kind == Group::Archived { icons::ARCHIVE } else { icons::GIT_BRANCH };
                let words = Self::words(theme, name, query, theme.foreground.faded(0.92)).font(type_::line());
                (row().ml(12.0).gap(4.0).child(icon.show(14.0, theme.muted)).child(words), name.clone(), 0.0)
            }
            Row::Session(row) => {
                let open = look.current.as_deref() == Some(&*row.session.id);
                (self.session(row, theme, query, open).ml(INDENT), row.session.title.clone(), 2.0)
            }
            Row::Empty { archive, .. } => {
                let words = if *archive { "No archived sessions yet." } else { "No chats" };
                (
                    row().ml(INDENT + 6.0).child(text(words).font(type_::line()).color(theme.muted.into())),
                    words.into(),
                    0.0,
                )
            }
            Row::More { count, .. } => {
                let words = format!("Show {count} More Session{}", if *count == 1 { "" } else { "s" });
                (
                    row().ml(INDENT + 6.0).child(text(&*words).font(type_::line()).color(theme.muted.into())),
                    words,
                    0.0,
                )
            }
            Row::Fewer { .. } => {
                let words = "Show Fewer Sessions";
                (
                    row().ml(INDENT + 6.0).child(text(words).font(type_::line()).color(theme.muted.into())),
                    words.into(),
                    0.0,
                )
            }
        };
        let own = self.height() - top - if self.last { 12.0 } else { 0.0 } - if matches!(self.row, Row::Session(_)) { 2.0 } else { 0.0 };
        let content = content.items_center().h(own).radius(4.0).pr(6.0).min_w(0.0);
        let content = if look.cursor.as_deref() == Some(&*self.key) {
            content.border(2.0, theme.focus.into())
        } else {
            content
        };
        let content = if matches!(self.row, Row::Empty { .. }) {
            content
        } else {
            content.hover_fill(theme.hover.into())
        };
        let key = self.key.clone();
        let line = col()
            .key(self.key.clone())
            .w_full()
            .h(self.height())
            .pl(10.0)
            .pr(8.0)
            .pt(top)
            .role("treeitem")
            .label(name)
            .level(self.level as u32)
            .position_in_set(self.place.0, self.place.1)
            // The list has the focus; a row is pressed.
            .focusable(false)
            .on_press(on(move |page: &mut SessionsPage, tx| {
                page.press(&key);
                tx.focus(LIST, false);
            }))
            .child(content);
        let line = match SessionsPage::expanded(&self.row) {
            Some(open) => line.expanded(open),
            None => line,
        };
        match &self.row {
            Row::Project { description, .. } => line.description(description.clone()),
            Row::Session(row) => {
                let waits = (row.permissions > 0).then_some("Permission required");
                let state: Vec<_> = [words_of(row.dot), waits].into_iter().flatten().collect();
                let line = line.a11y_selected(look.current.as_deref() == Some(&*row.session.id));
                if state.is_empty() { line } else { line.description(state.join(", ")) }
            }
            _ => line,
        }
    }

    fn session(&self, session: &SessionRow, theme: &'static Theme, query: &str, open: bool) -> El {
        let colour = if open { theme.primary } else { theme.foreground };
        let title = Self::words(theme, &session.session.title, query, colour).font(type_::line()).grow(1.0);
        let chevron = session.expanded.map(|expanded| {
            let key = self.key.clone();
            let turn = if expanded { 0.0 } else { -std::f32::consts::FRAC_PI_2 };
            el().center()
                .w(14.0)
                .h(20.0)
                .role("button")
                .label(if expanded { "Collapse Subsessions" } else { "Expand Subsessions" })
                .focusable(false)
                .on_press(on(move |page: &mut SessionsPage, _| page.toggle(&key)))
                .child(icons::ARROW_DOWN.show(12.0, theme.muted).rotate(turn))
        });
        // The room for the arrow is there with and without one: titles stand in one line.
        let line = row().child(chevron.unwrap_or_else(|| el().w(6.0))).child(title);
        let line = if session.permissions > 0 {
            let count = text(session.permissions.to_string()).font(type_::line()).color(theme.error.into());
            line.child(
                row()
                    .items_center()
                    .gap(4.0)
                    .px(4.0)
                    .child(icons::SHIELD.show(12.0, theme.error))
                    .child(count)
                    .a11y_hidden(),
            )
        } else {
            line
        };
        line.child(el().center().w(16.0).h(16.0).child(dot(theme, session.dot)).a11y_hidden())
    }
}

impl Page for SessionsPage {
    fn connect(&mut self, server: Server) {
        self.watching = Some(server.client().sessions());
        self.server = Some(server);
        // The same person's list of the run before stays on the screen until there is a new one.
        self.awaits = true;
    }

    fn disconnect(&mut self) {
        self.server = None;
        self.watching = None;
    }

    fn takes(&self, command: &Command) -> bool {
        matches!(command, Command::OpenProject(_)) && self.server.is_some()
    }

    fn command(&mut self, command: &Command, tx: &mut Tx) {
        let Command::OpenProject(directory) = command else { return };
        if self.awaits {
            self.wanted = Some(directory.clone());
            return;
        }
        self.find(directory);
        if let Some(key) = self.cursor.clone() {
            tx.scroll_into_view_in(LIST, key);
        }
    }

    fn woke(&mut self) {
        if let Some(server) = &self.server {
            server.client().woke();
        }
    }

    fn poll(&mut self) -> bool {
        let Some(sessions) = self.watching.as_mut().and_then(Watching::take) else {
            return false;
        };
        if matches!((&*sessions, self.list()), (Sessions::Starting | Sessions::Loading, Some(_))) {
            return false;
        }
        if matches!(*sessions, Sessions::Loading) {
            milestone("opencode-ready");
        }
        let first = self.list().is_none();
        self.sessions = Some(sessions);
        self.lay_out();
        if first && self.list().is_some() {
            milestone("sessions");
        }
        if self.awaits && self.list().is_some() {
            self.awaits = false;
            self.open();
            if let Some(directory) = self.wanted.take() {
                self.find(&directory);
            }
        }
        true
    }

    fn view(&self, theme: &Theme, cx: &mut Cx<Shell>) -> El {
        if self.list().is_none() {
            return self.notice(theme);
        }
        let window = cx.window_key().unwrap_or(MAIN).to_owned();
        let sidebar = col()
            .w(WIDTH)
            .h_full()
            .min_h(0.0)
            .fill(theme.sidebar.into())
            .border_sides([0.0, 1.0, 0.0, 0.0], theme.border.into())
            .child(col().px(8.0).py(8.0).child(self.field(theme, window)))
            .child(self.rows(theme));
        row().w_full().min_h(0.0).items_stretch().child(sidebar)
    }
}

#[cfg(test)]
mod change;
#[cfg(test)]
mod tests;
