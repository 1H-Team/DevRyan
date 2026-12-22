//! The menu bar: today's app's titles, order and shortcuts
//! (`packages/electron/desktop-menu.mjs`). Rune adds the items macOS gives
//! every app (About, Services, Hide, Quit, Edit, Minimize, Zoom, Close).
//! Left out are the two that are Chromium's: Reload Window and Clear Cache.
//!
//! An item is the shell's own or a [`Command`] for the page in front; those the
//! page does not take ([`crate::page::Page::takes`]) are greyed.

use rune::{ColorScheme, MenuItem, Shortcut, Tx};

use crate::command::Command;
use crate::open::{self, Link};
use crate::shell::Shell;

/// The test driver's way to do what Quit in the menu does.
#[cfg(feature = "driver")]
const REQUEST_QUIT: &str = "Request Quit";

enum Act {
    Shell(fn(&mut Shell, &mut Tx)),
    Page(Command),
}

struct Item {
    menu: &'static str,
    title: &'static str,
    shortcut: &'static str,
    act: Act,
}

/// Each menu in groups, with a line between them.
fn table() -> Vec<Vec<Item>> {
    let item = |menu, title, shortcut, act| Item { menu, title, shortcut, act };
    let page = |menu, title, shortcut, command| item(menu, title, shortcut, Act::Page(command));
    let shell = |menu, title, shortcut, act| item(menu, title, shortcut, Act::Shell(act));
    vec![
        vec![page("", "Check for Updates", "", Command::CheckForUpdates)],
        vec![
            page("", "Settings", "cmd+,", Command::Settings),
            page("", "Command Palette", "cmd+p", Command::CommandPalette),
        ],
        vec![shell("File", "New Window", "cmd+shift+alt+n", |shell, tx| shell.new_window(tx))],
        vec![
            page("File", "New Session", "cmd+n", Command::NewSession),
            page("File", "New Worktree", "cmd+shift+n", Command::NewWorktree),
        ],
        vec![page("File", "Add Workspace", "", Command::AddWorkspace)],
        vec![
            page("View", "Git", "cmd+g", Command::Git),
            page("View", "Diff", "cmd+e", Command::Diff),
            page("View", "Terminal", "cmd+t", Command::Terminal),
        ],
        vec![
            shell("View", "Light Theme", "", |shell, _| shell.appearance(ColorScheme::Light)),
            shell("View", "Dark Theme", "", |shell, _| shell.appearance(ColorScheme::Dark)),
            shell("View", "System Theme", "", |shell, _| shell.appearance(ColorScheme::System)),
        ],
        vec![
            page("View", "Toggle Session Sidebar", "cmd+alt+l", Command::ToggleSidebar),
            page("View", "Toggle Memory Debug", "cmd+shift+d", Command::ToggleMemoryDebug),
        ],
        vec![shell("View", "Toggle Full Screen", "ctrl+cmd+f", |_, tx| tx.toggle_full_screen())],
        vec![
            page("Help", "Keyboard Shortcuts", "cmd+.", Command::KeyboardShortcuts),
            page("Help", "Show Diagnostics", "cmd+shift+l", Command::ShowDiagnostics),
        ],
        vec![
            shell("Help", "Report a Bug", "", |_, tx| open::link(Link::ReportBug, tx)),
            shell("Help", "Request a Feature", "", |_, tx| open::link(Link::RequestFeature, tx)),
        ],
        vec![shell("Help", "Join Discord", "", |_, tx| open::link(Link::Discord, tx))],
    ]
}

/// The commands of the menu, in its order.
pub fn commands() -> Vec<Command> {
    let commands = table().into_iter().flatten().filter_map(|item| match item.act {
        Act::Page(command) => Some(command),
        Act::Shell(_) => None,
    });
    commands.collect()
}

/// An item's id is its title.
pub fn items(takes: impl Fn(&Command) -> bool) -> Vec<MenuItem<Shell>> {
    let mut items: Vec<MenuItem<Shell>> = vec![];
    let mut last = None;
    let place = |item: MenuItem<Shell>, menu: &str| if menu.is_empty() { item } else { item.menu(menu) };
    for group in table() {
        let menu = group.first().map(|item| item.menu);
        if let Some(menu) = menu.filter(|menu| last == Some(*menu)) {
            items.push(place(MenuItem::separator(), menu));
        }
        last = menu;
        for Item { menu, title, shortcut, act } in group {
            let item = match act {
                Act::Shell(act) => MenuItem::new(title, act),
                Act::Page(command) => {
                    let enabled = takes(&command);
                    MenuItem::with_action(title, move |shell: &mut Shell, tx| shell.command(&command, tx)).enabled(enabled)
                }
            };
            let item = match shortcut.parse::<Shortcut>() {
                Ok(shortcut) => item.key_equivalent(shortcut),
                Err(_) => item,
            };
            items.push(place(item, menu));
        }
    }
    // The inspector's own quit asks nobody, and the system's Quit item is not among an app's.
    #[cfg(feature = "driver")]
    items.push(MenuItem::new(REQUEST_QUIT, |_: &mut Shell, tx| tx.request_quit()));
    items
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn every_shortcut_is_one_and_no_two_items_share_it_or_a_title() {
        let (mut titles, mut shortcuts) = (BTreeSet::new(), BTreeSet::new());
        for Item { title, shortcut, .. } in table().into_iter().flatten() {
            assert!(titles.insert(title), "{title}");
            if !shortcut.is_empty() {
                let read = shortcut.parse::<Shortcut>().unwrap_or_else(|error| panic!("{shortcut}: {error:?}"));
                assert!(shortcuts.insert(format!("{read:?}")), "{shortcut}");
            }
        }
    }

    #[test]
    fn what_the_page_does_not_take_is_greyed() {
        let enabled = |takes: fn(&Command) -> bool| {
            let items = items(takes);
            items
                .iter()
                .filter(|item| item.is_enabled() && !item.is_separator())
                .map(|item| item.title().to_owned())
                .collect::<Vec<_>>()
        };
        let own = enabled(|_| false);
        assert!(own.contains(&"New Window".into()) && !own.contains(&"New Session".into()));
        let more = enabled(|command| *command == Command::NewSession);
        assert_eq!(more.len(), own.len() + 1);
    }
}
