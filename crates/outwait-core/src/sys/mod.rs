//! Platform-specific code: the only place `unsafe` is allowed ([conventions]).
//!
//! [conventions]: https://github.com/brianporeilly/outwait/blob/main/docs/reference/conventions/rust.md

pub(crate) mod follow;
pub(crate) mod pty;
pub(crate) mod signals;
pub(crate) mod wait;
