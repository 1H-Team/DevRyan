//! `tunnel profile` without `add`, ported from `handleTunnelProfileSubcommand`,
//! `ensureTunnelProfilesMigrated`, `readTunnelProfilesFromDisk`, `sanitizeTunnelProfilesData`,
//! `readLegacyManagedRemoteEntries`, `writeTunnelProfilesToDisk`,
//! `writeManagedRemotePairsToDiskFromProfiles` and `writePrivateJsonAtomic` in
//! `packages/web/bin/cli.js`, writes included: a store whose `version` is not 2 is rewritten, an
//! empty store is migrated from the legacy Cloudflare file, and `remove` rewrites both files.
//! Made-up values (`crypto.randomUUID()`, `Date.now()`) come from [`System`].
//!
//! Everything is read first; the original answers (`None`) before anything is written when a file
//! holds a string with a lone surrogate or nests deeper than the JSON parser follows.

use std::fs;
use std::path::{Path, PathBuf};

use crate::discovery::System;
use crate::json::{self, JsonError, Value};
use crate::port::{
    Answer, Context, EXIT_GENERAL_ERROR, EXIT_USAGE_ERROR, Json, Parsed, caught, js_number_to_string, js_trim, out, print_json, stringify, suggestion_hint,
};
use crate::state::{Clack, Symbol, fs_error, fs_rename_error};

const STORE_FILE: &str = "tunnel-profiles.json";
const LEGACY_FILE: &str = "cloudflare-managed-remote-tunnels.json";

/// A profile as `sanitizeTunnelProfilesData` keeps it.
#[derive(Clone)]
struct Profile {
    id: String,
    name: String,
    provider: String,
    mode: String,
    hostname: String,
    origin_port: f64,
    token: String,
    created_at: f64,
    updated_at: f64,
}

impl Profile {
    fn token_status(&self, show_secrets: bool) -> String {
        if show_secrets {
            format!("token:{}", self.token)
        } else {
            "token:present".to_string()
        }
    }

    /// The stored shape, and `redactProfileForOutput` when `redact` is set.
    fn json(&self, token: Json) -> Json {
        Json::Obj(vec![
            ("id", Json::str(&self.id)),
            ("name", Json::str(&self.name)),
            ("provider", Json::str(&self.provider)),
            ("mode", Json::str(&self.mode)),
            ("hostname", Json::str(&self.hostname)),
            ("originPort", Json::Num(self.origin_port)),
            ("token", token),
            ("createdAt", Json::Num(self.created_at)),
            ("updatedAt", Json::Num(self.updated_at)),
        ])
    }

    fn output(&self, show_secrets: bool) -> Json {
        self.json(if show_secrets { Json::str(&self.token) } else { mask_token(&self.token) })
    }

    fn quiet_line(&self) -> String {
        format!(
            "{} {}/{} {} origin:{}",
            self.name,
            self.provider,
            self.mode,
            self.hostname,
            js_number_to_string(self.origin_port)
        )
    }

    fn human_lines(&self, show_secrets: bool) -> String {
        format!(
            "{} ({}/{})\n{} origin:{} {}",
            self.name,
            self.provider,
            self.mode,
            self.hostname,
            js_number_to_string(self.origin_port),
            self.token_status(show_secrets)
        )
    }
}

/// `maskToken`, over UTF-16 units as the original counts and slices them (a split pair stays a
/// lone surrogate, which `JSON.stringify` escapes).
fn mask_token(token: &str) -> Json {
    let units: Vec<u16> = token.encode_utf16().collect();
    if units.is_empty() {
        return Json::str("***");
    }
    if units.len() <= 4 {
        return Json::Str("*".repeat(units.len()));
    }
    let mut masked: Vec<u16> = "*".repeat((units.len() - 4).max(4)).encode_utf16().collect();
    masked.extend_from_slice(&units[units.len() - 4..]);
    Json::Units(masked)
}

/// `normalizeProfile*`: a string trimmed (and lower-cased for provider and mode), else empty.
fn field(entry: &Value, key: &str, lower: bool) -> String {
    match entry.get(key) {
        Some(Value::Str(s)) if lower => js_trim(s).to_lowercase(),
        Some(Value::Str(s)) => js_trim(s).to_string(),
        _ => String::new(),
    }
}

/// `normalizeManagedRemoteOriginPort`: an integer 1024..=65535 (a string through `Number`), else 3000.
fn origin_port(value: Option<&Value>) -> f64 {
    let candidate = match value {
        Some(Value::Str(s)) if !js_trim(s).is_empty() => js_string_to_number(js_trim(s)),
        Some(Value::Num(n)) => *n,
        _ => f64::NAN,
    };
    if candidate.is_finite() && candidate.fract() == 0.0 && (1024.0..=65535.0).contains(&candidate) {
        candidate
    } else {
        3000.0
    }
}

/// `Number(text)` for already trimmed, non-empty text.
fn js_string_to_number(text: &str) -> f64 {
    let radix = |digits: &str, base: u32| -> f64 {
        if digits.is_empty() || !digits.chars().all(|c| c.is_digit(base)) {
            return f64::NAN;
        }
        digits
            .chars()
            .fold(0.0, |acc, c| acc * f64::from(base) + f64::from(c.to_digit(base).unwrap_or(0)))
    };
    let lower_prefix = text.get(..2).map(str::to_ascii_lowercase);
    match lower_prefix.as_deref() {
        Some("0x") => return radix(&text[2..], 16),
        Some("0o") => return radix(&text[2..], 8),
        Some("0b") => return radix(&text[2..], 2),
        _ => {}
    }
    let (sign, unsigned) = match text.as_bytes()[0] {
        b'-' => (-1.0, &text[1..]),
        b'+' => (1.0, &text[1..]),
        _ => (1.0, text),
    };
    if unsigned == "Infinity" {
        return sign * f64::INFINITY;
    }
    // StrUnsignedDecimalLiteral: digits [. digits] [e [+-] digits] | . digits [e ...]
    let bytes = unsigned.as_bytes();
    let mut i = 0;
    let int_digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    i += int_digits;
    let mut frac_digits = 0;
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        frac_digits = bytes[i..].iter().take_while(|b| b.is_ascii_digit()).count();
        i += frac_digits;
    }
    if int_digits + frac_digits == 0 {
        return f64::NAN;
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let exp_digits = bytes[i..].iter().take_while(|b| b.is_ascii_digit()).count();
        if exp_digits == 0 {
            return f64::NAN;
        }
        i += exp_digits;
    }
    if i != bytes.len() {
        return f64::NAN;
    }
    unsigned.parse::<f64>().map(|v| sign * v).unwrap_or(f64::NAN)
}

/// `Number.isFinite(value) ? value : Date.now()`.
fn finite_or_now(value: Option<&Value>, system: &dyn System) -> f64 {
    value.and_then(Value::number).filter(|n| n.is_finite()).unwrap_or_else(|| system.now_ms())
}

/// `typeof entry.id === 'string' && entry.id.trim() ? entry.id.trim() : crypto.randomUUID()`.
fn id_or_new(entry: &Value, system: &dyn System) -> String {
    match entry.get("id") {
        Some(Value::Str(s)) if !js_trim(s).is_empty() => js_trim(s).to_string(),
        _ => system.random_uuid(),
    }
}

/// `sanitizeTunnelProfilesData(data).profiles`.
fn sanitize(data: &Value, system: &dyn System) -> Vec<Profile> {
    let Some(Value::Arr(list)) = data.get("profiles") else {
        return Vec::new();
    };
    let mut seen: Vec<String> = Vec::new();
    let mut profiles = Vec::new();
    for entry in list {
        // `typeof entry === 'object'` admits arrays, which have none of the fields.
        if !matches!(entry, Value::Obj(_) | Value::Arr(_)) {
            continue;
        }
        let id = id_or_new(entry, system);
        let provider = field(entry, "provider", true);
        let mode = field(entry, "mode", true);
        let name = field(entry, "name", false);
        let hostname = field(entry, "hostname", false);
        let token = field(entry, "token", false);
        let origin_port = origin_port(entry.get("originPort"));
        if provider.is_empty() || mode.is_empty() || name.is_empty() || hostname.is_empty() || token.is_empty() {
            continue;
        }
        let key = format!("{provider}::{}", name.to_lowercase());
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let created_at = finite_or_now(entry.get("createdAt"), system);
        let updated_at = finite_or_now(entry.get("updatedAt"), system);
        profiles.push(Profile {
            id,
            name,
            provider,
            mode,
            hostname,
            origin_port,
            token,
            created_at,
            updated_at,
        });
    }
    profiles
}

/// `sanitizeTunnelProfilesData` over profiles already sanitized: the same normalizing and
/// de-duplication, nothing made up (every field is already set).
fn resanitize(profiles: Vec<Profile>) -> Vec<Profile> {
    let mut seen: Vec<String> = Vec::new();
    profiles
        .into_iter()
        .filter(|p| {
            let key = format!("{}::{}", p.provider, p.name.to_lowercase());
            let fresh = !seen.contains(&key);
            seen.push(key);
            fresh
        })
        .collect()
}

/// What reading one JSON file gave.
enum Read {
    /// Unreadable or not JSON: the original's catch.
    Nothing,
    Parsed(Value),
}

/// `JSON.parse(fs.readFileSync(path, 'utf8'))`; `None` when the original must answer.
fn read_json(path: &Path) -> Option<Read> {
    let Ok(bytes) = fs::read(path) else {
        return Some(Read::Nothing);
    };
    match json::parse(&String::from_utf8_lossy(&bytes)) {
        Ok(parsed) if parsed.lossy => None,
        Ok(parsed) => Some(Read::Parsed(parsed.value)),
        Err(JsonError::Syntax) => Some(Read::Nothing),
        Err(JsonError::TooDeep) => None,
    }
}

/// `readLegacyManagedRemoteEntries()`.
fn legacy_entries(read: &Read, system: &dyn System) -> Vec<Profile> {
    let Read::Parsed(parsed) = read else {
        return Vec::new();
    };
    let Some(Value::Arr(tunnels)) = parsed.get("tunnels") else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for entry in tunnels {
        if !matches!(entry, Value::Obj(_) | Value::Arr(_)) {
            continue;
        }
        let id = id_or_new(entry, system);
        let name = field(entry, "name", false);
        let hostname = field(entry, "hostname", false);
        let token = field(entry, "token", false);
        let origin_port = origin_port(entry.get("originPort"));
        if name.is_empty() || hostname.is_empty() || token.is_empty() {
            continue;
        }
        let created_at = finite_or_now(entry.get("updatedAt"), system);
        let updated_at = finite_or_now(entry.get("updatedAt"), system);
        entries.push(Profile {
            id,
            name,
            provider: "cloudflare".into(),
            mode: "managed-remote".into(),
            hostname,
            origin_port,
            token,
            created_at,
            updated_at,
        });
    }
    entries
}

/// `makeUniqueProfileName(provider, desired, existing)`.
fn unique_name(provider: &str, desired: &str, existing: &[Profile]) -> String {
    let desired = js_trim(desired);
    let taken: Vec<String> = existing.iter().filter(|p| p.provider == provider).map(|p| p.name.to_lowercase()).collect();
    if !taken.contains(&desired.to_lowercase()) {
        return desired.to_string();
    }
    (2..)
        .map(|index| format!("{desired}-{index}"))
        .find(|candidate| !taken.contains(&candidate.to_lowercase()))
        .unwrap_or_default()
}

/// `writePrivateJsonAtomic(path, data)`; `Err` is the message of what the original throws.
fn write_private_json(path: &Path, data: &Json, system: &dyn System) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let dir = path.parent().unwrap_or(Path::new("/"));
    fs::create_dir_all(dir).map_err(|e| fs_error(&e, "mkdir", Some(dir)))?;
    let temp = PathBuf::from(format!("{}.tmp-{}-{}", path.to_string_lossy(), std::process::id(), system.random_uuid()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|e| fs_error(&e, "open", Some(&temp)))?;
        file.write_all(stringify(data).as_bytes()).map_err(|e| fs_error(&e, "write", None))?;
        drop(file);
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o600)).map_err(|e| fs_error(&e, "chmod", Some(&temp)))?;
        fs::rename(&temp, path).map_err(|e| fs_rename_error(&e, &temp, path))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|e| fs_error(&e, "chmod", Some(path)))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// `writeTunnelProfilesToDisk({ version: 2, profiles })`.
fn write_store(data_root: &Path, profiles: &[Profile], system: &dyn System) -> Result<(), String> {
    let list = profiles.iter().map(|p| p.json(Json::str(&p.token))).collect();
    write_private_json(
        &data_root.join(STORE_FILE),
        &Json::Obj(vec![("version", Json::Num(2.0)), ("profiles", Json::Arr(list))]),
        system,
    )
}

/// `writeManagedRemotePairsToDiskFromProfiles({ profiles })`.
fn write_legacy_pairs(data_root: &Path, profiles: &[Profile], system: &dyn System) -> Result<(), String> {
    let tunnels = profiles
        .iter()
        .filter(|p| p.provider == "cloudflare" && p.mode == "managed-remote")
        .map(|p| {
            Json::Obj(vec![
                ("id", Json::str(&p.id)),
                ("name", Json::str(&p.name)),
                ("hostname", Json::str(&p.hostname)),
                ("originPort", Json::Num(p.origin_port)),
                ("token", Json::str(&p.token)),
                ("updatedAt", Json::Num(p.updated_at)),
            ])
        })
        .collect();
    write_private_json(
        &data_root.join(LEGACY_FILE),
        &Json::Obj(vec![("version", Json::Num(2.0)), ("tunnels", Json::Arr(tunnels))]),
        system,
    )
}

/// `warnIfUnsafeFilePermissions` (text output only; follows links, as `fs.statSync` does).
fn permission_warning(path: &Path) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = fs::metadata(path) else {
        return Some(String::new());
    };
    let perms = meta.permissions().mode() & 0o777;
    if perms & 0o077 == 0 {
        return Some(String::new());
    }
    let shown = path.to_str()?;
    Some(format!(
        "Warning: Profile file '{shown}' has permissions {perms:03o} (should be 600). Other users may be able to read tunnel tokens. Fix with: chmod 600 '{shown}'\n"
    ))
}

/// `resolveProfileByName(profiles, name, provider)`.
fn resolve<'p>(profiles: &'p [Profile], name: &str, provider: Option<&str>) -> Result<&'p Profile, String> {
    let wanted = js_trim(name).to_lowercase();
    let provider = provider.map(|p| js_trim(p).to_lowercase()).unwrap_or_default();
    let matches: Vec<&Profile> = profiles
        .iter()
        .filter(|p| p.name.to_lowercase() == wanted && (provider.is_empty() || p.provider == provider))
        .collect();
    match matches.as_slice() {
        [] => Err(format!("No tunnel profile found for name '{name}'. Run 'devryan tunnel profile list'.")),
        [one] => Ok(one),
        _ => Err(format!("Profile name '{name}' exists for multiple providers. Use --provider <id>.")),
    }
}

pub(crate) fn profile(parsed: &Parsed, has_plain_flag: bool, ctx: &Context) -> Option<Answer> {
    let sub = parsed.positional_or(2).map(|a| js_trim(a).to_lowercase()).unwrap_or_default();
    if sub == "add" {
        return None;
    }
    let human = !parsed.json && !parsed.quiet;
    if human && !ctx.plain_styles {
        return None;
    }
    let data_root = ctx.data_root?;
    let system = ctx.system;
    let store_path = data_root.join(STORE_FILE);

    // Read everything first.
    let warning = if human { permission_warning(&store_path)? } else { String::new() };
    let store = read_json(&store_path)?;
    let rewrite = matches!(&store, Read::Parsed(value) if value.get("version").and_then(Value::number) != Some(2.0));
    let legacy = read_json(&data_root.join(LEGACY_FILE))?;
    let writes = rewrite || matches!(legacy, Read::Parsed(_)) || sub == "remove";
    // An error after a write would be drawn by clack on a terminal without --plain.
    if writes && !parsed.json && ctx.stdout_is_tty && !has_plain_flag {
        return None;
    }

    let with_warning = |mut answer: Answer| {
        answer.stderr.insert_str(0, &warning);
        answer
    };
    let error = |message: String, code: u8| caught(&message, code, parsed.json, has_plain_flag, ctx).map(with_warning);

    // readTunnelProfilesFromDisk
    let mut profiles = match &store {
        Read::Nothing => Vec::new(),
        Read::Parsed(value) => {
            let sanitized = sanitize(value, system);
            if rewrite && write_store(data_root, &sanitized, system).is_err() {
                Vec::new()
            } else {
                sanitized
            }
        }
    };
    // ensureTunnelProfilesMigrated
    if profiles.is_empty() {
        let entries = legacy_entries(&legacy, system);
        if !entries.is_empty() {
            let mut migrated: Vec<Profile> = Vec::new();
            for entry in entries {
                let name = unique_name(&entry.provider, &entry.name, &migrated);
                migrated.push(Profile { name, ..entry });
            }
            let migrated = resanitize(migrated);
            if let Err(message) = write_store(data_root, &migrated, system).and_then(|()| write_legacy_pairs(data_root, &migrated, system)) {
                return error(message, EXIT_GENERAL_ERROR);
            }
            profiles = migrated;
        }
    }

    let clack = Clack::new(ctx);
    let name = parsed.name.as_deref().map(js_trim).unwrap_or("");
    match sub.as_str() {
        "" => {
            if parsed.json {
                let subcommands = ["list", "show", "add", "remove"].iter().map(|s| Json::str(s)).collect();
                let payload = vec![
                    ("status", Json::str("ok")),
                    ("command", Json::str("tunnel profile")),
                    ("subcommands", Json::Arr(subcommands)),
                ];
                return Some(with_warning(out(print_json(payload), 0)));
            }
            if parsed.quiet {
                return Some(with_warning(out(String::new(), 0)));
            }
            let mut text = clack.intro("Tunnel Profile");
            text.push_str(&clack.log(Symbol::Info, "Available subcommands\nlist, show, add, remove"));
            for step in [
                "List profiles: `devryan tunnel profile list`",
                "Show one profile: `devryan tunnel profile show --name <name>`",
                "Add profile: `devryan tunnel profile add --provider cloudflare --mode managed-remote --name <name> --hostname <host> --origin-port 3000 --token <token>`",
                "Remove profile: `devryan tunnel profile remove --name <name>`",
            ] {
                text.push_str(&clack.log(Symbol::Step, step));
            }
            text.push_str(&clack.outro("Choose a subcommand"));
            Some(with_warning(out(text, 0)))
        }
        "list" => {
            let filter = parsed.provider.as_deref().map(|p| js_trim(p).to_lowercase()).unwrap_or_default();
            let listed: Vec<&Profile> = profiles.iter().filter(|p| filter.is_empty() || p.provider == filter).collect();
            if parsed.json {
                let items = listed.iter().map(|p| p.output(parsed.show_secrets)).collect();
                let payload = vec![("status", Json::str("ok")), ("profiles", Json::Arr(items))];
                return Some(with_warning(out(print_json(payload), 0)));
            }
            if parsed.quiet {
                let text = listed.iter().map(|p| format!("{}\n", p.quiet_line())).collect();
                return Some(with_warning(out(text, 0)));
            }
            let mut text = clack.intro("Tunnel Profiles");
            for p in &listed {
                text.push_str(&clack.log(Symbol::Success, &p.human_lines(parsed.show_secrets)));
            }
            text.push_str(&clack.outro(&format!("{} profile(s)", listed.len())));
            Some(with_warning(out(text, 0)))
        }
        "show" | "remove" => {
            if name.is_empty() {
                return error(format!("`tunnel profile {sub}` requires --name <name>."), EXIT_GENERAL_ERROR);
            }
            let found = match resolve(&profiles, name, parsed.provider.as_deref()) {
                Ok(found) => found.clone(),
                Err(message) => return error(message, EXIT_GENERAL_ERROR),
            };
            if sub == "remove" {
                let next: Vec<Profile> = profiles.iter().filter(|p| p.id != found.id).cloned().collect();
                let next = resanitize(next);
                if let Err(message) = write_store(data_root, &next, system).and_then(|()| write_legacy_pairs(data_root, &next, system)) {
                    return error(message, EXIT_GENERAL_ERROR);
                }
                if parsed.json {
                    let payload = vec![
                        ("status", Json::str("ok")),
                        ("ok", Json::Bool(true)),
                        ("removed", found.output(parsed.show_secrets)),
                    ];
                    return Some(with_warning(out(print_json(payload), 0)));
                }
                if parsed.quiet {
                    return Some(with_warning(out(
                        format!("removed {} {}/{} {}\n", found.name, found.provider, found.mode, found.hostname),
                        0,
                    )));
                }
                let mut text = clack.intro("Tunnel Profile Removed");
                text.push_str(&clack.log(
                    Symbol::Success,
                    &format!("{} ({}/{})\n{}", found.name, found.provider, found.mode, found.hostname),
                ));
                text.push_str(&clack.outro("remove complete"));
                return Some(with_warning(out(text, 0)));
            }
            if parsed.json {
                let payload = vec![("status", Json::str("ok")), ("profile", found.output(parsed.show_secrets))];
                return Some(with_warning(out(print_json(payload), 0)));
            }
            if parsed.quiet {
                let line = format!("{} {}\n", found.quiet_line(), found.token_status(parsed.show_secrets));
                return Some(with_warning(out(line, 0)));
            }
            let mut text = clack.intro("Tunnel Profile");
            text.push_str(&clack.log(Symbol::Success, &found.human_lines(parsed.show_secrets)));
            text.push_str(&clack.outro("show complete"));
            Some(with_warning(out(text, 0)))
        }
        unknown => {
            let hint = suggestion_hint(unknown, &["list", "show", "add", "remove"]);
            error(
                format!("Unknown tunnel profile subcommand '{unknown}'.{hint} Use 'devryan tunnel help'."),
                EXIT_USAGE_ERROR,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_of_a_string_follows_javascript() {
        assert_eq!(js_string_to_number("0x400"), 1024.0);
        assert_eq!(js_string_to_number("1024."), 1024.0);
        assert_eq!(js_string_to_number(".5e4"), 5000.0);
        assert!(js_string_to_number("1_024").is_nan());
        assert!(js_string_to_number("inf").is_nan());
        assert_eq!(js_string_to_number("-Infinity"), f64::NEG_INFINITY);
    }

    fn masked(token: &str) -> String {
        let mut text = String::new();
        crate::port::write_json_value(&mask_token(token), &mut text);
        text
    }

    #[test]
    fn mask_counts_utf16_units() {
        assert_eq!(masked("tökén-ßß"), "\"****n-ßß\"");
        assert_eq!(masked("x"), "\"*\"");
        assert_eq!(masked(""), "\"***\"");
        // Five units: the last four start inside the pair.
        assert_eq!(masked("😀abc"), "\"****\\ude00abc\"");
    }

    #[test]
    fn unique_names_count_up() {
        let taken = |name: &str| Profile {
            id: String::new(),
            name: name.into(),
            provider: "cloudflare".into(),
            mode: "managed-remote".into(),
            hostname: "h".into(),
            origin_port: 3000.0,
            token: "t".into(),
            created_at: 0.0,
            updated_at: 0.0,
        };
        assert_eq!(unique_name("cloudflare", "a", &[]), "a");
        assert_eq!(unique_name("cloudflare", "A", &[taken("a"), taken("a-2")]), "A-3");
        assert_eq!(unique_name("ngrok", "a", &[taken("a")]), "a");
    }
}
