//! The few operating-system calls std does not offer: signals to a process
//! group, a reset (SO_LINGER 0) close, a SIGTERM/SIGINT flag, raising the
//! open-file limit, pipes and descriptor moves for the child's descriptors 3
//! and 4, and reading a secrets descriptor once.

use std::fs::File;
use std::io::{self, Read};
use std::net::TcpStream;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};

pub const SIGTERM: i32 = libc::SIGTERM;
pub const SIGKILL: i32 = libc::SIGKILL;

/// Sends `signal` to the process group `pgid`. Refuses group 0 and 1, which
/// would mean "my own group" and "every process".
pub fn kill_group(pgid: i32, signal: i32) -> io::Result<()> {
    if pgid <= 1 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "refusing to signal process group 0 or 1"));
    }
    // SAFETY: killpg has no memory-safety preconditions; the group id was checked above.
    let result = unsafe { libc::killpg(pgid, signal) };
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Sends `signal` to one process.
pub fn kill_pid(pid: i32, signal: i32) -> io::Result<()> {
    if pid <= 1 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "refusing to signal pid 0 or 1"));
    }
    // SAFETY: kill has no memory-safety preconditions; the pid was checked above.
    let result = unsafe { libc::kill(pid, signal) };
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// True while any process of group `pgid` exists (signal 0 probes without delivering).
pub fn group_alive(pgid: i32) -> bool {
    if pgid <= 1 {
        return false;
    }
    // SAFETY: as in kill_group; signal 0 only checks existence and permission.
    let result = unsafe { libc::killpg(pgid, 0) };
    result == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// True while the process `pid` exists.
pub fn pid_alive(pid: i32) -> bool {
    if pid <= 1 {
        return false;
    }
    // SAFETY: as in kill_pid; signal 0 only checks existence and permission.
    let result = unsafe { libc::kill(pid, 0) };
    result == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Closes `stream` with a reset instead of a FIN, as a refused or reset
/// connection looks to a client.
pub fn reset(stream: &TcpStream) {
    let linger = libc::linger { l_onoff: 1, l_linger: 0 };
    // SAFETY: the descriptor is owned by `stream` and open for this call; the
    // option value points at a live `linger` of the size passed.
    unsafe {
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_LINGER,
            (&linger as *const libc::linger).cast(),
            std::mem::size_of::<libc::linger>() as libc::socklen_t,
        );
    }
}

/// Node's listen backlog (`server.listen` without one: 511, capped by the
/// kernel's `somaxconn`). Rust's `TcpListener::bind` listens with 128, so a
/// burst of connections that Node would queue could be reset on Linux.
pub const NODE_LISTEN_BACKLOG: i32 = 511;

/// Listens again on a bound, listening socket with `backlog`; the kernel
/// takes the new length (and caps it at `somaxconn`).
pub fn set_listen_backlog(listener: &std::net::TcpListener, backlog: i32) -> io::Result<()> {
    // SAFETY: the descriptor is owned by `listener` and open for this call.
    let result = unsafe { libc::listen(listener.as_raw_fd(), backlog) };
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// The kernel buffers asked for on the private socket, both ways. macOS gives
/// a Unix stream socket 8 KiB (`net.local.stream.sendspace`), and the sender's
/// send buffer alone sets how much one write moves: Node's writes of a large
/// response then wake the event loop every 8 KiB. An accepted socket takes its
/// buffers from the listening socket, so `tune-upstream` sets them on the
/// server's listener and the edge on its own end of each connection.
pub const UPSTREAM_SOCKET_BUFFER: i32 = 1024 * 1024;

fn socket_int(fd: RawFd, level: i32, name: i32) -> io::Result<i32> {
    let mut value: libc::c_int = 0;
    let mut length = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: getsockopt writes at most `length` bytes into a live c_int and updates `length`.
    let result = unsafe { libc::getsockopt(fd, level, name, (&mut value as *mut libc::c_int).cast(), &mut length) };
    if result == 0 { Ok(value) } else { Err(io::Error::last_os_error()) }
}

fn set_socket_int(fd: RawFd, level: i32, name: i32, value: i32) -> io::Result<()> {
    // SAFETY: setsockopt reads one live c_int of the size passed.
    let result = unsafe {
        libc::setsockopt(
            fd,
            level,
            name,
            (&value as *const libc::c_int).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Sets the send and receive buffers of the socket `fd` to `bytes` each and
/// returns the sizes the kernel reports afterwards.
pub fn set_socket_buffers(fd: RawFd, bytes: i32) -> io::Result<(i32, i32)> {
    set_socket_int(fd, libc::SOL_SOCKET, libc::SO_SNDBUF, bytes)?;
    set_socket_int(fd, libc::SOL_SOCKET, libc::SO_RCVBUF, bytes)?;
    Ok((
        socket_int(fd, libc::SOL_SOCKET, libc::SO_SNDBUF)?,
        socket_int(fd, libc::SOL_SOCKET, libc::SO_RCVBUF)?,
    ))
}

/// Refuses `fd` unless it is a listening Unix stream socket.
pub fn check_unix_listener(fd: RawFd) -> io::Result<()> {
    let refuse = |what: &str| io::Error::new(io::ErrorKind::InvalidInput, format!("descriptor {fd} is not {what}"));
    if socket_int(fd, libc::SOL_SOCKET, libc::SO_TYPE).map_err(|_| refuse("a socket"))? != libc::SOCK_STREAM {
        return Err(refuse("a stream socket"));
    }
    // macOS answers SO_ACCEPTCONN with ENOPROTOOPT on Unix sockets: a socket
    // with a peer is a connection, not a listener.
    // SAFETY: as below; getpeername writes at most `length` bytes into the live `peer`.
    let mut peer: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut peer_length = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    // SAFETY: the pointer and length describe the live `peer`.
    if unsafe { libc::getpeername(fd, (&mut peer as *mut libc::sockaddr_storage).cast(), &mut peer_length) } == 0 {
        return Err(refuse("a listener (it has a peer)"));
    }
    // SAFETY: an all-zero sockaddr_storage is a valid value; getsockname writes at most `length` bytes into it.
    let mut address: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut length = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    // SAFETY: as above; the pointer and length describe the live `address`.
    if unsafe { libc::getsockname(fd, (&mut address as *mut libc::sockaddr_storage).cast(), &mut length) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if i32::from(address.ss_family) != libc::AF_UNIX {
        return Err(refuse("a Unix socket"));
    }
    Ok(())
}

/// Waits until `fd` has bytes to read, its peer closed, or it failed: true.
/// False when `timeout` passed first (`None` waits as long as it takes).
pub fn wait_readable(fd: RawFd, timeout: Option<std::time::Duration>) -> io::Result<bool> {
    let millis = timeout.map_or(-1, |timeout| {
        i32::try_from(timeout.as_millis().max(u128::from(!timeout.is_zero()))).unwrap_or(i32::MAX)
    });
    let mut entry = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        // SAFETY: poll reads and writes one live pollfd.
        let result = unsafe { libc::poll(&mut entry, 1, millis) };
        if result >= 0 {
            return Ok(result > 0);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Raises the soft limit on open files as far as the kernel allows, the way
/// Node does at start (its `node.cc`): to the hard limit, or, when the kernel
/// refuses that (macOS caps it at `kern.maxfilesperproc` even when the hard
/// limit is unlimited), to the highest value it accepts, found by halving.
/// Returns the soft limit in force afterwards. Processes started later inherit
/// it, as children of Node inherit Node's.
pub fn raise_open_file_limit() -> io::Result<libc::rlim_t> {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: getrlimit writes one `rlimit` through a pointer to a live value.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if limit.rlim_cur == libc::RLIM_INFINITY || limit.rlim_cur >= limit.rlim_max {
        return Ok(limit.rlim_cur);
    }
    let hard = limit.rlim_max;
    let set = |value: libc::rlim_t| {
        let attempt = libc::rlimit {
            rlim_cur: value,
            rlim_max: hard,
        };
        // SAFETY: setrlimit reads one `rlimit` through a pointer to a live value.
        unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &attempt) == 0 }
    };
    let ceiling: libc::rlim_t = if hard == libc::RLIM_INFINITY { 1 << 20 } else { hard };
    if set(ceiling) {
        return Ok(ceiling);
    }
    // `low` is in force (or the original value), `high` was refused. A refused
    // call changes nothing, so the last accepted value is the one in force.
    let (mut low, mut high) = (limit.rlim_cur, ceiling);
    while low + 1 < high {
        let middle = low + (high - low) / 2;
        if set(middle) {
            low = middle;
        } else {
            high = middle;
        }
    }
    Ok(low)
}

/// The process at the other end of the connected Unix socket `fd`.
pub fn peer_pid(fd: RawFd) -> io::Result<i32> {
    #[cfg(target_vendor = "apple")]
    return socket_int(fd, libc::SOL_LOCAL, libc::LOCAL_PEERPID);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let mut peer = libc::ucred { pid: 0, uid: 0, gid: 0 };
        let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: getsockopt writes at most `length` bytes into a live ucred and updates `length`.
        let result = unsafe { libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_PEERCRED, (&mut peer as *mut libc::ucred).cast(), &mut length) };
        return if result == 0 { Ok(peer.pid) } else { Err(io::Error::last_os_error()) };
    }
    #[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
    {
        let _ = fd;
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// The process group of the process `pid`.
pub fn process_group(pid: i32) -> io::Result<i32> {
    if pid <= 1 {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    // SAFETY: getpgid has no memory-safety preconditions.
    let group = unsafe { libc::getpgid(pid) };
    if group > 0 { Ok(group) } else { Err(io::Error::last_os_error()) }
}

/// Who a process is: its number may be used again, but not with the same start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Process {
    pub pid: i32,
    pub parent: i32,
    /// When it started, in a unit of the system's that only grows.
    pub started: u64,
}

/// What the system says about the process `pid`.
pub fn process(pid: i32) -> io::Result<Process> {
    #[cfg(target_vendor = "apple")]
    {
        // SAFETY: all zeros is a value of this plain C struct.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        // SAFETY: the call writes at most `size` bytes into the live struct.
        let written = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&mut info as *mut libc::proc_bsdinfo).cast(), size) };
        if written != size {
            return Err(io::Error::last_os_error());
        }
        Ok(Process {
            pid,
            parent: info.pbi_ppid as i32,
            started: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
        })
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
        // The name in parentheses may hold anything; the fields after it count from the third.
        let fields: Vec<&str> = stat.rsplit_once(')').map_or("", |(_, rest)| rest).split_whitespace().collect();
        let field = |at: usize| fields.get(at - 3).and_then(|field| field.parse::<u64>().ok());
        match (field(4), field(22)) {
            (Some(parent), Some(started)) => Ok(Process {
                pid,
                parent: parent as i32,
                started,
            }),
            _ => Err(io::Error::from(io::ErrorKind::InvalidData)),
        }
    }
    #[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
    {
        let _ = pid;
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// The processes from `pid` up to its ancestor `ancestor`, both included; `None` when that is not
/// one, or cannot be told.
pub fn descent(pid: i32, ancestor: i32) -> Option<Vec<Process>> {
    let mut line = vec![process(pid).ok()?];
    while let Some(last) = line.last().copied().filter(|last| last.pid != ancestor) {
        let parent = process(last.parent).ok().filter(|_| last.parent > 1)?;
        // A parent is the older one: a younger process only has its number.
        if parent.started > last.started || line.len() >= 32 {
            return None;
        }
        line.push(parent);
    }
    Some(line)
}

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop_signal(_signal: libc::c_int) {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
}

/// Routes SIGTERM and SIGINT to a flag that `stop_requested` reads.
pub fn install_stop_handler() {
    let handler = on_stop_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
    unsafe {
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGINT, handler);
    }
}

pub fn stop_requested() -> bool {
    STOP_REQUESTED.load(Ordering::SeqCst)
}

/// Held while a descriptor is made without close-on-exec and then marked
/// (where the system has no `pipe2`), and while the edge starts a process
/// (supervise.rs), so no process the edge starts inherits a half-made one.
pub static DESCRIPTORS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A pipe; both ends close-on-exec from the start: `pipe2(O_CLOEXEC)` where
/// the system has it, otherwise `pipe` and `fcntl` under `DESCRIPTORS`.
pub fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as libc::c_int; 2];
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "freebsd", target_os = "netbsd", target_os = "openbsd"))]
    {
        // SAFETY: pipe2 writes two descriptors into a live two-element array.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: pipe2 succeeded, so both descriptors are open and owned by nothing else.
        Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "freebsd", target_os = "netbsd", target_os = "openbsd")))]
    {
        let _made = DESCRIPTORS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // SAFETY: pipe writes two descriptors into a live two-element array.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: pipe succeeded, so both descriptors are open and owned by nothing else.
        let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        for fd in [&read, &write] {
            // SAFETY: fcntl on a descriptor this function owns.
            if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok((read, write))
    }
}

/// True when `fd` is close-on-exec.
pub fn close_on_exec(fd: RawFd) -> io::Result<bool> {
    // SAFETY: F_GETFD reads one open descriptor's flags.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(flags & libc::FD_CLOEXEC != 0)
}

/// A close-on-exec duplicate of `fd` numbered 10 or higher.
pub fn dup_high(fd: &OwnedFd) -> io::Result<OwnedFd> {
    // SAFETY: fcntl F_DUPFD_CLOEXEC on an open descriptor returns a new one or -1.
    let duplicate = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 10) };
    if duplicate < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the duplicate is open and owned by nothing else.
    Ok(unsafe { OwnedFd::from_raw_fd(duplicate) })
}

/// Reads descriptor `fd` (3 or higher, inherited from the parent for this
/// purpose) to end of file, at most `limit` bytes, and closes it.
pub fn read_secrets_fd(fd: RawFd, limit: usize) -> io::Result<Vec<u8>> {
    if fd < 3 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the secrets descriptor must be 3 or higher"));
    }
    // SAFETY: fcntl F_GETFD only reads descriptor flags.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("descriptor {fd} is not open")));
    }
    // SAFETY: the parent opened `fd` for this process to read once; nothing
    // else in the edge uses it, and the File closes it when dropped.
    let file = unsafe { File::from_raw_fd(fd) };
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "the secrets descriptor holds too much"));
    }
    Ok(bytes)
}

/// `count` bytes from the kernel's random source.
pub fn random_bytes(count: usize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0u8; count];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_pipe_ends_are_close_on_exec() {
        let (read, write) = pipe().unwrap();
        assert!(close_on_exec(read.as_raw_fd()).unwrap());
        assert!(close_on_exec(write.as_raw_fd()).unwrap());
    }
}
