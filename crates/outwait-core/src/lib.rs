//! The internals of outwait. **Not for other programs:** this Rust API may change in any release, also in patch
//! releases. They can run `ow` with `--json` instead.
//!
//! This crate holds everything that isn't command-line parsing: the [job directory](job), the
//! framed output [log], the per-job [supervisor], the [normalized](normalize) view of output, and
//! [waiting](wait) on conditions. See
//! the [design](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/design.md).
//!
//! The library never prints. It writes to the writers it is given, so the binaries decide what
//! goes to stdout and stderr.
#![warn(missing_docs)]
#![warn(clippy::print_stdout, clippy::print_stderr)]

/// Version of the JSON output schema, emitted as `"v"` in every JSON object.
///
/// Adding fields is compatible. Removing a field or changing its meaning bumps this number.
///
/// ```
/// assert_eq!(outwait_core::SCHEMA_VERSION, 1);
/// ```
pub const SCHEMA_VERSION: u32 = 1;

pub mod errors;
pub mod interrupt;
pub mod job;
pub mod log;
pub mod normalize;
pub mod outside;
pub mod search;
pub mod supervisor;
mod sys;
#[cfg(test)]
mod testing;
mod usage;
pub mod view;
pub mod wait;
