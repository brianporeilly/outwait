//! A last word when a process is interrupted.

use std::io;
use std::thread;

use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use signal_hook::low_level::emulate_default_handler;

use crate::sys::signals::is_ignored;

/// Calls `last` if `SIGINT` (Ctrl-C) or `SIGTERM` arrives, from another thread. The
/// process then ends by that signal, as it would have without this. A signal that it ignores stays
/// ignored.
///
/// # Errors
///
/// If the handlers can't be installed.
pub fn before_exit(last: impl FnOnce() + Send + 'static) -> io::Result<()> {
    let mut watched = Vec::new();
    for signal in [SIGINT, SIGTERM] {
        if !is_ignored(signal)? {
            watched.push(signal);
        }
    }
    let mut signals = Signals::new(watched)?;
    thread::Builder::new().spawn(move || {
        if let Some(signal) = signals.forever().next() {
            last();
            // Ends the process, so there is nobody to tell if that fails.
            let _ = emulate_default_handler(signal);
        }
    })?;
    Ok(())
}
