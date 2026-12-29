//! The line with its refused parts replaced, for a harness that runs that in its place.
//!
//! Only if all of them can be replaced and the rest of the line then does the same.

use super::{as_arguments, is_assignment, program};
use crate::shell::{Command, Item, Span, Stderr, Word};

/// A part of the line and what takes its place.
#[derive(Debug, Clone)]
pub(super) struct Edit {
    span: Span,
    to: To,
}

#[derive(Debug, Clone)]
enum To {
    /// `ow wait` with these options.
    Wait(String),
    /// Another part of the line.
    Part(Span),
    /// A job whose output goes through the filters.
    Job {
        /// What follows the options of `ow run`.
        run: String,
        filters: Span,
        stderr: Stderr,
    },
}

impl Edit {
    /// Replaces a loop by `ow wait` with these options.
    pub(super) fn of_loop(items: &[Item], options: String) -> Option<Self> {
        let Some(Item::Loop(_, span)) = items.first() else {
            return None;
        };
        Some(Self {
            span: (*span)?,
            to: To::Wait(options),
        })
    }

    /// Takes the filters off a pipeline.
    pub(super) fn without_filters(pipeline: &[Command]) -> Option<Self> {
        let (first, last) = (pipeline.first()?.span?, pipeline.last()?.span?);
        Some(Self {
            span: (first.0, last.1),
            to: To::Part(first),
        })
    }

    /// Runs the first command of a pipeline as a job; `run` is what follows the options of `ow run`.
    /// `start` is where it starts, if that isn't its first word.
    pub(super) fn of_job(pipeline: &[Command], run: &str, start: Option<usize>) -> Option<Self> {
        let (first, filters) = pipeline.split_first()?;
        let last = filters.last()?.span?.1;
        // Only the shell knows these, and it expands `~` only where a variable is set.
        let of_shell = |word: &str| {
            matches!(
                word,
                "command" | "builtin" | "exec" | "eval" | "source" | "." | "noglob" | "nocorrect"
            )
        };
        let is_set = |word: &&Word| is_assignment(word);
        let split = first.words.iter().take_while(is_set).count();
        let (variables, words) = first.words.split_at(split);
        let is_plain = |word: &Word| {
            !word.raw.contains('~') && (word.expansions.is_empty() || is_one_argument(&word.raw))
        };
        if !variables.iter().all(is_plain)
            || words.first().is_some_and(|word| of_shell(&word.text))
            || first.discards
            || first.stderr == Stderr::Other
        {
            return None;
        }
        let mut run = run.to_owned();
        if first.stderr == Stderr::Joined {
            // Through one pipe, so that the lines stay in order. After the options for the variables.
            let options = as_arguments(&Command {
                words: variables.to_vec(),
                ..Command::default()
            });
            run.strip_prefix(&options)?;
            run.insert_str(options.len(), r#" sh -c 'exec "$@" 2>&1' sh"#);
        }
        Some(Self {
            span: (start.or(first.span.map(|span| span.0))?, last),
            to: To::Job {
                run,
                filters: (filters.first()?.span?.0, last),
                stderr: first.stderr,
            },
        })
    }

    /// The text to put in; `name` is the job's, and `limit` how long to wait.
    fn text(&self, line: &str, name: &str, limit: &str) -> Option<String> {
        let (run, filters, stderr) = match &self.to {
            To::Wait(options) => return Some(format!("ow wait --timeout {limit} {options}")),
            To::Part(span) => return Some(line.get(span.0..span.1)?.to_owned()),
            To::Job {
                run,
                filters,
                stderr,
            } => (run, line.get(filters.0..filters.1)?, stderr),
        };
        // What didn't go through the filters still doesn't.
        let (shown, stream) = match stderr {
            Stderr::Joined => ("", ""),
            Stderr::Null => ("", " --stream out"),
            _ => (
                r#"ow read "$__ow" --max-bytes 0 --stream err >&2; "#,
                " --stream out",
            ),
        };
        // By its id: another session may start a job with the same name. `||` keeps `set -e` from
        // ending the script before the output is shown.
        Some(format!(
            "{{ __ow=$(ow run --quiet --name {name} --io pipes {run}) && {{ __ow_rc=0; \
             ow wait \"$__ow\" --tail 0 --timeout {limit} >/dev/null || __ow_rc=$?; \
             {shown}ow read \"$__ow\" --max-bytes 0{stream} | {filters}; (exit $__ow_rc); }}; }}"
        ))
    }
}

/// Whether `NAME=value`, with a variable in it, is certain to be the same as an argument: the value
/// is all in double quotes, or has no quotes and is put in some.
fn is_one_argument(raw: &str) -> bool {
    let value = raw.split_once('=').map_or("", |(_, value)| value);
    let quoted = value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'));
    quoted.map_or_else(|| is_bare(raw), |value| !value.contains('"'))
}

/// Whether a word has no quotes, spaces or the like, so that it can be put in double quotes.
pub(super) fn is_bare(raw: &str) -> bool {
    !raw.contains(['"', '\'', '\\', '`', ' '])
}

/// Whether the exit code of a pipeline decides on something that `ow`'s would decide otherwise: it is
/// a condition, or `grep x || ...` runs something if there is no such line.
pub(super) fn exit_code_is_used(pipeline: &[Command], tested: bool, rest: &[Item]) -> bool {
    let greps = pipeline
        .last()
        .and_then(program)
        .is_some_and(|(name, _)| name.ends_with("grep") || name == "rg");
    tested
        || pipeline.first().is_some_and(|command| command.negated)
        || (greps && rest.first() == Some(&Item::Or))
}

/// The line after all `edits`, each with the name of its job.
pub(super) fn apply(line: &str, mut edits: Vec<(Edit, String)>, limit: &str) -> Option<String> {
    edits.sort_by_key(|(edit, _)| edit.span);
    let mut text = String::new();
    let mut at = 0;
    for (edit, name) in &edits {
        // Fails if one is inside another.
        text.push_str(line.get(at..edit.span.0)?);
        text.push_str(&edit.text(line, name, limit)?);
        at = edit.span.1;
    }
    text.push_str(line.get(at..)?);
    Some(text)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::{Mode, Suggestion};

    fn suggest_line(line: &str) -> (Vec<Suggestion>, Option<String>) {
        super::super::suggest_line(line, Mode::Foreground(Some(Duration::from_secs(100))))
    }

    fn job(options: &str, filters: &str) -> String {
        let options = options.replace("SH", r#"sh -c 'exec "$@" 2>&1' sh"#);
        format!(
            "{{ __ow=$(ow run --quiet --name {options}) && {{ __ow_rc=0; ow wait \"$__ow\" --tail 0 \
             --timeout 100s >/dev/null || __ow_rc=$?; ow read \"$__ow\" --max-bytes 0 | {filters}; \
             (exit $__ow_rc); }}; }}"
        )
    }

    #[test]
    fn replaces_what_is_refused() {
        let test = job("test --io pipes -- SH cargo test", "tail -20");
        for (line, expected) in [
            ("cargo test 2>&1 | tail -20", test.clone()),
            ("cargo test |& tail -20", test.clone()),
            (
                "cd x && cargo test 2>&1 | tail -20 && git status",
                format!("cd x && {test} && git status"),
            ),
            (
                "for i in 1 2; do cargo test 2>&1 | tail -20; done",
                format!("for i in 1 2; do {test}; done"),
            ),
            (
                "echo é; out=\"$(cargo test 2>&1 | tail -20)\"; echo $out",
                format!("echo é; out=\"$({test})\"; echo $out"),
            ),
            (
                "A=$x B=\"$y z\" ./bench.sh 2>&1 | grep -E 'a|b' |\n  sort > \"$d/x\" # end",
                format!(
                    "{} # end",
                    job(
                        "bench --io pipes --env \"A=$x\" --env B=\"$y z\" -- SH ./bench.sh",
                        "grep -E 'a|b' |\n  sort > \"$d/x\""
                    )
                ),
            ),
            (
                "(cd app && make) 2>&1 | tail; pytest 2>&1 | tail -3",
                format!(
                    "{}; {}",
                    job("make --io pipes -- SH bash -c 'cd app && make'", "tail"),
                    job("pytest --io pipes -- SH pytest", "tail -3")
                ),
            ),
            (
                "make 2>&1 | tail; make 2>&1 | head -3",
                format!(
                    "{}; {}",
                    job("make --io pipes -- SH make", "tail"),
                    job("make --io pipes -- SH make", "head -3")
                ),
            ),
            (
                "until grep -q ok x.log; do sleep 5; done; tail x.log",
                "ow wait --timeout 100s --file x.log --until 'ok'; tail x.log".to_owned(),
            ),
            (
                "cd x; ow wait build --timeout 9s 2>&1 | tail -5; date",
                "cd x; ow wait build --timeout 9s 2>&1; date".to_owned(),
            ),
        ] {
            assert_eq!(suggest_line(line).1.as_deref(), Some(&*expected), "{line}");
        }
    }

    #[test]
    fn keeps_stderr_out_of_the_filters() {
        let line = |line| suggest_line(line).1.expect("a line");
        let null = line("make 2>/dev/null | tail");
        assert!(null.contains("--max-bytes 0 --stream out | tail"), "{null}");
        assert!(!null.contains("--stream err"), "{null}");
        let own = line("make | tail");
        assert!(own.contains("--stream err >&2; ow read"), "{own}");
        assert!(own.contains("--max-bytes 0 --stream out | tail"), "{own}");
    }

    #[test]
    fn has_no_line_unless_it_is_certain() {
        for line in [
            // Nothing to replace.
            "ls",
            "sleep 60; tail x.log",
            "while pgrep rustc; do sleep 5; done",
            // The filter's exit code decides.
            "if make | grep error; then echo bad; fi",
            "while make | grep error; do sleep 1; done",
            "! make | grep error",
            "make | grep error || echo none",
            // Not in the line as it is.
            "bash -c 'cargo test | tail'",
            "echo `cargo test | tail`",
            // No job of its own to wait for.
            "until ow status x | grep exited; do sleep 5; done",
            // Only some of it can be replaced.
            "make | tail; bash -c 'cargo test | tail'",
            "make 2>&1 >/dev/null | tail",
            "X=~/a make | tail",
            "X=a'b'$c make | tail",
            "command make | tail",
        ] {
            assert_eq!(suggest_line(line).1, None, "{line}");
        }
    }
}
