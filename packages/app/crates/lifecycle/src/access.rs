//! Whether a server lets this app in: another machine's, or this one's when it
//! has accounts. What the server said, without how it was asked.

/// What a server answers a client that wants its pages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    /// To this person, by the server's id for them.
    Granted(String),
    /// A person signs in.
    Asked(Gate),
    Refused(Refusal),
}

/// How a server wants to be asked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Gate {
    /// People have accounts: an email address goes with the password.
    pub accounts: bool,
    /// Only the connect link of its tunnel lets anyone in.
    pub tunnel: bool,
    /// The test identities it offers a local caller: role and label.
    pub tests: Vec<(String, String)>,
}

/// Why there is no way in now. The screens have the words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Unreachable,
    /// Something else answers at this address.
    NotDevRyan,
    /// Its answer was none we know.
    Unexpected,
    IdentityUnavailable,
    AccountsRequired,
    SchemaOutdated,
    TooManyAttempts {
        minutes: u64,
    },
}
