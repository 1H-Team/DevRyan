//! Scripted ends of the shell channel for tests/relay.rs and tests/app_shell.rs:
//! the shell's (`s.sock`) and the server's (`k.sock`), line by line.
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use devryan_edge::{crypto, shell};
use serde_json::{Value, json};

pub const WAIT: Duration = Duration::from_secs(20);

pub struct Peer {
    pub reader: BufReader<UnixStream>,
    pub writer: UnixStream,
}

impl Peer {
    pub fn new(stream: UnixStream) -> Self {
        // An other end that does not read fails the test instead of holding it up.
        let _ = stream.set_write_timeout(Some(WAIT));
        Self {
            reader: BufReader::new(stream.try_clone().unwrap()),
            writer: stream,
        }
    }
    pub fn send(&mut self, value: Value) {
        self.writer.write_all(format!("{value}\n").as_bytes()).unwrap();
    }
    pub fn recv(&mut self) -> Value {
        self.try_recv(WAIT).expect("a message")
    }
    /// The next message; `None` at the end, or when none came within `timeout`.
    pub fn try_recv(&mut self, timeout: Duration) -> Option<Value> {
        // macOS refuses it once the other end is gone; the read then does not block.
        let _ = self.reader.get_ref().set_read_timeout(Some(timeout));
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(serde_json::from_str(&line).unwrap()),
        }
    }
    pub fn close(self) {
        let _ = self.writer.shutdown(std::net::Shutdown::Both);
    }
}

/// The listening end's handshake (the shell on `s.sock`): checks the edge's proof under `key`.
pub fn shell_handshake(stream: UnixStream, key: &[u8]) -> Result<Peer, String> {
    let mut peer = Peer::new(stream);
    let mine = crypto::base64url(&[7u8; 32]);
    peer.send(json!({ "shell": 1, "nonce": mine }));
    let hello = peer.try_recv(WAIT).ok_or("no edge hello")?;
    let theirs = hello["nonce"].as_str().ok_or("no edge nonce")?.to_owned();
    if hello["proof"] != json!(shell::proof(key, "edge", &mine, &theirs)) {
        return Err("the edge did not prove the key".into());
    }
    peer.send(json!({ "proof": shell::proof(key, "shell", &theirs, &mine) }));
    Ok(peer)
}

/// The connecting end's handshake (the server on `k.sock`): checks the relay's proof under `key`.
pub fn server_handshake(stream: UnixStream, key: &[u8]) -> Result<Peer, String> {
    let mut peer = Peer::new(stream);
    let hello = peer.try_recv(WAIT).ok_or("no relay hello")?;
    let theirs = hello["nonce"].as_str().ok_or("no relay nonce")?.to_owned();
    let mine = crypto::base64url(&[8u8; 32]);
    peer.send(json!({ "shell": 1, "nonce": mine, "proof": shell::proof(key, "server", &theirs, &mine) }));
    let answer = peer.try_recv(WAIT).ok_or("the relay refused the server's proof")?;
    if answer["proof"] != json!(shell::proof(key, "relay", &mine, &theirs)) {
        return Err("the relay did not prove the key".into());
    }
    Ok(peer)
}
