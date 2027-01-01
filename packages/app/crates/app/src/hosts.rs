//! The servers a window can show: this machine's, which the owner starts, and
//! the ones on other machines the user has saved. Each has one [`Guest`] in the
//! app, whatever number of windows shows it: how the app gets in, and once it
//! is in, the [`Server`] of those windows' pages.

use std::sync::mpsc::{Receiver, channel};
use std::thread;

use devryan_app_backend::{Address, Connection, OWNER, Person, connect};
use devryan_app_lifecycle::{Access, Gate};
use devryan_app_ui::sign_in::{Door, Form};
use serde_json::Value;

use crate::page::Wake;
use crate::server::Server;

/// The id of this machine's own server.
pub const LOCAL: &str = "local";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub id: String,
    pub label: String,
    pub address: Address,
}

/// The saved servers (`desktopHosts`), and the one a new window shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hosts {
    pub saved: Vec<Host>,
    pub default: Option<String>,
}

impl Hosts {
    /// `readDesktopHostsConfig`.
    pub fn read(settings: &Value) -> Self {
        let text = |value: &Value| value.as_str().map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned);
        let host = |entry: &Value| {
            let id = text(&entry["id"]).filter(|id| id != LOCAL)?;
            let address = Address::read(entry["url"].as_str()?)?;
            let label = text(&entry["label"]).unwrap_or_else(|| address.to_string());
            Some(Host { id, label, address })
        };
        let saved = settings["desktopHosts"].as_array().into_iter().flatten().filter_map(host).collect();
        Self {
            saved,
            default: text(&settings["desktopDefaultHostId"]),
        }
    }

    pub fn find(&self, id: &str) -> Option<&Host> {
        self.saved.iter().find(|host| host.id == id)
    }
}

/// What a server said, and the way to it if there was none yet.
type Came = (Option<Connection>, Access);

/// The app at one server's door.
#[derive(Default)]
pub struct Guest {
    /// `None` for this machine's own.
    host: Option<Host>,
    connection: Option<Connection>,
    access: Option<Access>,
    /// While a person signs in: what the server asked for.
    signing_in: Option<Gate>,
    wrong: bool,
    pub form: Form,
    coming: Option<Receiver<Came>>,
    server: Option<Server>,
}

impl Guest {
    /// At this machine's server, which the owner is signed in to unless it has accounts.
    pub fn at_home(connection: Connection, wake: &Wake) -> Self {
        let mut guest = Self {
            connection: Some(connection),
            ..Self::default()
        };
        if guest.connection.as_ref().is_some_and(Connection::signed_in) {
            guest.take((None, Access::Granted(OWNER.into())), wake);
        } else {
            guest.knock(wake);
        }
        guest
    }

    pub fn at(host: Host, wake: &Wake) -> Self {
        let mut guest = Self {
            host: Some(host),
            ..Self::default()
        };
        guest.knock(wake);
        guest
    }

    pub fn host(&self) -> Option<&Host> {
        self.host.as_ref()
    }

    /// The server, once it has let the user in.
    pub fn server(&self) -> Option<&Server> {
        self.server.as_ref()
    }

    pub fn refused(&self) -> bool {
        matches!(self.access, Some(Access::Refused(_)))
    }

    /// Whether the screen has a field for a password.
    pub fn asks_password(&self) -> bool {
        matches!(&self.access, Some(Access::Asked(gate)) if !gate.tunnel)
    }

    /// Asks the server whether it lets the app in; not while it is asked already.
    pub fn knock(&mut self, wake: &Wake) {
        let (connection, address) = (self.connection.clone(), self.host.as_ref().map(|host| host.address.clone()));
        self.ask(wake, move || match (connection, address) {
            (Some(connection), _) => (None, connection.access()),
            (None, Some(address)) => match connect(&address) {
                Ok(connection) => {
                    let access = connection.access();
                    (Some(connection), access)
                }
                Err(refusal) => (None, Access::Refused(refusal)),
            },
            (None, None) => (None, Access::Refused(devryan_app_lifecycle::Refusal::Unreachable)),
        });
    }

    /// Sends what is in the form, if it is whole. The password is gone from it then.
    pub fn sign_in(&mut self, wake: &Wake) {
        let Some(Access::Asked(gate)) = &self.access else { return };
        let email = self.form.email.text.trim().to_owned();
        if self.form.password.text.is_empty() || (gate.accounts && email.is_empty()) {
            return;
        }
        let password = std::mem::take(&mut self.form.password).text.clone();
        self.send(Person::Password { email, password }, wake);
    }

    pub fn sign_in_as_test(&mut self, role: String, wake: &Wake) {
        self.send(Person::Test(role), wake);
    }

    fn send(&mut self, person: Person, wake: &Wake) {
        let (Some(connection), Some(Access::Asked(gate))) = (self.connection.clone(), self.access.clone()) else {
            return;
        };
        if self.coming.is_none() {
            self.ask(wake, move || (None, connection.sign_in(person)));
            self.signing_in = Some(gate);
        }
    }

    fn ask(&mut self, wake: &Wake, question: impl FnOnce() -> Came + Send + 'static) {
        if self.coming.is_some() {
            return;
        }
        let (tell, coming) = channel();
        self.coming = Some(coming);
        self.access = None;
        self.wrong = false;
        let wake = wake.clone();
        thread::spawn(move || {
            let _ = tell.send(question());
            wake();
        });
    }

    /// Takes the server's answer; true when there was one.
    pub fn poll(&mut self, wake: &Wake) -> bool {
        let Some(Ok(came)) = self.coming.as_ref().map(Receiver::try_recv) else {
            return false;
        };
        self.coming = None;
        self.take(came, wake);
        true
    }

    fn take(&mut self, (connection, access): Came, wake: &Wake) {
        self.connection = connection.or(self.connection.take());
        let asked = self.signing_in.take();
        self.access = Some(match (access, asked) {
            // It says only no to a password; how it asks was in its first answer.
            (Access::Asked(_), Some(gate)) => {
                self.wrong = true;
                Access::Asked(gate)
            }
            (access, _) => access,
        });
        if matches!(self.access, Some(Access::Granted(_))) {
            self.server = self.connection.clone().map(|connection| Server::new(connection, wake.clone()));
        }
    }

    pub fn door<'a>(&'a self, id: &'a str) -> Door<'a> {
        Door {
            id,
            label: self.host.as_ref().map(|host| host.label.as_str()),
            access: self.access.as_ref(),
            signing_in: self.signing_in.as_ref(),
            wrong: self.wrong,
            form: &self.form,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_saved_servers_are_read_as_today() {
        let hosts = Hosts::read(&json!({
            "desktopDefaultHostId": " one ",
            "desktopHosts": [
                { "id": "one", "label": " Office ", "url": "https://office.example.com/" },
                { "id": "two", "url": "http://10.0.0.2:3000" },
                { "id": "local", "url": "http://10.0.0.3" },
                { "id": "three", "url": "ftp://x" },
                { "url": "http://x" },
                7,
            ],
        }));
        let seen: Vec<_> = hosts.saved.iter().map(|host| (&*host.id, &*host.label)).collect();
        assert_eq!(seen, [("one", "Office"), ("two", "http://10.0.0.2:3000")]);
        assert_eq!(hosts.default.as_deref(), Some("one"));
        assert_eq!(hosts.find("two").unwrap().address.to_string(), "http://10.0.0.2:3000");
        assert_eq!(Hosts::read(&Value::Null), Hosts::default());
    }
}
