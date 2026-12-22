//! Finds shell lines that lose time or an exit code in a way that `ow` avoids
//! ([ADR 0017](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0017-suggest-flags-patterns-not-durations.md)).
//!
//! A harness may refuse what is flagged here, so a rule must be right about what the line does. When
//! in doubt, nothing is flagged.

use outwait_core::job::validate_name;
use serde::Serialize;

use crate::shell::{self, Command, Item, Word};

/// What to do differently, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Suggestion {
    /// The rule: `wait_loop`, `sleep_then_check`, `filtered_command` or `filtered_wait`.
    pub(crate) code: &'static str,
    pub(crate) why: String,
    #[serde(rename = "use")]
    pub(crate) instead: String,
}

/// How deep `sh -c` may nest.
const MAX_DEPTH: usize = 4;

/// Shortest `sleep` before a check that counts as waiting for something, in seconds.
const MIN_SLEEP_S: f64 = 5.0;

/// Programs that pass on only part of their input, or whose exit code replaces the command's.
const FILTERS: [&str; 10] = [
    "tail", "head", "grep", "egrep", "fgrep", "rg", "sed", "awk", "tee", "less",
];

/// Suggestions for a shell line; none if it is fine or can't be read.
pub(crate) fn suggest(line: &str) -> Vec<Suggestion> {
    let mut found = Vec::new();
    if let Some(items) = shell::parse(line) {
        // With these the exit code isn't lost.
        let keeps_status = line.contains("pipefail") || line.to_lowercase().contains("pipestatus");
        check(&items, keeps_status, 0, &mut found);
    }
    let mut seen = Vec::new();
    found.retain(|suggestion: &Suggestion| {
        let new = !seen.contains(&suggestion.code);
        seen.push(suggestion.code);
        new
    });
    found
}

fn check(items: &[Item], keeps_status: bool, depth: usize, found: &mut Vec<Suggestion>) {
    if depth > MAX_DEPTH {
        return;
    }
    let mut loops: Vec<LoopFacts> = Vec::new();
    let mut slept = false;
    for item in items {
        match item {
            Item::LoopStart => {
                slept = false;
                loops.push(LoopFacts::default());
            }
            Item::LoopEnd => {
                slept = false;
                if let Some(facts) = loops.pop() {
                    found.extend(facts.suggestion());
                }
            }
            Item::Pipeline(pipeline) => {
                for facts in &mut loops {
                    facts.add(pipeline);
                }
                if loops.is_empty()
                    && slept
                    && let Some(check) = pipeline.first().and_then(local_check)
                {
                    found.push(sleep_then_check(check));
                }
                slept = sleeps(pipeline).is_some_and(|seconds| seconds >= MIN_SLEEP_S);
                if !keeps_status {
                    found.extend(filtered(pipeline));
                }
                for command in pipeline {
                    for nested in command.words.iter().flat_map(|word| &word.nested) {
                        check(nested, keeps_status, depth + 1, found);
                    }
                    if let Some(items) = inner_script(command) {
                        check(&items, keeps_status, depth + 1, found);
                    }
                }
            }
        }
    }
}

/// What a line looks at to see whether something is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Check {
    /// Whether a process runs.
    Process,
    /// `pgrep -f`, which also sees the shell that runs it.
    CommandLine,
    /// A file, usually output.
    File,
    /// `ow status` and the like.
    Job,
}

/// What a loop does.
#[derive(Debug, Default)]
struct LoopFacts {
    sleeps: bool,
    /// It goes through input, as in `while read`.
    reads: bool,
    check: Option<Check>,
}

impl LoopFacts {
    fn add(&mut self, pipeline: &[Command]) {
        self.sleeps |= sleeps(pipeline).is_some();
        let Some(first) = pipeline.first() else {
            return;
        };
        self.reads |= pipeline
            .iter()
            .any(|command| program(command).is_some_and(|(name, _)| name == "read"));
        self.see(local_check(first));
        // `[ -n "$(pgrep x)" ]`
        for nested in first.words.iter().flat_map(|word| &word.nested) {
            for item in nested {
                if let Item::Pipeline(pipeline) = item {
                    self.see(pipeline.first().and_then(local_check));
                }
            }
        }
    }

    fn see(&mut self, check: Option<Check>) {
        if self.check.is_none() || check == Some(Check::CommandLine) {
            self.check = check.or(self.check);
        }
    }

    fn suggestion(&self) -> Option<Suggestion> {
        if !self.sleeps || self.reads {
            return None;
        }
        let why = match self.check? {
            Check::CommandLine => {
                "This loop waits for a process with `pgrep -f`, which also matches the shell running \
                 the loop, so it may never end. It also can't tell you the exit code."
            }
            Check::Process => {
                "This loop polls for a process to end. It can't tell you the exit code, and it has no \
                 time limit of its own."
            }
            Check::File => {
                "This loop polls a file. It goes on forever if the command that writes the file fails \
                 first."
            }
            Check::Job => "This loop polls a job that `ow wait` can wait for.",
        };
        let instead = if self.check == Some(Check::Job) {
            "`ow wait ID --timeout 100s` returns when the job ends; add `--until REGEX` for a line of \
             output"
        } else {
            WAIT_FOR_JOB
        };
        Some(Suggestion {
            code: "wait_loop",
            why: why.to_owned(),
            instead: instead.to_owned(),
        })
    }
}

const WAIT_FOR_JOB: &str = "start the command with `ow run --name NAME -- COMMAND`, then \
     `ow wait NAME --timeout 100s` returns when it ends, with its exit code; add `--until REGEX` or \
     `--fail-on REGEX` for a line of output";

fn sleep_then_check(check: Check) -> Suggestion {
    let instead = if check == Check::Job {
        "`ow wait ID --timeout 100s` returns as soon as the job ends".to_owned()
    } else {
        WAIT_FOR_JOB.to_owned()
    };
    Suggestion {
        code: "sleep_then_check",
        why: "This sleeps for a fixed time and then looks whether something is done, which is either \
              too long or too short."
            .to_owned(),
        instead,
    }
}

/// How long a pipeline that is only a `sleep` takes, in seconds; 0 if that isn't a plain number.
fn sleeps(pipeline: &[Command]) -> Option<f64> {
    let [command] = pipeline else { return None };
    let (name, arguments) = program(command)?;
    if name != "sleep" {
        return None;
    }
    let text = arguments.first()?.text.as_str();
    let (number, unit) = match text.char_indices().last()? {
        (at, 's') => (&text[..at], 1.0),
        (at, 'm') => (&text[..at], 60.0),
        (at, 'h') => (&text[..at], 3600.0),
        _ => (text, 1.0),
    };
    Some(number.parse().unwrap_or(0.0) * unit)
}

/// Whether a command looks at a local process, file or job. Not for anything remote, which `ow`
/// can't wait for.
fn local_check(command: &Command) -> Option<Check> {
    let (name, arguments) = program(command)?;
    let has = |wanted: &str| arguments.iter().any(|word| word.text == wanted);
    let operands = arguments
        .iter()
        .filter(|word| !word.text.starts_with('-'))
        .count();
    match name {
        "pgrep"
            if arguments
                .iter()
                .any(|word| is_short_flag(&word.text, 'f') || word.text == "--full") =>
        {
            Some(Check::CommandLine)
        }
        "pgrep" | "pidof" | "ps" => Some(Check::Process),
        "kill" if has("-0") => Some(Check::Process),
        "tail" | "head" | "cat" if operands >= 1 => Some(Check::File),
        // The first operand is the pattern; without a file they read their input.
        "grep" | "egrep" | "fgrep" | "rg" if operands >= 2 => Some(Check::File),
        "test" | "[" | "[[" if ["-f", "-e", "-s"].into_iter().any(has) => Some(Check::File),
        "ow" | "outwait"
            if arguments
                .first()
                .is_some_and(|word| matches!(&*word.text, "status" | "ls" | "read")) =>
        {
            Some(Check::Job)
        }
        _ => None,
    }
}

/// Whether `text` is a group of short flags with `flag` in it, such as `-af`.
fn is_short_flag(text: &str, flag: char) -> bool {
    text.strip_prefix('-')
        .is_some_and(|flags| !flags.starts_with('-') && flags.contains(flag))
}

/// A build, a test run or `ow wait` whose output goes through a filter.
fn filtered(pipeline: &[Command]) -> Option<Suggestion> {
    let (first, rest) = pipeline.split_first()?;
    let filter = rest
        .iter()
        .filter_map(program)
        .map(|(name, _)| name)
        .find(|name| FILTERS.contains(name))?;
    let why = |what: &str| {
        format!(
            "The pipe into `{filter}` hides the exit code of {what}: the shell reports `{filter}`'s \
             instead, so a failure can look like success."
        )
    };
    let (name, arguments) = program(first)?;
    if matches!(name, "ow" | "outwait") {
        let waits = match arguments.first()?.text.as_str() {
            "wait" => true,
            "run" => arguments
                .iter()
                .take_while(|word| word.text != "--")
                .any(|word| {
                    ["--wait", "--until", "--fail-on", "--stall"]
                        .iter()
                        .any(|flag| word.text.split('=').next() == Some(flag))
                }),
            _ => false,
        };
        return waits.then(|| Suggestion {
            code: "filtered_wait",
            why: why("`ow`"),
            instead:
                "the same command without the pipe: `--tail N` limits the output, and `ow read ID \
                      --grep REGEX` searches it"
                    .to_owned(),
        });
    }
    if !is_build(name, arguments) {
        return None;
    }
    let task = task_name(name, arguments);
    Some(Suggestion {
        code: "filtered_command",
        why: why(&format!("`{name}`")),
        instead: format!(
            "`ow run --name {task} --wait --tail 40 --timeout 100s {}` keeps the exit code and all of \
             the output; `ow read {task} --grep REGEX` searches it, and if it is still running, \
             `ow wait {task}` goes on waiting",
            as_arguments(first)
        ),
    })
}

/// The command as arguments of `ow run`: variables set for it become `--env`.
fn as_arguments(command: &Command) -> String {
    let split = command
        .words
        .iter()
        .position(|word| !is_assignment(word))
        .unwrap_or(0);
    let (variables, words) = command.words.split_at(split);
    let mut text = String::new();
    for variable in variables {
        text.push_str("--env ");
        text.push_str(&variable.raw);
        text.push(' ');
    }
    text.push_str("--");
    for word in words {
        text.push(' ');
        text.push_str(&word.raw);
    }
    text
}

/// A short name for the job: `test` for `cargo test`, `make` for `make`.
fn task_name<'a>(name: &'a str, arguments: &'a [Word]) -> &'a str {
    arguments
        .iter()
        .map(|word| word.text.as_str())
        .find(|text| !matches!(*text, "run" | "exec" | "-m"))
        .filter(|text| {
            text.len() <= 20
                && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && validate_name(text).is_ok()
        })
        .unwrap_or(if validate_name(name).is_ok() {
            name
        } else {
            "build"
        })
}

/// Whether this builds or tests something: slow enough to matter, with an exit code that does.
fn is_build(name: &str, arguments: &[Word]) -> bool {
    let is_info = arguments.iter().any(|word| {
        matches!(
            word.text.as_str(),
            "--help" | "-h" | "--version" | "-V" | "--list" | "--dry-run" | "-n"
        )
    });
    if is_info {
        return false;
    }
    let mut operands = arguments
        .iter()
        .map(|word| word.text.as_str())
        .filter(|text| !text.starts_with(['-', '+']));
    let first = operands.next();
    let second = operands.next();
    let is = |wanted: &[&str]| first.is_some_and(|first| wanted.contains(&first));
    match name {
        "make" | "gmake" | "ninja" | "ctest" | "pytest" | "py.test" | "tox" | "nox" | "jest"
        | "vitest" | "tsc" | "rspec" | "gradle" | "gradlew" | "mvn" | "mvnw" | "xcodebuild"
        | "phpunit" => true,
        "cargo" => is(&[
            "build", "b", "test", "t", "check", "c", "clippy", "nextest", "bench", "doc", "install",
        ]),
        "just" => first.is_some(),
        "go" => is(&["build", "test", "vet", "install"]),
        "npm" | "pnpm" | "yarn" | "bun" => {
            is(&["test", "t", "ci", "install", "build", "lint"])
                || (is(&["run"]) && second.is_some())
        }
        "npx" | "bunx" => is(&["jest", "vitest", "tsc", "playwright", "eslint"]),
        "python" | "python3" => {
            let module = arguments
                .iter()
                .position(|word| word.text == "-m")
                .and_then(|at| arguments.get(at + 1));
            module.is_some_and(|module| {
                matches!(&*module.text, "pytest" | "unittest" | "tox" | "nox")
            })
        }
        "cmake" => arguments.iter().any(|word| word.text == "--build"),
        "docker" | "podman" => is(&["build"]) || (is(&["buildx"]) && second == Some("build")),
        "bazel" | "bazelisk" | "dotnet" | "swift" | "zig" | "mix" | "flutter" | "dart"
        | "meson" => is(&["build", "test", "compile", "analyze"]),
        _ => false,
    }
}

fn is_assignment(word: &Word) -> bool {
    word.raw.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

/// The program a command runs, without its directory, and its arguments. Looks through programs
/// that run another, such as `timeout 60 make`.
fn program(command: &Command) -> Option<(&str, &[Word])> {
    let mut words = command.words.as_slice();
    loop {
        while words.first().is_some_and(is_assignment) {
            words = &words[1..];
        }
        let (first, rest) = words.split_first()?;
        let name = first.text.rsplit('/').next()?;
        // How many operands come before the command.
        let operands = match name {
            "env" | "nohup" | "nice" | "command" | "exec" | "sudo" | "stdbuf" | "xvfb-run" => 0,
            "timeout" => 1,
            "uv" | "poetry" | "pipenv" if rest.first().is_some_and(|word| word.text == "run") => 1,
            "bundle" if rest.first().is_some_and(|word| word.text == "exec") => 1,
            _ => return Some((name, rest)),
        };
        // An option with a separate value, as in `nice -n 5 make`, would be taken for the command.
        // It then isn't recognized, which is the safe side.
        let mut rest = rest;
        while rest.first().is_some_and(|word| word.text.starts_with('-')) {
            rest = &rest[1..];
        }
        rest = rest.get(operands..)?;
        while rest.first().is_some_and(|word| word.text.starts_with('-')) {
            rest = &rest[1..];
        }
        words = rest;
    }
}

/// The script of `sh -c SCRIPT`, also as the command of `ow run`.
fn inner_script(command: &Command) -> Option<Vec<Item>> {
    let (mut name, mut arguments) = program(command)?;
    if matches!(name, "ow" | "outwait") && arguments.first()?.text == "run" {
        let at = arguments.iter().position(|word| word.text == "--")?;
        let (first, rest) = arguments[at + 1..].split_first()?;
        (name, arguments) = (first.text.rsplit('/').next()?, rest);
    }
    if !matches!(name, "sh" | "bash" | "zsh" | "dash") {
        return None;
    }
    let at = arguments
        .iter()
        .position(|word| is_short_flag(&word.text, 'c'))?;
    shell::parse(&arguments.get(at + 1)?.text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(line: &str) -> Vec<&'static str> {
        suggest(line).into_iter().map(|s| s.code).collect()
    }

    #[test]
    fn flags_loops_that_wait_for_something_local() {
        for line in [
            r#"until ! pgrep -f "cargo test -p game"; do sleep 15; done"#,
            "while pgrep -x cargo > /dev/null; do sleep 5; done; echo done",
            "while kill -0 $PID 2>/dev/null; do sleep 1; done",
            "while ps -p 123 >/dev/null; do sleep 1; done",
            "until grep -q 'test result' /tmp/test.log; do sleep 10; done; tail /tmp/test.log",
            "while [ ! -f /tmp/done ]; do sleep 2; done",
            r#"while [ -n "$(pgrep rustc)" ]; do sleep 2; done"#,
            "for i in $(seq 60); do pgrep make || break; sleep 5; done",
            "while true; do if grep -q ok out.txt; then break; fi; sleep 3; done",
            "bash -c 'until test -s out; do sleep 1; done'",
            "until ow status build --json | grep -q exited; do sleep 5; done",
        ] {
            assert_eq!(codes(line), ["wait_loop"], "{line}");
        }
        let why = &suggest("until ! pgrep -af x; do sleep 1; done")[0].why;
        assert!(why.contains("may never end"), "{why}");
    }

    #[test]
    fn flags_sleeping_before_a_look() {
        for line in [
            "sleep 60; tail -5 /tmp/build.log",
            "sleep 1m && grep -c ok /tmp/build.log",
            "sleep 30\ncat out.txt | head",
            "sleep 20; ow status build",
        ] {
            assert_eq!(codes(line), ["sleep_then_check"], "{line}");
        }
    }

    #[test]
    fn flags_builds_and_tests_behind_a_filter() {
        for line in [
            "cargo test 2>&1 | tail -20",
            "cd app && RUST_LOG=x timeout 600 cargo nextest run | grep FAIL | head",
            "make -j8 |& tee build.log",
            "out=$(npm run build 2>&1 | tail -5); echo \"$out\"",
            "uv run pytest -q | tail",
            "python3 -m pytest tests | tail",
            "./gradlew build | grep -v warn",
            "ow run --name t -- sh -c 'cargo test | tail'",
            "podman build . | tail -3",
        ] {
            assert_eq!(codes(line), ["filtered_command"], "{line}");
        }
        for line in [
            "ow wait build | tail -5",
            "ow run --until=x -- make | grep y",
        ] {
            assert_eq!(codes(line), ["filtered_wait"], "{line}");
        }
    }

    #[test]
    fn says_what_to_run_instead() {
        let suggestion = &suggest("RUST_LOG='a b' cargo test -p 'my app' 2>&1 | tail -20")[0];
        assert!(
            suggestion.instead.starts_with(
                "`ow run --name test --wait --tail 40 --timeout 100s --env RUST_LOG='a b' -- cargo \
                 test -p 'my app'` keeps"
            ),
            "{}",
            suggestion.instead
        );
        assert!(suggestion.why.contains("`tail`"), "{}", suggestion.why);
        assert!(
            suggest("./gradlew :app:test | tail")[0]
                .instead
                .contains("--name gradlew ")
        );
    }

    /// Refusing one of these would get in the way for nothing.
    #[test]
    fn leaves_everything_else_alone() {
        for line in [
            "",
            "cargo test",
            "cargo test > /tmp/log 2>&1",
            "cargo test && git status | head",
            "set -o pipefail; cargo test | tail",
            "cargo test | tail; echo ${PIPESTATUS[0]}",
            "cargo --version | head -1",
            "cargo test --help | grep -A3 nocapture",
            "cargo metadata | jq .packages | head",
            "make -n | head",
            "just --list | grep test",
            "npm run | grep test",
            "git log | head; grep 'cargo test | tail' README.md",
            "echo 'cargo test | tail'",
            "git commit -F - <<'EOF'\nuntil pgrep -f x; do sleep 1; done\nEOF",
            // Remote things aren't jobs that `ow` could wait for.
            "until curl -sf localhost:8080/health; do sleep 1; done",
            "until curl -s localhost:8080 | grep -q ok; do sleep 1; done",
            "while [ \"$(gh run view 5 --json status -q .status)\" != completed ]; do sleep 30; done",
            "while read -r f; do cat \"$f\"; sleep 1; done < list",
            "ls | while read f; do tail \"$f\"; sleep 1; done",
            "for f in *.log; do tail -1 $f; done",
            "sleep 2; cat out.txt",
            "sleep 30; curl localhost:8080",
            "sleep $N; cat out.txt",
            "tail -5 /tmp/build.log",
            "pgrep -f server",
            "ow wait build --json | jq .exit_code",
            "ow read build | grep x",
            "ow run --name t -- make | tail",
            "cargo test | tail 'unfinished",
        ] {
            assert_eq!(codes(line), Vec::<&str>::new(), "{line}");
        }
    }
}
