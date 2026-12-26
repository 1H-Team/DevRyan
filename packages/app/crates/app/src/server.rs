//! A server the user is signed in to, as the whole app has it: this machine's or
//! another's. Its [`Guest`](crate::hosts::Guest) makes one when it is let in; every
//! page of every window that shows this server is given the same. This machine's
//! is gone when the run is over.
//!
//! With it live the server's one event stream and its client engine
//! ([`Client`]): started here, ended by dropping the last clone
//! (DOCUMENTATION.md, "The stream and the engine").

use std::sync::Arc;

use devryan_app_backend::Connection;
use devryan_app_client::Client;

use crate::page::Wake;

#[derive(Clone)]
pub struct Server {
    connection: Connection,
    client: Arc<Client>,
    wake: Wake,
}

impl Server {
    pub(crate) fn new(connection: Connection, wake: Wake) -> Self {
        let client = Arc::new(Client::start(connection.clone(), wake.clone()));
        Self { connection, client, wake }
    }

    /// Requests and calls to the server. They block: never on the windows' thread.
    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// What the server holds, kept up to date by its events. Nothing here blocks.
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Asks every window to poll its page; for the page's own threads, when they have brought something.
    pub fn wake(&self) {
        (self.wake)();
    }
}
