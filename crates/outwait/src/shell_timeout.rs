//! How long the agent harness lets a shell line run. A wait has to end before that, or the agent
//! never sees its report.

use std::env;
use std::time::Duration;

use crate::Failure;
use crate::cmd::wait::{Timeout, parse_timeout};

/// Says how long the harness lets a shell line run.
const VARIABLE: &str = "OUTWAIT_SHELL_TIMEOUT";

/// The limit in the environment, if there is one.
pub(crate) fn from_env() -> Result<Option<Timeout>, Failure> {
    match env::var(VARIABLE) {
        Ok(text) if !text.is_empty() => parse_timeout(&text)
            .map(Some)
            .map_err(|error| Failure::invalid_arguments(format!("{VARIABLE}: {error}"))),
        _ => Ok(None),
    }
}

/// How long a wait can last in a shell with this limit (`None`: no limit): 20 seconds less, or a
/// sixth less if that is shorter.
pub(crate) fn longest_wait(limit: Timeout) -> Option<Duration> {
    match limit {
        Timeout::After(limit) => {
            let wait = limit.saturating_sub((limit / 6).min(Duration::from_secs(20)));
            Some(Duration::from_secs(wait.as_secs().max(1)))
        }
        Timeout::Never => None,
    }
}
