//! Which signals this process was told to ignore, which `std` doesn't offer.

use std::io;
use std::ptr;

/// Whether the process ignores `signal`, as a shell without job control sets up for `ow wait &`.
pub(crate) fn is_ignored(signal: i32) -> io::Result<bool> {
    // SAFETY: `sigaction` is a plain C struct, for which all zeros is a valid value.
    #[expect(unsafe_code, reason = "no safe wrapper returns the current action")]
    let mut current: libc::sigaction = unsafe { std::mem::zeroed() };
    // SAFETY: without a new action this only reads the current one into a live, writable value of the
    // type that `sigaction` fills in, and it doesn't keep the pointer.
    #[expect(unsafe_code, reason = "no safe wrapper returns the current action")]
    let result = unsafe { libc::sigaction(signal, ptr::null(), &raw mut current) };
    if result == 0 {
        Ok(current.sa_sigaction == libc::SIG_IGN)
    } else {
        Err(io::Error::last_os_error())
    }
}
