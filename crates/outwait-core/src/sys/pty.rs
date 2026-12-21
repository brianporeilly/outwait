//! Pseudo-terminals for the command's standard streams
//! ([ADR 0014](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0014-stdout-is-a-terminal-by-default.md)).

use std::fs::File;
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::process::Command;

use rustix::fs::{Mode, OFlags};
use rustix::io::{Errno, FdFlags};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{OptionalActions, OutputModes, Winsize, tcgetattr, tcsetattr, tcsetwinsize};

/// Terminal width. Wider than the usual 80, so tools that wrap their output break fewer lines.
pub(crate) const COLUMNS: u16 = 120;
/// Terminal height.
pub(crate) const ROWS: u16 = 40;

/// A new pseudo-terminal. Both ends are closed on exec.
#[derive(Debug)]
pub(crate) struct Pty {
    /// The supervisor's end: reads what the command writes.
    pub(crate) master: Reader,
    /// The command's end.
    pub(crate) slave: OwnedFd,
}

/// Opens a pseudo-terminal that passes output through unchanged (no `\n` to `\r\n`). It doesn't
/// become the caller's controlling terminal.
pub(crate) fn open() -> io::Result<Pty> {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    rustix::io::fcntl_setfd(&master, FdFlags::CLOEXEC)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let slave = rustix::fs::open(
        ptsname(&master, Vec::new())?,
        OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let mut modes = tcgetattr(&slave)?;
    modes.output_modes.remove(OutputModes::OPOST);
    tcsetattr(&slave, OptionalActions::Now, &modes)?;
    tcsetwinsize(
        &slave,
        Winsize {
            ws_row: ROWS,
            ws_col: COLUMNS,
            ws_xpixel: 0,
            ws_ypixel: 0,
        },
    )?;
    Ok(Pty {
        master: Reader(File::from(master)),
        slave,
    })
}

/// The supervisor's end of a pseudo-terminal, which reads to end of file like a pipe.
#[derive(Debug)]
pub(crate) struct Reader(File);

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buf) {
            // How Linux says that the other end is closed everywhere.
            Err(error) if error.raw_os_error() == Some(Errno::IO.raw_os_error()) => Ok(0),
            result => result,
        }
    }
}

/// Makes `command` start a new session (so also a new process group) whose controlling
/// terminal is its stdin, which must be a terminal.
#[expect(
    unsafe_code,
    reason = "pre_exec is the only way to run code in the child"
)]
pub(crate) fn control_terminal(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: the closure runs between fork and exec, so it must be async-signal-safe: it makes
    // two system calls and doesn't allocate, lock or panic. The standard library has already
    // put the command's stdin on descriptor 0 by then.
    unsafe {
        command.pre_exec(|| {
            rustix::process::setsid()?;
            rustix::process::ioctl_tiocsctty(rustix::stdio::stdin())?;
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn passes_bytes_through_and_ends_when_closed() {
        let Pty { mut master, slave } = open().unwrap();
        let writer = std::thread::spawn(move || {
            let mut slave = File::from(slave);
            slave.write_all(b"a\nb\r\n\x1b[1m\x00\xff").unwrap();
        });
        let mut seen = Vec::new();
        master.read_to_end(&mut seen).unwrap();
        writer.join().unwrap();
        assert_eq!(seen, b"a\nb\r\n\x1b[1m\x00\xff");
    }
}
