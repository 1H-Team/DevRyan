//! `devryan-edge`: the Rust edge in front of the JavaScript server
//! (packages/native/DOCUMENTATION.md, design X4a). It owns the public socket,
//! forwards every request to the server's private Unix socket with one signed
//! socket-facts header, and under `devryan serve` supervises the server as its
//! child.

pub mod answer;
pub mod buffers;
pub mod crypto;
pub mod facts;
pub mod front;
pub mod gate;
pub mod proxy;
pub mod relay;
pub mod request;
pub mod respond;
pub mod shell;
pub mod ssh;
pub mod supervise;
pub mod sys;
pub mod util;
