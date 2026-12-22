//! A page: what the window shows while the backend runs. It is the way in for
//! every later slice: each window has a page of its own, which holds that
//! window's state and is given the app's one server; neither the lifecycle nor
//! the shell learns what is in it.

use std::any::Any;
use std::sync::Arc;

use devryan_app_ui::Theme;
use rune::{Cx, El, Tx, TxHandler};

use crate::command::Command;
use crate::server::Server;
use crate::shell::Shell;

/// Makes the windows poll again; any thread may call it.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

pub trait Page: Any {
    /// The owner is signed in, or was before this window opened. After a restart of the backend this
    /// comes again, with a new server. A page that needs OpenCode starts it (`Connection::start_open_code`,
    /// which is one start however many ask).
    fn connect(&mut self, server: Server);
    /// The server is gone, or the window is: the page drops its clone. What it shows may stay; its work on
    /// other threads must end by itself.
    fn disconnect(&mut self);
    /// Whether the page can do this now: if not, its menu item is greyed.
    fn takes(&self, _command: &Command) -> bool {
        false
    }
    /// Asked of the page in front, and only what it takes.
    fn command(&mut self, _command: &Command, _tx: &mut Tx) {}
    /// The computer slept: what the page shows may be old, and its streams dead.
    fn woke(&mut self) {}
    /// Takes what the page's threads have brought; true when the view has changed.
    fn poll(&mut self) -> bool;
    fn view(&self, theme: &Theme, cx: &mut Cx<Shell>) -> El;
}

/// A handler that gets the page of the window it was used in: `button(…, on(|page: &mut SessionsPage, _| page.reload()))`.
pub fn on<P: Page>(handler: impl Fn(&mut P, &mut Tx) + 'static) -> TxHandler {
    TxHandler::new(move |shell: &mut Shell, tx: &mut Tx| {
        if let Some(page) = shell.page_mut::<P>(tx.window_key()) {
            handler(page, tx);
        }
    })
}
