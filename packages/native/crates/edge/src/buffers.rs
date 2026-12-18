//! Copy buffers lent only while bytes are in flight. A connection waits for
//! readable data holding no buffer (sys::wait_readable), borrows one for a
//! read and the write that follows, and gives it back: an idle connection
//! holds none, so memory follows the bytes moving, not the connections open.
//! A few returned buffers are kept for the next borrower; the rest are
//! unmapped, so their pages go back to the kernel instead of staying in the
//! allocator.

use std::ops::{Deref, DerefMut};
use std::ptr::NonNull;
use std::sync::Mutex;

/// One buffer's size: a quarter of the private socket's buffers (sys::UPSTREAM_SOCKET_BUFFER).
pub const COPY_BUFFER: usize = 256 * 1024;
/// Returned buffers kept for reuse; more are unmapped.
const KEPT: usize = 4;

struct Region(NonNull<u8>);

// SAFETY: a Region is an exclusively owned anonymous mapping; nothing else aliases it.
unsafe impl Send for Region {}

impl Region {
    fn map() -> Option<Self> {
        // SAFETY: an anonymous private mapping with no address hint has no preconditions.
        let address = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                COPY_BUFFER,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        if address == libc::MAP_FAILED {
            return None;
        }
        NonNull::new(address.cast()).map(Self)
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        // SAFETY: the mapping was made by `map` with this length and is unmapped once.
        unsafe {
            libc::munmap(self.0.as_ptr().cast(), COPY_BUFFER);
        }
    }
}

static KEPT_REGIONS: Mutex<Vec<Region>> = Mutex::new(Vec::new());

/// A lent buffer: `COPY_BUFFER` bytes, given back when dropped.
pub struct Lease(Option<Region>, Option<Box<[u8]>>);

/// Borrows a buffer: a kept one, a new mapping, or (when mapping fails) a heap allocation.
pub fn lease() -> Lease {
    let kept = KEPT_REGIONS.lock().ok().and_then(|mut regions| regions.pop());
    match kept.or_else(Region::map) {
        Some(region) => Lease(Some(region), None),
        None => Lease(None, Some(vec![0u8; COPY_BUFFER].into_boxed_slice())),
    }
}

impl Deref for Lease {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match (&self.0, &self.1) {
            // SAFETY: the region is a live mapping of COPY_BUFFER readable bytes owned by this lease.
            (Some(region), _) => unsafe { std::slice::from_raw_parts(region.0.as_ptr(), COPY_BUFFER) },
            (None, Some(heap)) => heap,
            (None, None) => &[],
        }
    }
}

impl DerefMut for Lease {
    fn deref_mut(&mut self) -> &mut [u8] {
        match (&mut self.0, &mut self.1) {
            // SAFETY: as in `deref`; the lease is borrowed mutably, so no other reference exists.
            (Some(region), _) => unsafe { std::slice::from_raw_parts_mut(region.0.as_ptr(), COPY_BUFFER) },
            (None, Some(heap)) => heap,
            (None, None) => &mut [],
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(region) = self.0.take()
            && let Ok(mut regions) = KEPT_REGIONS.lock()
            && regions.len() < KEPT
        {
            regions.push(region);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leases_are_whole_writable_and_reused() {
        let mut first = lease();
        assert_eq!(first.len(), COPY_BUFFER);
        first[0] = 1;
        first[COPY_BUFFER - 1] = 2;
        drop(first);
        let many: Vec<Lease> = (0..KEPT + 3).map(|_| lease()).collect();
        assert!(many.iter().all(|lease| lease.len() == COPY_BUFFER));
        drop(many);
        assert!(KEPT_REGIONS.lock().unwrap().len() <= KEPT);
    }
}
