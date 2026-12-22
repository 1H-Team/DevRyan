//! The menu bar: today's app's titles, order and shortcuts
//! (`packages/electron/desktop-menu.mjs`). Rune adds the items macOS gives
//! every app (About, Services, Hide, Quit, Edit, Minimize, Zoom, Close).

use rune::{MenuItem, Shortcut};

use crate::shell::Shell;

pub const NEW_WINDOW: &str = "new-window";

fn item(menu: &str, id: &str, title: &str, shortcut: &str, act: fn(&mut Shell, &mut rune::Tx)) -> MenuItem<Shell> {
    let shortcut: Shortcut = shortcut.parse().expect("the shortcuts are constants, read by the tests");
    MenuItem::new(title, act).id(id).menu(menu).key_equivalent(shortcut)
}

pub fn items() -> Vec<MenuItem<Shell>> {
    vec![item("File", NEW_WINDOW, "New Window", "cmd+shift+alt+n", |shell, tx| shell.new_window(tx))]
}
