//! Finding the lines that look like errors in the output of a command that failed.
//!
//! One general pattern for all tools. It only chooses what to show first, so a wrong guess costs a
//! few lines.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::log::{LogError, Stream};
use crate::normalize::{Options, normalize};
use crate::view::{Line, Step, Streams, walk};

/// Lines to include after each match, such as a compiler's place in the source. One line before it
/// is included too: some tools print the message above the word `FAIL`.
const AFTER: usize = 3;

/// How many matches that differ only in their numbers to include.
const SAME: u32 = 3;

static ERROR: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?ix)
        \b( errors? | failed | failures? | failing | fatal | panic(ked)? | exception | traceback
          | assert\w* | denied | refused | not\ found | undefined | unresolved | cannot | unable\ to
          | segmentation\ fault | aborted | killed )\b
        | (?-i:[A-Z]\w*(Error|Exception))\b
        | ^\s*(---\ )?fail\b | [✖✗✕×] | ^\s*❯\ \S+:\d+ | not\ ok | (?-i:^E\s)",
    )
});

/// Lines about what went well, or that only warn: `0 failed`, `test parse_error ... ok`.
static FINE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?ix)
        \b(0|no)\ (errors?|failed|failures?|failing)\b | \b(errors?|failed|failures?)[:=]\s*0\b
        | \b(ok|passed|pass)(\ ?\([\d.]+\ ?m?s\))?\s*(\[[\ \d]+%\])?$
        | ^\s*(✓|✔|√|ok\b|pass\b|---\ pass|===\ run) | =\ [\d.]+\ s\ =\ \.$ | \bwarning\b",
    )
});

#[expect(clippy::expect_used, reason = "constant patterns, used by the tests")]
fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

/// How many lines of stderr to include if no line looks like an error.
const STDERR: usize = 10;

/// What [`find`] returns.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Errors {
    /// Lines that look like errors and the lines around them from the same stream, oldest first.
    pub lines: Vec<ErrorLine>,
    /// More lines look like errors.
    pub truncated: bool,
    /// No line looks like an error; `lines` has the last ones of stderr instead.
    pub only_stderr: bool,
}

/// A line that [`find`] returns.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ErrorLine {
    /// The line.
    pub line: Line,
    /// It looks like an error, rather than being context.
    pub matched: bool,
    /// It doesn't follow the line before it: some were left out.
    pub after_gap: bool,
    blank: bool,
    /// Its position among the lines of its stream.
    number: u64,
}

/// Finds the first lines that look like errors, up to `limit` lines with those around them, among
/// the first `below` lines of the log in `log_dir`. If none in the whole log does, returns the last
/// lines of stderr among them.
///
/// The first ones, because later errors often follow from them.
///
/// # Errors
///
/// Errors from [`LogReader::read`](crate::log::LogReader::read).
pub fn find(log_dir: &Path, below: u64, limit: usize) -> Result<Errors, LogError> {
    if limit == 0 || below == 0 {
        return Ok(Errors::default());
    }
    let mut finder = Finder {
        limit,
        ..Finder::default()
    };
    let mut number = 0;
    walk(log_dir, 0, Streams::Both, |line, _| {
        number += 1;
        if number <= below {
            return finder.push(line);
        }
        // Later lines only matter for whether stderr is needed.
        if !finder.lines.is_empty() || finder.stderr.is_empty() {
            return Step::Stop;
        }
        let text = plain(&line);
        if ERROR.is_match(&text) && !FINE.is_match(&text) {
            finder.stderr.clear();
        }
        Step::Continue
    })?;
    while finder.lines.last().is_some_and(|line| line.blank) {
        finder.lines.pop();
    }
    let only_stderr = finder.lines.is_empty() && !finder.stderr.is_empty();
    Ok(Errors {
        lines: if only_stderr {
            finder.stderr.into()
        } else {
            finder.lines
        },
        truncated: finder.truncated,
        only_stderr,
    })
}

/// A line as shown without color, uncut.
fn plain(line: &Line) -> String {
    let options = Options {
        color: false,
        max_chars: 0,
    };
    normalize(&line.text, &options)
}

#[derive(Default)]
struct Finder {
    limit: usize,
    lines: Vec<ErrorLine>,
    /// How often each match was there, without its numbers.
    seen: HashMap<String, u32>,
    /// Stdout, or all output of a terminal, and stderr.
    around: [Around; 2],
    /// The last lines of stderr, while no line looks like an error.
    stderr: VecDeque<ErrorLine>,
    truncated: bool,
}

/// Where the search is in one stream.
#[derive(Default)]
struct Around {
    /// The line before, if it can be included.
    before: Option<ErrorLine>,
    /// How many more lines to include.
    after_left: usize,
    number: u64,
}

impl Finder {
    fn push(&mut self, line: Line) -> Step {
        let text = plain(&line);
        let fine = FINE.is_match(&text);
        let is_error = !fine && ERROR.is_match(&text);
        let matched = is_error && !self.is_repeated(&text);
        self.truncated |= is_error && !matched;
        let is_stderr = line.stream == Stream::Stderr;
        let around = &mut self.around[usize::from(is_stderr)];
        around.number += 1;
        let line = ErrorLine {
            line,
            matched,
            after_gap: false,
            blank: text.trim().is_empty(),
            number: around.number,
        };
        let before = around.before.take();
        if matched {
            let left = self.limit - self.lines.len();
            if left == 0 {
                self.truncated = true;
                return Step::Stop;
            }
            // The match itself goes first.
            let before = before.filter(|_| left > 1);
            around.after_left = AFTER;
            self.stderr.clear();
            for line in before.into_iter().chain([line]) {
                self.keep(line);
            }
        } else if fine {
            around.after_left = 0;
        } else if around.after_left > 0 && self.lines.len() < self.limit {
            around.after_left -= 1;
            self.keep(line);
        } else if !line.blank {
            if is_stderr && self.lines.is_empty() {
                self.stderr.push_back(line.clone());
                if self.stderr.len() > STDERR.min(self.limit) {
                    self.stderr.pop_front();
                }
            }
            around.before = Some(line);
        }
        Step::Continue
    }

    fn keep(&mut self, mut line: ErrorLine) {
        line.after_gap = self.lines.last().is_some_and(|last| {
            last.line.stream != line.line.stream || last.number + 1 != line.number
        });
        self.lines.push(line);
    }

    /// Whether there were enough lines like this one, which is then counted.
    fn is_repeated(&mut self, text: &str) -> bool {
        let mut key = String::with_capacity(text.len());
        for c in text.chars() {
            if !c.is_ascii_digit() {
                key.push(c);
            } else if !key.ends_with('0') {
                key.push('0');
            }
        }
        let seen = self.seen.entry(key).or_default();
        *seen = seen.saturating_add(1);
        *seen > SAME
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    use super::*;
    use crate::log::{LogWriter, WriterOptions};

    /// The lines found in this output, and whether there were more.
    fn found(output: &str, limit: usize) -> (Vec<String>, bool) {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = LogWriter::create(dir.path(), WriterOptions::default()).unwrap();
        writer.append(Stream::Stdout, 0, output.as_bytes()).unwrap();
        let errors = find(dir.path(), u64::MAX, limit).unwrap();
        (texts(&errors), errors.truncated)
    }

    fn texts(errors: &Errors) -> Vec<String> {
        let text = |line: &ErrorLine| String::from_utf8_lossy(&line.line.text).into_owned();
        errors.lines.iter().map(text).collect()
    }

    /// Finds in output of both streams, the last `tail` lines of which are shown anyway.
    fn found_in(output: &[(Stream, &str)], tail: usize) -> Errors {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = LogWriter::create(dir.path(), WriterOptions::default()).unwrap();
        for (stream, text) in output {
            writer.append(*stream, 0, text.as_bytes()).unwrap();
        }
        let below = u64::try_from(output.len() - tail).unwrap();
        find(dir.path(), below, 30).unwrap()
    }

    #[test]
    fn takes_context_from_the_same_stream() {
        let errors = found_in(
            &[
                (Stream::Stderr, "==1==\n"),
                (Stream::Stdout, "frame 1\n"),
                (Stream::Stderr, "ERROR: overflow\n"),
                (Stream::Stdout, "frame 2\n"),
                (Stream::Stdout, "frame 3\n"),
                (Stream::Stderr, "  in main a.c:3\n"),
            ],
            0,
        );
        assert_eq!(
            texts(&errors),
            ["==1==", "ERROR: overflow", "  in main a.c:3"]
        );
        assert!(errors.lines.iter().all(|line| !line.after_gap));
    }

    #[test]
    fn falls_back_to_stderr() {
        let mut output = vec![
            (Stream::Stderr, "x.bin: bad magic number\n"),
            (Stream::Stdout, "step 1\n"),
            (Stream::Stdout, "step 2\n"),
        ];
        let errors = found_in(&output, 1);
        assert_eq!(texts(&errors), ["x.bin: bad magic number"]);
        assert!(errors.only_stderr);
        // Not if the lines that are shown anyway have an error.
        output.push((Stream::Stdout, "error: no input\n"));
        assert_eq!(found_in(&output, 2), Errors::default());
        // Nor what is shown anyway.
        assert_eq!(found_in(&output[..1], 1), Errors::default());
    }

    #[test]
    fn knows_error_lines() {
        for line in [
            "error[E0308]: mismatched types",
            "a.c:2:25: error: 'x' undeclared (first use in this function)",
            "thread 'a' (12) panicked at src/lib.rs:65:24:",
            "--- FAIL: TestTax (0.00s)",
            "        FAIL [   0.004s] shop tests::adds_tax",
            "json.decoder.JSONDecodeError: Expecting property name",
            "Exception in thread \"main\" java.lang.NullPointerException",
            "E       assert 100 == 107",
            "test_a.py::test_tax FAILED                         [ 50%]",
            "not ok 3 - adds tax",
            " × a.test.mjs > adds tax 7ms",
            "\x1b[31mERROR\x1b[0m cannot connect to db",
            "OSError: [Errno 98] Address already in use",
            "Permission denied: /etc/shop.conf",
            "ci.sh: line 3: missing_tool: command not found",
            "1 passed, 2 failed",
        ] {
            assert_eq!(found(line, 9).0.len(), 1, "{line}");
        }
    }

    #[test]
    fn knows_lines_about_success() {
        for line in [
            "test error::is_reported ... ok",
            "test_a.py::test_error_path[1] PASSED                [ 50%]",
            "    ✓ handles error case 3 (2 ms)",
            "✔ handles errors (0.1ms)",
            "ok 3 - reports an error",
            "=== RUN   TestError/not found",
            "--- PASS: TestError (0.00s) error",
            "test result: ok. 60 passed; 0 failed; 0 ignored",
            "INFO request id=1 status=200 errors=0",
            "Found 0 errors",
            "warning: unused variable: `error`",
            "Compiling thiserror v2.0.0",
            "Everything is fine",
        ] {
            assert_eq!(found(line, 9).0, [""; 0], "{line}");
        }
    }

    #[test]
    fn includes_the_lines_around() {
        let output = "one\ntwo\nerror: x\n --> a.rs:3\n  |\n3 | y\nfour\nfive\n";
        assert_eq!(
            found(output, 9).0,
            ["two", "error: x", " --> a.rs:3", "  |", "3 | y"]
        );
        // Neither lines about success nor blank ones at the end.
        let output = "test a ... ok\nerror: x\n\ntest b ... ok\nz\n";
        assert_eq!(found(output, 9).0, ["error: x"]);
    }

    #[test]
    fn keeps_the_first_within_the_limit() {
        let output = "error: a\nok\nerror: b\nok\nerror: c\nok\nerror: d\nok\n";
        assert_eq!(
            found(output, 2),
            (vec!["error: a".into(), "error: b".into()], true)
        );
        assert!(!found(output, 4).1);
        assert_eq!(found("a\nerror: b\n", 1).0, ["error: b"]);
        assert_eq!(found(output, 0), (vec![], false));
    }

    /// Or one message in a loop would hide all others.
    #[test]
    fn leaves_out_repeated_lines() {
        let mut output = String::new();
        for i in 0..100 {
            writeln!(output, "{i}: checked the error path\nok").unwrap();
        }
        output.push_str("fatal: no config\n");
        let (lines, truncated) = found(&output, 9);
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert_eq!(lines[3], "fatal: no config");
        assert!(truncated);
    }
}
