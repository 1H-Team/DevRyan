//! A server the user is signed in to, as the whole app has it: this machine's or
//! another's. Its [`Guest`](crate::hosts::Guest) makes one when it is let in; every
//! page of every window that shows this server is given the same. This machine's
//! is gone when the run is over.
//!
//! This is the place of the event stream and the client engine: one of each
//! per server, started in [`Server::new`] and ended by dropping the last clone.
//! Neither is here yet; DOCUMENTATION.md, "The stream and the engine", says who
//! reads the stream and how a window gets its snapshot.

use devryan_app_backend::Connection;

use crate::page::Wake;

#[derive(Clone)]
pub struct Server {
    connection: Connection,
    wake: Wake,
}

impl Server {
    pub(crate) fn new(connection: Connection, wake: Wake) -> Self {
        Self { connection, wake }
    }

    /// Requests and calls to the server. They block: never on the windows' thread.
    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// Asks every window to poll its page; for the page's own threads, when they have brought something.
    pub fn wake(&self) {
        (self.wake)();
    }
}
