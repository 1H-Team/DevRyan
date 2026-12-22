//! The app's end of the channel to the guardian (guard/src/main.rs). Nothing here knows the update protocol.
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::sync::Arc;

#[derive(Clone, Default)]
pub struct Channel(Option<Arc<UnixStream>>);

impl Channel {
    /// Before any other thread and any window. Without an update there is no channel and nothing happens.
    pub fn open() -> Channel {
        let fd = std::env::var("DEVRYAN_GUARD_FD").ok().and_then(|v| v.parse::<i32>().ok());
        let program = std::env::var_os("DEVRYAN_GUARD");
        // The one-app lock stays with this process and goes to none that it starts.
        if let Some(lock) = std::env::var("DEVRYAN_LOCK_FD").ok().and_then(|v| v.parse::<i32>().ok()) {
            // SAFETY: a flag on a descriptor that exec handed over.
            unsafe { libc::fcntl(lock, libc::F_SETFD, libc::FD_CLOEXEC); }
        }
        // SAFETY: one thread so far; the descriptor was handed over by exec and has no other owner.
        let stream = unsafe {
            std::env::remove_var("DEVRYAN_GUARD_FD");
            std::env::remove_var("DEVRYAN_GUARD");
            std::env::remove_var("DEVRYAN_LOCK_FD");
            let Some(fd) = fd else { return Channel(None) };
            UnixStream::from_raw_fd(fd)
        };
        // SAFETY: as above. Processes the app starts must not hold the channel open after it.
        unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC); }
        let stream = Arc::new(stream);
        let ear = stream.clone();
        std::thread::spawn(move || {
            let mut heard = Vec::new();
            let _ = (&*ear).read_to_end(&mut heard);
            if heard.ends_with(b"accepted\n") { return; }
            // The guardian died. Its program, in this process, asks for the rollback; the window goes with the exec.
            if let Some(program) = program {
                let error = std::process::Command::new(program).args(std::env::args_os().skip(1)).arg("--devryan-guard-lost").exec();
                eprintln!("[e3x] {error}");
            }
            std::process::abort();
        });
        Channel(Some(stream))
    }
    pub fn say(&self, word: &str) { if let Some(mut s) = self.0.as_deref() { let _ = s.write_all(format!("{word}\n").as_bytes()); } }
}
