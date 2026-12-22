//! Addresses and the private socket directory.

use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;

/// True for 127.0.0.0/8 and ::1 (and ::ffff:127.0.0.0/104).
pub fn is_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()),
    }
}

/// `host:port` or `[v6]:port`. Any interface may be named: the server reads
/// every socket fact from the edge's header, so a non-loopback peer is never
/// taken for a local one (design 35 §2).
pub fn parse_listen(text: &str) -> Result<SocketAddr, String> {
    text.parse()
        .map_err(|_| format!("--listen {text:?} is not an address such as 127.0.0.1:3000 or [::]:0"))
}

/// macOS refuses Unix socket paths of 104 bytes or more (`sun_path`).
pub const MAX_SOCKET_PATH: usize = 103;

/// The server's request socket in `dir`, refused with a named error when its path is too long.
pub fn request_socket(dir: &Path) -> Result<PathBuf, String> {
    let path = dir.join("c.sock");
    if path.as_os_str().len() > MAX_SOCKET_PATH {
        return Err(format!(
            "edge_socket_path_too_long: {} is {} bytes; Unix sockets allow {MAX_SOCKET_PATH}",
            path.display(),
            path.as_os_str().len()
        ));
    }
    Ok(path)
}

/// Where the edge's private directory `name` goes: under `temp`, or under
/// /tmp when the request socket's path there would pass the limit (as the
/// held start does in lib/edge/held.js).
pub fn private_dir_path(temp: &Path, name: &str) -> PathBuf {
    let dir = temp.join(name);
    if dir.join("c.sock").as_os_str().len() <= MAX_SOCKET_PATH {
        dir
    } else {
        Path::new("/tmp").join(name)
    }
}

/// Lowercase hexadecimal.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The lines that may wait for a stderr that is not read; more are dropped.
const LOG_LINES: usize = 64;

/// Writes one line on stderr from a thread of its own. Whoever reads it may be
/// gone (`eprintln!` would panic) or not read (the write would block), and
/// neither may hold up the caller. The receiver hears once it is written: for
/// a process about to exit, to wait a moment for it.
pub fn log_line(line: String) -> Receiver<()> {
    type Line = (String, SyncSender<()>);
    static LOG: LazyLock<SyncSender<Line>> = LazyLock::new(|| {
        let (sender, lines) = sync_channel::<Line>(LOG_LINES);
        // Without a thread the lines are dropped: `try_send` then fails.
        let _ = thread::Builder::new().name("edge-log".into()).spawn(move || {
            for (line, written) in lines {
                let _ = writeln!(std::io::stderr(), "{line}");
                let _ = written.try_send(());
            }
        });
        sender
    });
    let (sender, written) = sync_channel(1);
    let _ = LOG.try_send((line, sender));
    written
}

/// `log_line` for an event.
pub fn log_event(event: &serde_json::Value) -> Receiver<()> {
    log_line(event.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listen_addresses_of_any_interface_parse() {
        assert!(parse_listen("127.0.0.1:0").is_ok());
        assert!(parse_listen("0.0.0.0:3000").is_ok());
        assert!(parse_listen("[::]:0").is_ok());
        assert!(parse_listen("localhost:3000").is_err());
        assert!(is_loopback("::ffff:127.0.0.1".parse().unwrap()));
        assert!(!is_loopback("192.168.1.2".parse().unwrap()));
    }

    #[test]
    fn long_socket_paths_are_refused_by_name() {
        assert!(request_socket(Path::new("/tmp/dre-01234567")).is_ok());
        let long = format!("/tmp/{}", "d".repeat(100));
        assert!(request_socket(Path::new(&long)).unwrap_err().starts_with("edge_socket_path_too_long"));
        assert_eq!(private_dir_path(Path::new("/var/t"), "dre-01234567"), Path::new("/var/t/dre-01234567"));
        assert_eq!(private_dir_path(Path::new(&long), "dre-01234567"), Path::new("/tmp/dre-01234567"));
    }
}
