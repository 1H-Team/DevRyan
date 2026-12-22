//! The server of one run as the whole app has it. The owner makes one when the
//! user is signed in and drops it when the run is over; every page of every
//! window is given the same.
//!
//! This is the place of the event stream and the client engine: one of each
//! per run, started in [`Server::new`] and ended by dropping the last clone.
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
