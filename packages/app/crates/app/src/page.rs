//! A page: what the window shows while the backend runs. It is the way in for
//! every later slice: a page holds its own state and is given the connection,
//! and neither the lifecycle nor the shell learns what is in it.

use std::any::Any;
use std::sync::Arc;

use devryan_app_backend::Connection;
use devryan_app_ui::Theme;
use rune::{Cx, El, Tx, TxHandler};

use crate::shell::Shell;

/// Makes the window look at its page again; any thread may call it.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

pub trait Page: Any {
    /// A backend is there and the owner is signed in. After a restart this comes again, with the new one.
    /// The first page that needs OpenCode starts it ([`Connection::start_open_code`]).
    fn connect(&mut self, connection: Connection, wake: Wake);
    /// The connection is gone. What the page holds may stay; its work on other threads must end by itself.
    fn disconnect(&mut self);
    /// Takes what the page's threads have brought; true when the view has changed.
    fn poll(&mut self) -> bool;
    fn view(&self, theme: &Theme, cx: &mut Cx<Shell>) -> El;
}

/// A handler that gets its page: `button(…, on(|page: &mut SessionsPage, _| page.reload()))`.
pub fn on<P: Page>(handler: impl Fn(&mut P, &mut Tx) + 'static) -> TxHandler {
    TxHandler::new(move |shell: &mut Shell, tx: &mut Tx| {
        if let Some(page) = shell.page_mut::<P>() {
            handler(page, tx);
        }
    })
}
