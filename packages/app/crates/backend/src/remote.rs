//! The way in to a server this app did not start: whether a DevRyan answers at
//! its address, how it wants a person to sign in, and the session it gives.
//! The answers are read as `packages/ui/src/components/auth` reads them; every
//! DevRyan since 1.2 has the same ones.

use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use devryan_app_lifecycle::{Access, Gate, Refusal};
use rustls::crypto::ring;
use serde_json::{Value, json};
use ureq::http::Uri;
use ureq::tls::{Certificate, RootCerts, TlsConfig};

use crate::connection::{Answer, Connection};

/// Today's patience with a server that does not answer (`resolveInitialUrl`).
const TRIES: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(10)];

/// Where a server is: `https://host:port`, with the path it is served under if it has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address(String);

impl Address {
    /// `None` for what is no address of a server. One with a name or password in it is none either: it
    /// would be shown, kept and sent wherever the address is.
    pub fn read(text: &str) -> Option<Self> {
        let text = text.split(['#', '?']).next()?.trim();
        let uri: Uri = text.parse().ok()?;
        let (scheme, authority) = (uri.scheme_str()?, uri.authority()?);
        if !["http", "https"].contains(&scheme) || authority.host().is_empty() || authority.as_str().contains('@') {
            return None;
        }
        Some(Self(format!("{scheme}://{authority}{}", uri.path().trim_end_matches('/'))))
    }
}

impl Address {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether what is sent there can be read on the way: plain `http` to a machine that is not this one.
    pub fn is_open(&self) -> bool {
        let Some(authority) = self.0.strip_prefix("http://") else { return false };
        let uri: Option<Uri> = format!("http://{authority}").parse().ok();
        let host = uri.as_ref().and_then(Uri::host).unwrap_or_default();
        let address = host.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>();
        !address.map_or_else(|_| host.eq_ignore_ascii_case("localhost"), |address| address.is_loopback())
    }
}

impl fmt::Display for Address {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Whoever a server lets in without a name for them: `acceptPrincipal`'s own default. It is the owner of a
/// server that has no accounts.
pub const OWNER: &str = "local-admin";

/// Who signs in. Never printed, and not kept once it is sent.
pub enum Person {
    Password {
        email: String,
        password: String,
    },
    /// A test identity, by its role.
    Test(String),
}

/// The certificates this Mac trusts, those its administrator added too, as a browser on it does.
fn trusted() -> Vec<Certificate<'static>> {
    let found = rustls_native_certs::load_native_certs().certs;
    found.iter().map(|certificate| Certificate::from_der(certificate).to_owned()).collect()
}

/// The server at `address`, once it has said that it is a DevRyan. Blocks for up to twelve seconds.
pub fn connect(address: &Address) -> Result<Connection, Refusal> {
    let roots = if address.0.starts_with("https:") { trusted() } else { vec![] };
    reach(address, roots, &TRIES)
}

fn reach(address: &Address, roots: Vec<Certificate<'static>>, tries: &[Duration]) -> Result<Connection, Refusal> {
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::Specific(Arc::new(roots)))
        .unversioned_rustls_crypto_provider(Arc::new(ring::default_provider()))
        .build();
    // A proxy the environment names is the user's way out to another machine; none is used for this one.
    let agent = Connection::agent().tls_config(tls).proxy(ureq::Proxy::try_from_env()).build().new_agent();
    let connection = Connection::remote(agent, address);
    let mut health = Err(Refusal::Unreachable);
    for within in tries {
        health = connection.get_within("/health", Some(*within)).map_err(|failure| match failure.code.as_str() {
            "local_service_answer_invalid" => Refusal::NotDevRyan,
            _ => Refusal::Unreachable,
        });
        if health != Err(Refusal::Unreachable) {
            break;
        }
    }
    let health = health?;
    let named = |name: &str| health.body[name].is_string();
    match health.status {
        200..300 if named("devryanVersion") => Ok(connection),
        // One from before the rename: its own routes have the old name only.
        200..300 if named("openchamberVersion") => Ok(connection.renamed()),
        // A gate in front of it. Only a DevRyan's own answer about the session shows that there is one behind
        // it: anything else would be sent the password.
        401 | 403 if connection.access() != Access::Refused(Refusal::Unexpected) => Ok(connection),
        500.. => Err(Refusal::Unreachable),
        _ => Err(Refusal::NotDevRyan),
    }
}

impl Connection {
    /// Whether the server lets this app in, with the session it has or without one. Blocks.
    pub fn access(&self) -> Access {
        self.get("/auth/session")
            .map_or(Access::Refused(Refusal::Unreachable), |answer| match gate(&answer) {
                Some(gate) => Access::Asked(gate),
                None => read(&answer),
            })
    }

    /// Signs `person` in; `Asked` means that this was not the right password. Blocks.
    pub fn sign_in(&self, person: Person) -> Access {
        let (path, body) = match person {
            Person::Password { email, password } => ("/auth/session", json!({ "email": email, "password": password, "trustDevice": false })),
            Person::Test(role) => ("/auth/agent-test-session", json!({ "role": role })),
        };
        self.post(path, &body)
            .map_or(Access::Refused(Refusal::Unreachable), |answer| match answer.status {
                401 => Access::Asked(Gate::default()),
                _ => read(&answer),
            })
    }
}

/// How a DevRyan asks for a person; `None` for any other answer, a stranger's 401 too.
fn gate(answer: &Answer) -> Option<Gate> {
    let body = &answer.body;
    let ours = body["authenticated"] == false && (body["mode"].is_string() || body["locked"] == true);
    (answer.status == 401 && ours).then(|| Gate {
        accounts: body["mode"] == "multi-user",
        tunnel: body["tunnelLocked"] == true,
        tests: tests(&body["agentTestIdentities"]),
    })
}

/// `classifySessionResponse`, for what asks for no person.
fn read(answer: &Answer) -> Access {
    let body = &answer.body;
    Access::Refused(match (answer.status, body["code"].as_str()) {
        (200..300, _) if body["authenticated"] == true => {
            return Access::Granted(body["principal"]["id"].as_str().unwrap_or(OWNER).into());
        }
        (429, _) => Refusal::TooManyAttempts {
            minutes: body["retryAfter"].as_u64().unwrap_or(60).div_ceil(60).max(1),
        },
        (503, Some("managed_account_auth_required")) => Refusal::AccountsRequired,
        (503, Some("schema_migration_required")) => Refusal::SchemaOutdated,
        (503, Some("identity_unavailable")) => Refusal::IdentityUnavailable,
        _ => Refusal::Unexpected,
    })
}

fn tests(offered: &Value) -> Vec<(String, String)> {
    let offered = offered.as_array().map(Vec::as_slice).unwrap_or_default();
    let of = |role: &str| {
        let label = offered.iter().find(|test| test["role"] == role)?["label"].as_str()?.trim();
        (!label.is_empty()).then(|| (role.to_owned(), label.to_owned()))
    };
    ["developer", "admin"].into_iter().filter_map(of).collect()
}

#[cfg(test)]
mod tests;
