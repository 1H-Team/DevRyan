//! The SSH command of a saved remote, reduced to what names the remote: the
//! destination, its port, user, jump hosts, config file and key, and a few
//! options that change neither what runs on this machine nor how the host is
//! checked. Everything else is refused here, whoever saved it.

use crate::shell::ShellError;

const MAX_COMMAND: usize = 4096;

/// The `-o` names a command may set, as `ssh_config` writes them.
const OPTIONS: &[&str] = &[
    "AddressFamily",
    "Compression",
    "ConnectionAttempts",
    "ConnectTimeout",
    "HostName",
    "IdentitiesOnly",
    "IdentityFile",
    "KbdInteractiveAuthentication",
    "PasswordAuthentication",
    "Port",
    "PreferredAuthentications",
    "ProxyJump",
    "PubkeyAuthentication",
    "ServerAliveCountMax",
    "ServerAliveInterval",
    "TCPKeepAlive",
    "User",
];

/// Where a command leads: arguments for `ssh`, checked one by one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub destination: String,
    pub args: Vec<String>,
}

fn invalid(message: &str) -> ShellError {
    ShellError::new("ssh_command_invalid", message)
}

fn refused(option: &str) -> ShellError {
    // The name alone: a value may be anything, and errors are logged.
    let name: String = option.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(40).collect();
    ShellError::new("ssh_option_refused", format!("the SSH option {name} is not allowed in a saved remote"))
}

/// Splits as a shell would, without expanding anything.
fn words(text: &str) -> Result<Vec<String>, ShellError> {
    let (mut words, mut current, mut quote) = (Vec::new(), None::<String>, None::<char>);
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (c, quote) {
            ('\\', None | Some('"')) => match chars.next() {
                Some(next) => current.get_or_insert_default().push(next),
                None => return Err(invalid("the SSH command ends in a backslash")),
            },
            ('\'' | '"', None) => {
                quote = Some(c);
                current.get_or_insert_default();
            }
            (c, Some(open)) if c == open => quote = None,
            (c, None) if c.is_whitespace() => words.extend(current.take()),
            (c, _) => current.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return Err(invalid("the SSH command has an open quote"));
    }
    words.extend(current);
    Ok(words)
}

/// A host, user or list of them: no option, and nothing a shell or `ssh_config` would read as more.
/// (`ssh` puts jump hosts and `%h` into commands of its own.)
fn plain_name(value: &str) -> bool {
    let start = value.strip_prefix("ssh://").unwrap_or(value);
    !start.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-@:[],/%+=".contains(c) || (!c.is_ascii() && c.is_alphanumeric()))
        && !start.split([',', '@']).any(|part| part.is_empty() || part.starts_with('-'))
}

fn full_path(value: &str) -> Result<String, ShellError> {
    if value.starts_with('/') {
        return Ok(value.to_owned());
    }
    Err(ShellError::new(
        "ssh_path_not_full",
        "write the full path of the key or config file, such as /Users/you/.ssh/id_ed25519 (~ is not expanded in a saved remote)",
    ))
}

fn port(value: &str) -> bool {
    value.bytes().all(|b| b.is_ascii_digit()) && value.parse::<u16>().is_ok_and(|port| port > 0)
}

/// Reads a saved command. Refused with `ssh_command_invalid`, `ssh_option_refused` or `ssh_path_not_full`.
pub fn parse(command: &str) -> Result<Target, ShellError> {
    if command.len() > MAX_COMMAND || command.trim().chars().any(char::is_control) {
        return Err(invalid("the SSH command is too long or has control characters"));
    }
    let mut words = words(command)?.into_iter().peekable();
    words.next_if(|word| word == "ssh");
    let mut args = Vec::new();
    while let Some(word) = words.next() {
        if !word.starts_with('-') {
            if words.next().is_some() {
                return Err(invalid("nothing may follow the SSH destination"));
            }
            if !plain_name(&word) || word.contains([',', '=']) {
                return Err(invalid("the SSH destination is not a host"));
            }
            return Ok(Target { destination: word, args });
        }
        if ["-4", "-6", "-C"].contains(&word.as_str()) {
            args.push(word);
            continue;
        }
        // Every option left takes a value, in the same word or the next.
        let Some(letter) = word[1..].chars().next().filter(|letter| "plJFio".contains(*letter)) else {
            return Err(refused(&word));
        };
        let option = format!("-{letter}");
        let value = match &word[2..] {
            "" => words.next().ok_or_else(|| invalid("an SSH option has no value"))?,
            attached => attached.to_owned(),
        };
        match letter {
            'F' | 'i' => args.extend([option, full_path(&value)?]),
            'p' if port(&value) => args.extend([option, value]),
            'l' | 'J' if plain_name(&value) => args.extend([option, value]),
            'o' => {
                let (name, value) = value.split_once(['=', ' ', '\t']).ok_or_else(|| refused(&value))?;
                let name = OPTIONS
                    .iter()
                    .find(|known| known.eq_ignore_ascii_case(name.trim()))
                    .ok_or_else(|| refused(name))?;
                let value = value.trim();
                match *name {
                    "IdentityFile" => args.extend(["-i".into(), full_path(value)?]),
                    "Port" if !port(value) => return Err(refused(name)),
                    _ if plain_name(value) => args.extend([option, format!("{name}={value}")]),
                    _ => return Err(refused(name)),
                }
            }
            _ => return Err(refused(&option)),
        }
    }
    Err(invalid("the SSH command names no destination"))
}
