//! Waiting for the command together with what it used, which `std` doesn't offer.

use std::io;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

use crate::job::Resources;

/// Waits for child process `pid`, and returns what it and the processes it waited for used. Its
/// `peak_rss_bytes` is only that of the largest single process.
///
/// The process is gone after this, so its [`std::process::Child`] must not be waited for as well.
pub(crate) fn wait(pid: u32) -> io::Result<(ExitStatus, Resources)> {
    let pid = libc::pid_t::try_from(pid).map_err(io::Error::other)?;
    loop {
        let mut status = 0;
        // SAFETY: `rusage` is a plain C struct of integers, for which all zeros is a valid value.
        #[expect(unsafe_code, reason = "no safe wrapper returns the resource usage")]
        let mut used: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: both pointers are to live, writable values of the types that `wait4` fills in, and
        // it doesn't keep them.
        #[expect(unsafe_code, reason = "no safe wrapper returns the resource usage")]
        let result = unsafe { libc::wait4(pid, &raw mut status, 0, &raw mut used) };
        if result == pid {
            return Ok((ExitStatus::from_raw(status), usage(&used)));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

fn usage(used: &libc::rusage) -> Resources {
    // Bytes on macOS, KiB elsewhere.
    let unit = if cfg!(target_vendor = "apple") {
        1
    } else {
        1024
    };
    Resources {
        peak_rss_bytes: u64::try_from(used.ru_maxrss).unwrap_or(0) * unit,
        user_ms: millis(&used.ru_utime),
        system_ms: millis(&used.ru_stime),
    }
}

fn millis(time: &libc::timeval) -> u64 {
    let seconds = u64::try_from(time.tv_sec).unwrap_or(0);
    let micros = u64::try_from(time.tv_usec).unwrap_or(0);
    seconds * 1000 + micros / 1000
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    #[expect(clippy::zombie_processes, reason = "`wait` waits for it")]
    fn returns_the_status_and_the_usage() {
        let _children = crate::testing::own_children();
        let child = Command::new(outwait_testbin::path())
            .args(["alloc:32", "exit:7"])
            .spawn()
            .unwrap();
        let (status, usage) = wait(child.id()).unwrap();
        assert_eq!(status.code(), Some(7));
        let mib = usage.peak_rss_bytes >> 20;
        assert!((32..64).contains(&mib), "{usage:?}");
        // It is gone.
        assert!(wait(child.id()).is_err());
    }
}
