//! The socket-facts header (design 35 §2.2). The edge adds one header line to
//! every request head it forwards:
//!
//! `X-DevRyan-Edge-Facts: 1.<base64url(json)>.<base64url(HMAC-SHA256(key, "devryan-edge-facts\n" + json + "\n" + method + " " + target))>`
//!
//! with `json = {"peer":{"address","port","family"},"local":{"address","port"},"listen":{"address","port"},"tls":false,"conn":N,"seq":N}`.
//! The server (`packages/web/server/lib/security/edge-facts.js`) verifies it
//! before any handler or upgrade listener runs, and reads every socket fact
//! from it. Addresses are written as Node writes `socket.remoteAddress`.
#![forbid(unsafe_code)]

use std::net::{IpAddr, SocketAddr};

use crate::crypto;

/// The header's name; the edge removes every client header starting with `PREFIX`.
pub const HEADER_NAME: &str = "X-DevRyan-Edge-Facts";
pub const PREFIX: &[u8] = b"x-devryan-edge-";
/// The domain separator of the MAC'd message.
const DOMAIN: &[u8] = b"devryan-edge-facts\n";
/// An upper bound on the header's name plus value, in bytes. The server raises
/// its header-size limit by exactly this much, so a head that passes today
/// still passes with the header added (design 35 §2.3 point 6).
pub const MAX_HEADER_BYTES: usize = 1024;

/// What the edge knows about one public connection; constant for its life.
#[derive(Clone, Debug)]
pub struct Connection {
    pub peer: SocketAddr,
    pub local: SocketAddr,
    pub listen: SocketAddr,
    pub id: u64,
}

fn address(ip: IpAddr) -> String {
    ip.to_string()
}

fn family(ip: IpAddr) -> &'static str {
    match ip {
        IpAddr::V4(_) => "IPv4",
        IpAddr::V6(_) => "IPv6",
    }
}

impl Connection {
    /// The JSON text for request number `seq` on this connection (1-based).
    pub fn json(&self, seq: u64) -> String {
        format!(
            r#"{{"peer":{{"address":"{}","port":{},"family":"{}"}},"local":{{"address":"{}","port":{}}},"listen":{{"address":"{}","port":{}}},"tls":false,"conn":{},"seq":{}}}"#,
            address(self.peer.ip()),
            self.peer.port(),
            family(self.peer.ip()),
            address(self.local.ip()),
            self.local.port(),
            address(self.listen.ip()),
            self.listen.port(),
            self.id,
            seq
        )
    }
}

/// The whole header line, CRLF included, for one request.
pub fn header_line(key: &[u8], connection: &Connection, seq: u64, method: &[u8], target: &[u8]) -> Vec<u8> {
    let json = connection.json(seq);
    let mut message = Vec::with_capacity(DOMAIN.len() + json.len() + method.len() + target.len() + 2);
    message.extend_from_slice(DOMAIN);
    message.extend_from_slice(json.as_bytes());
    message.push(b'\n');
    message.extend_from_slice(method);
    message.push(b' ');
    message.extend_from_slice(target);
    let mac = crypto::hmac_sha256(key, &message);
    let mut line = Vec::with_capacity(HEADER_NAME.len() + 2 + json.len() * 4 / 3 + 48 + 2);
    line.extend_from_slice(HEADER_NAME.as_bytes());
    line.extend_from_slice(b": 1.");
    line.extend_from_slice(crypto::base64url(json.as_bytes()).as_bytes());
    line.push(b'.');
    line.extend_from_slice(crypto::base64url(&mac).as_bytes());
    line.extend_from_slice(b"\r\n");
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_longest_header_fits_the_bound() {
        let wide: SocketAddr = "[ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff]:65535".parse().unwrap();
        let connection = Connection {
            peer: wide,
            local: wide,
            listen: wide,
            id: u64::MAX,
        };
        let line = header_line(&[7; 32], &connection, u64::MAX, b"GET", b"/");
        // Name, colon and space, value; not the CRLF.
        assert!(line.len() - 2 <= MAX_HEADER_BYTES, "{}", line.len());
    }

    #[test]
    fn json_writes_addresses_as_node_does() {
        let connection = Connection {
            peer: "[::ffff:127.0.0.1]:5000".parse().unwrap(),
            local: "127.0.0.1:3000".parse().unwrap(),
            listen: "0.0.0.0:3000".parse().unwrap(),
            id: 4,
        };
        assert_eq!(
            connection.json(2),
            r#"{"peer":{"address":"::ffff:127.0.0.1","port":5000,"family":"IPv6"},"local":{"address":"127.0.0.1","port":3000},"listen":{"address":"0.0.0.0","port":3000},"tls":false,"conn":4,"seq":2}"#
        );
    }

    /// The same vector is pinned in the server's `edge-facts.test.js` (computed
    /// independently with Python's `hmac`), so both sides sign the same bytes.
    #[test]
    fn the_header_matches_the_shared_vector() {
        let connection = Connection {
            peer: "[::ffff:127.0.0.1]:5000".parse().unwrap(),
            local: "127.0.0.1:3000".parse().unwrap(),
            listen: "0.0.0.0:3000".parse().unwrap(),
            id: 4,
        };
        let line = header_line(&[0x5a; 32], &connection, 2, b"GET", b"/a?b=%C3%A9");
        assert_eq!(
            String::from_utf8(line).unwrap(),
            "X-DevRyan-Edge-Facts: 1.eyJwZWVyIjp7ImFkZHJlc3MiOiI6OmZmZmY6MTI3LjAuMC4xIiwicG9ydCI6NTAwMCwiZmFtaWx5IjoiSVB2NiJ9LCJsb2NhbCI6eyJhZGRyZXNzIjoiMTI3LjAuMC4xIiwicG9ydCI6MzAwMH0sImxpc3RlbiI6eyJhZGRyZXNzIjoiMC4wLjAuMCIsInBvcnQiOjMwMDB9LCJ0bHMiOmZhbHNlLCJjb25uIjo0LCJzZXEiOjJ9.LjcoZBNr-ohvHGEvy1VC5IB4vU8jLu-udvuL_QMaWUw\r\n"
        );
    }
}
