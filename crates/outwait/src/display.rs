//! How lines of output are shown: normalization, color and timestamps.

use std::io::IsTerminal;

use clap::ValueEnum;
use outwait_core::normalize::{self, Options};
use outwait_core::view::Line;

/// Lines longer than this many characters are cut in the normalized view, unless
/// `--max-line` says otherwise.
pub(crate) const MAX_LINE_CHARS: usize = 2000;

/// `--color`: when to keep colors and styles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum ColorChoice {
    /// When stdout is a terminal, unless `NO_COLOR` is set (or `CLICOLOR_FORCE` forces it).
    Auto,
    /// Keep them.
    Always,
    /// Remove them.
    Never,
}

impl ColorChoice {
    /// Whether to keep colors. JSON never has them.
    pub(crate) fn resolve(self, json: bool) -> bool {
        if json {
            return false;
        }
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::Auto => {
                let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
                if set("NO_COLOR") {
                    false
                } else if set("CLICOLOR_FORCE")
                    && std::env::var_os("CLICOLOR_FORCE") != Some("0".into())
                {
                    true
                } else {
                    std::io::stdout().is_terminal()
                }
            }
        }
    }
}

/// Normalization settings for one command.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Render {
    /// Show the bytes as recorded (only invalid UTF-8 is replaced).
    pub(crate) raw: bool,
    pub(crate) options: Options,
}

impl Render {
    /// The JSON form: normalized, no color, lines cut at the default length.
    pub(crate) const JSON: Self = Self {
        raw: false,
        options: Options {
            color: false,
            max_chars: MAX_LINE_CHARS,
        },
    };

    pub(crate) fn new(raw: bool, color: bool, max_chars: usize) -> Self {
        Self {
            raw,
            options: Options { color, max_chars },
        }
    }

    pub(crate) fn text(&self, line: &Line) -> String {
        normalize::display(&line.text, self.raw, &self.options)
    }
}

/// `--ts`: a timestamp before each line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum TsChoice {
    /// No timestamps.
    None,
    /// Time since the job started: `[02:13.4]`.
    Elapsed,
    /// Time since the previous line shown: `[+0.840s]`.
    Delta,
    /// Wall-clock time in UTC: `[2026-12-21T14:03:22.120Z]`.
    Abs,
}

/// Writes timestamp prefixes.
#[derive(Debug)]
pub(crate) struct Stamper {
    choice: TsChoice,
    /// When the job started, in milliseconds since the Unix epoch.
    start_unix_ms: u64,
    previous_ns: Option<u64>,
}

impl Stamper {
    pub(crate) fn new(choice: TsChoice, start_unix_ms: u64) -> Self {
        Self {
            choice,
            start_unix_ms,
            previous_ns: None,
        }
    }

    /// The prefix for a line recorded `ts_ns` after the job started, with a trailing space.
    pub(crate) fn prefix(&mut self, ts_ns: u64) -> String {
        let previous = self.previous_ns.replace(ts_ns);
        match self.choice {
            TsChoice::None => String::new(),
            TsChoice::Elapsed => format!("[{}] ", elapsed(ts_ns)),
            TsChoice::Delta => {
                let delta = ts_ns.saturating_sub(previous.unwrap_or(ts_ns));
                format!(
                    "[+{}.{:03}s] ",
                    delta / 1_000_000_000,
                    delta / 1_000_000 % 1000
                )
            }
            TsChoice::Abs => format!("[{}] ", utc(self.start_unix_ms + ts_ns / 1_000_000)),
        }
    }
}

/// `MM:SS.s`, or `H:MM:SS.s` from an hour on.
fn elapsed(ns: u64) -> String {
    let tenths = ns / 100_000_000;
    let (secs, tenth) = (tenths / 10, tenths % 10);
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{tenth}")
    } else {
        format!("{m:02}:{s:02}.{tenth}")
    }
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ` for milliseconds since the Unix epoch.
fn utc(unix_ms: u64) -> String {
    let (days, ms_of_day) = (unix_ms / 86_400_000, unix_ms % 86_400_000);
    let (year, month, day) = civil_from_days(days);
    let secs = ms_of_day / 1000;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60,
        ms_of_day % 1000
    )
}

/// The proleptic Gregorian date of a day count since 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_format() {
        assert_eq!(elapsed(0), "00:00.0");
        assert_eq!(elapsed(133_450_000_000), "02:13.4");
        assert_eq!(elapsed(3_723_000_000_000), "1:02:03.0");
    }

    #[test]
    fn utc_format() {
        assert_eq!(utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(utc(951_782_400_000), "2000-02-29T00:00:00.000Z");
        assert_eq!(utc(1_798_207_402_120), "2026-12-25T14:03:22.120Z");
    }

    #[test]
    fn stamps() {
        let mut stamper = Stamper::new(TsChoice::Delta, 0);
        assert_eq!(stamper.prefix(1_000_000_000), "[+0.000s] ");
        assert_eq!(stamper.prefix(1_840_000_000), "[+0.840s] ");
        let mut stamper = Stamper::new(TsChoice::Abs, 1_000);
        assert_eq!(stamper.prefix(500_000_000), "[1970-01-01T00:00:01.500Z] ");
        let mut stamper = Stamper::new(TsChoice::None, 0);
        assert_eq!(stamper.prefix(5), "");
    }
}
