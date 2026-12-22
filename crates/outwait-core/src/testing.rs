//! Shared by the unit tests.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Held by a test while it has child processes.
///
/// A supervisor takes all children of its process for its job's, and reaps them. `cargo test` runs
/// tests as threads of one process, so without this they would take each other's.
pub(crate) fn own_children() -> MutexGuard<'static, ()> {
    static CHILDREN: Mutex<()> = Mutex::new(());
    // A test that failed while holding it doesn't matter to the others.
    CHILDREN.lock().unwrap_or_else(PoisonError::into_inner)
}
