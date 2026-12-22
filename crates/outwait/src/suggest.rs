//! Finds shell lines that lose time or an exit code in a way that `ow` avoids
//! ([ADR 0017](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0017-suggest-flags-patterns-not-durations.md)).
//!
//! A harness may refuse what is flagged here, so a rule must be right about what the line does. When
//! in doubt, nothing is flagged.

use clap::CommandFactory;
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

/// Programs that only show their input, or part of it. Not `tee`, which writes files.
const FILTERS: [&str; 9] = [
    "tail", "head", "grep", "egrep", "fgrep", "rg", "sed", "awk", "less",
];

/// Commands in a loop that neither change nor start anything.
const PASSIVE: [&str; 15] = [
    "sleep", "echo", "printf", "date", "true", ":", "test", "[", "[[", "break", "exit", "return",
    "continue", "ls", "wc",
];

/// Suggestions for a shell line; none if it is fine or can't be read.
pub(crate) fn suggest(line: &str) -> Vec<Suggestion> {
    let mut found = Vec::new();
    if let Some(items) = shell::parse(line) {
        check(&items, false, 0, &mut found);
    }
    let mut seen = Vec::new();
    found.retain(|suggestion: &Suggestion| {
        let new = !seen.contains(&suggestion.code);
        seen.push(suggestion.code);
        new
    });
    found
}

/// Adds what it finds in a script to `found`. `pipefail` says whether that option is on, so that a
/// pipe doesn't hide a failure.
fn check(items: &[Item], mut pipefail: bool, depth: usize, found: &mut Vec<Suggestion>) {
    if depth > MAX_DEPTH {
        return;
    }
    let mut loops: Vec<LoopFacts> = Vec::new();
    let mut slept = false;
    // Waiting for a process to end after stopping it is no job for `ow`.
    let mut stopped = false;
    for (at, item) in items.iter().enumerate() {
        let rest = &items[at + 1..];
        if let Some(facts) = loops.last_mut() {
            facts.add(item, rest.first() == Some(&Item::AndOr));
        }
        match item {
            Item::LoopStart => {
                slept = false;
                loops.push(LoopFacts::default());
            }
            Item::LoopEnd => {
                slept = false;
                if let Some(facts) = loops.pop() {
                    found.extend(facts.suggestion(stopped));
                }
            }
            Item::Pipeline(pipeline) => {
                if loops.is_empty()
                    && slept
                    && let Some(check) = pipeline.first().and_then(local_check)
                    && !(stopped && check.is_process())
                {
                    found.push(sleep_then_check(check));
                }
                stopped |= pipeline.iter().any(stops_process);
                slept = sleeps(pipeline).is_some_and(|seconds| seconds >= MIN_SLEEP_S);
                if let [command] = pipeline.as_slice()
                    && let Some(on) = sets_pipefail(command)
                {
                    pipefail = on;
                }
                if !pipefail && !reads_pipestatus(rest) {
                    found.extend(filtered(pipeline));
                }
                for command in pipeline {
                    for nested in command.words.iter().flat_map(|word| &word.nested) {
                        check(nested, pipefail, depth + 1, found);
                    }
                    if let Some((items, pipefail)) = inner_script(command) {
                        check(&items, pipefail, depth + 1, found);
                    }
                }
            }
            Item::LoopBody | Item::If | Item::Then | Item::Fi | Item::AndOr => {}
        }
    }
}

/// Whether a command turns the shell's `pipefail` option on or off.
fn sets_pipefail(command: &Command) -> Option<bool> {
    let (name, arguments) = program(command)?;
    let has = |wanted: &str| arguments.iter().any(|word| word.text == wanted);
    match name {
        "set" => pipefail_option(arguments),
        "shopt" if has("pipefail") => Some(!arguments.iter().any(|w| is_short_flag(&w.text, 'u'))),
        "setopt" | "unsetopt" if has("pipefail") || has("pipe_fail") => Some(name == "setopt"),
        _ => None,
    }
}

/// The last `-o pipefail` (also as in `-euo pipefail`) or `+o pipefail` in a shell's options.
fn pipefail_option(arguments: &[Word]) -> Option<bool> {
    arguments
        .windows(2)
        .filter(|pair| pair[1].text == "pipefail" && pair[0].text.ends_with('o'))
        .filter_map(|pair| match pair[0].text.as_bytes().first() {
            Some(b'-') => Some(true),
            Some(b'+') => Some(false),
            _ => None,
        })
        .next_back()
}

/// Whether the next pipeline reads the exit codes of the one before it.
fn reads_pipestatus(rest: &[Item]) -> bool {
    let next = rest.iter().find_map(|item| match item {
        Item::Pipeline(pipeline) => Some(pipeline),
        _ => None,
    });
    next.into_iter()
        .flatten()
        .flat_map(|command| &command.words)
        // `PIPESTATUS` in Bash, `pipestatus` in Zsh.
        .any(|word| !word.raw.starts_with('\'') && word.text.to_lowercase().contains("pipestatus"))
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

impl Check {
    fn is_process(self) -> bool {
        matches!(self, Self::Process | Self::CommandLine)
    }
}

/// Whether a command stops processes.
fn stops_process(command: &Command) -> bool {
    program(command).is_some_and(|(name, arguments)| match name {
        "kill" => !arguments.iter().any(|word| word.text == "-0"),
        "pkill" | "killall" | "systemctl" | "service" | "launchctl" => true,
        _ => false,
    })
}

/// Where in a loop the next command is.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Part {
    #[default]
    Condition,
    Body,
    /// Between `if` and `then` in the body.
    BodyIf,
}

/// What a loop does.
#[derive(Debug, Default)]
struct LoopFacts {
    part: Part,
    sleeps: bool,
    /// The variable of a `for` loop.
    variable: Option<String>,
    /// The body does something, so the loop retries rather than waits.
    acts: bool,
    /// What the condition looks at.
    condition: Option<Check>,
    /// The condition depends on something else, for example a request to a server.
    other: bool,
    /// What the body looks at to decide on leaving the loop.
    leaves: Option<Check>,
    /// What the `if` that the loop is in looks at.
    tested: Option<Check>,
    /// What the command before `&&` or `||` looks at.
    before: Option<Check>,
}

impl LoopFacts {
    /// Takes in the next item; `and_or` says whether `&&` or `||` follows it.
    fn add(&mut self, item: &Item, and_or: bool) {
        match item {
            Item::LoopBody => self.part = Part::Body,
            Item::If if self.part == Part::Body => self.part = Part::BodyIf,
            Item::Then if self.part == Part::BodyIf => self.part = Part::Body,
            Item::Fi => self.tested = None,
            Item::Pipeline(pipeline) => {
                self.sleeps |= sleeps(pipeline).is_some();
                if self.part == Part::Condition {
                    self.add_condition(pipeline);
                } else {
                    self.add_body(pipeline, and_or);
                }
            }
            _ => {}
        }
    }

    fn add_condition(&mut self, pipeline: &[Command]) {
        if let Some((name, arguments)) = pipeline.first().and_then(program)
            && name == "for"
        {
            self.variable = arguments.first().map(|word| word.text.clone());
        }
        let neutral = |command: &Command| {
            program(command).is_some_and(|(name, arguments)| match name {
                "for" | "sleep" | "true" | ":" | "echo" => true,
                // A counter, but not the output of a command.
                "test" | "[" | "[[" => arguments.iter().all(|word| word.nested.is_empty()),
                _ => false,
            })
        };
        let reads = pipeline
            .iter()
            .any(|command| program(command).is_some_and(|(name, _)| name == "read"));
        match looks_at(pipeline) {
            Some(check) if !reads => see(&mut self.condition, check),
            _ => self.other |= reads || !pipeline.first().is_some_and(neutral),
        }
    }

    /// A look at something only counts if it decides whether `break` or `exit` runs. Otherwise it
    /// may just show progress.
    fn add_body(&mut self, pipeline: &[Command], and_or: bool) {
        let leaves = pipeline
            .first()
            .and_then(program)
            .is_some_and(|(name, _)| matches!(name, "break" | "exit" | "return"));
        if leaves && let Some(check) = self.before.or(self.tested) {
            see(&mut self.leaves, check);
        }
        // Going through files, `for f in *.log; do grep x $f`, isn't waiting for one.
        let uses_variable = self.variable.as_ref().is_some_and(|name| {
            pipeline
                .iter()
                .flat_map(|command| &command.words)
                .any(|word| {
                    word.text.contains(&format!("${name}"))
                        || word.text.contains(&format!("${{{name}"))
                })
        });
        let check = looks_at(pipeline).filter(|_| !uses_variable);
        self.acts |= check.is_none() && !pipeline.iter().all(is_passive);
        if self.part == Part::BodyIf {
            self.tested = check;
        }
        self.before = check.filter(|_| and_or);
    }

    /// `stopped` says whether the script has stopped a process.
    fn suggestion(&self, stopped: bool) -> Option<Suggestion> {
        if !self.sleeps || self.other || self.acts {
            return None;
        }
        let check = self.condition.or(self.leaves)?;
        if stopped && check.is_process() {
            return None;
        }
        let why = match check {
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
        let instead = if check == Check::Job {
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

/// Whether a command in a loop's body only looks, tells or counts.
fn is_passive(command: &Command) -> bool {
    let plain = command.words.iter().all(|word| word.nested.is_empty());
    match program(command) {
        // Only variables set, such as `i=$((i+1))`.
        None => plain,
        Some((name, _)) => {
            local_check(command).is_some()
                || (plain && (PASSIVE.contains(&name) || FILTERS.contains(&name)))
        }
    }
}

/// Adds a check; the one that may never end is the most important to name.
fn see(known: &mut Option<Check>, check: Check) {
    if known.is_none() || check == Check::CommandLine {
        *known = Some(check);
    }
}

/// What a pipeline looks at: its first command, or all the commands in a test such as
/// `[ -n "$(pgrep x)" ]`.
fn looks_at(pipeline: &[Command]) -> Option<Check> {
    let first = pipeline.first()?;
    if let Some(check) = local_check(first) {
        return Some(check);
    }
    let (name, arguments) = program(first)?;
    if !matches!(name, "test" | "[" | "[[") {
        return None;
    }
    let mut seen = None;
    for item in arguments.iter().flat_map(|word| &word.nested).flatten() {
        if let Item::Pipeline(pipeline) = item {
            see(&mut seen, pipeline.first().and_then(local_check)?);
        }
    }
    seen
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
    // Locks, sockets and devices aren't the output of a command.
    let special = arguments.iter().any(|word| {
        let text = word.text.as_str();
        [".lock", ".sock", ".socket"]
            .iter()
            .any(|end| text.ends_with(end))
            || ["/dev/", "/proc/", "/sys/"]
                .iter()
                .any(|dir| text.starts_with(dir))
    });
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
        "tail" | "head" | "cat" if operands >= 1 && !special => Some(Check::File),
        // The first operand is the pattern; without a file they read their input.
        "grep" | "egrep" | "fgrep" | "rg" if operands >= 2 && !special => Some(Check::File),
        "test" | "[" | "[[" if !special && ["-f", "-e", "-s"].into_iter().any(has) => {
            Some(Check::File)
        }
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
    // Anything else in the pipe, or a file written, has a purpose that the suggested command would miss.
    let shows_only = |command: &Command| {
        !command.redirected
            && program(command).is_some_and(|(name, arguments)| {
                FILTERS.contains(&name)
                    // `awk '{print > "file"}'`
                    && !(name == "awk" && arguments.iter().any(|word| word.text.contains('>')))
            })
    };
    if !rest.iter().all(shows_only) {
        return None;
    }
    let (filter, options) = program(rest.last()?)?;
    // The exit code of `grep -q` is what the line is after.
    if filter.ends_with("grep") || filter == "rg" {
        let quiet = |word: &Word| is_short_flag(&word.text, 'q') || word.text == "--quiet";
        if options.iter().any(quiet) {
            return None;
        }
    }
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
            "run" => split_run(&arguments[1..]).0.iter().any(|word| {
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
    // The suggested command wouldn't get the input, or write the file.
    let uses_stdin = |word: &Word| matches!(word.text.as_str(), "-" | "/dev/stdin");
    if !is_build(name, arguments) || first.redirected || arguments.iter().any(uses_stdin) {
        return None;
    }
    let task = task_name(name, arguments);
    Some(Suggestion {
        code: "filtered_command",
        why: why(&format!("`{name}`")),
        instead: format!(
            "run `ow run --name {task} --wait --tail 40 --timeout 100s {}` in place of the pipeline; it \
             keeps the exit code and all of the output; `ow read {task} --grep REGEX` searches it, and if it is still running, \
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
            "--help"
                | "-h"
                | "--version"
                | "-V"
                | "--list"
                | "--dry-run"
                | "-n"
                | "--collect-only"
                | "--co"
                | "--show-only"
                | "--fixtures"
                | "--markers"
                | "-N"
        )
    }) || match name {
        // Prints its rules or what it would do.
        "make" | "gmake" => arguments.iter().any(|word| {
            ['n', 'p', 'q', 'v']
                .iter()
                .any(|flag| is_short_flag(&word.text, *flag))
        }),
        "gradle" | "gradlew" | "mvn" | "mvnw" | "tsc" => {
            arguments.iter().any(|word| word.text == "-v")
        }
        "just" => arguments
            .iter()
            .any(|word| matches!(&*word.text, "-l" | "--summary" | "--show" | "-s")),
        _ => false,
    } || arguments
        .first()
        .is_some_and(|word| matches!(&*word.text, "help" | "tasks"));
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
            // Not `command` and `exec`: they are part of the shell, so `ow run` can't start them.
            "env" | "nohup" | "nice" | "sudo" | "stdbuf" | "xvfb-run" => 0,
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

/// Splits what follows `ow run` into its options and the command.
fn split_run(arguments: &[Word]) -> (&[Word], &[Word]) {
    let cli = crate::Cli::command();
    let takes_value = |option: &str| {
        cli.find_subcommand("run")
            .into_iter()
            .flat_map(clap::Command::get_arguments)
            .any(|arg| arg.get_long() == Some(option) && arg.get_action().takes_values())
    };
    let mut at = 0;
    while let Some(word) = arguments.get(at) {
        if word.text == "--" {
            return (&arguments[..at], &arguments[at + 1..]);
        }
        if !word.text.starts_with('-') {
            break;
        }
        // `--name=x` is one word, so its value isn't looked for.
        let option = word.text.trim_start_matches('-');
        at += if takes_value(option) { 2 } else { 1 };
    }
    arguments.split_at(at.min(arguments.len()))
}

/// The script of `sh -c SCRIPT`, also as the command of `ow run`, and whether it starts with
/// `pipefail` on.
fn inner_script(command: &Command) -> Option<(Vec<Item>, bool)> {
    let (name, arguments) = program(command)?;
    if matches!(name, "ow" | "outwait") && arguments.first()?.text == "run" {
        return inner_script(&Command {
            words: split_run(&arguments[1..]).1.to_vec(),
            redirected: false,
        });
    }
    if !matches!(name, "sh" | "bash" | "zsh" | "dash") {
        return None;
    }
    let at = arguments
        .iter()
        .position(|word| is_short_flag(&word.text, 'c'))?;
    let items = shell::parse(&arguments.get(at + 1)?.text)?;
    Some((items, pipefail_option(&arguments[..at]).unwrap_or(false)))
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
            "while true; do pgrep x && { sleep 2; continue; }; pgrep y || break; done",
            "while [ $i -lt 9 ]; do if [ -f done ]; then echo ok; exit 0; fi; sleep 1; done",
            "until grep -q ok log || [ $i -gt 60 ]; do i=$((i+1)); tail -1 log; sleep 1; done",
            "for i in 1 2 3; do kill -0 $PID || break; echo $i; sleep 5; done",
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
            "make -j8 |& tail",
            "out=$(npm run build 2>&1 | tail -5); echo \"$out\"",
            "uv run pytest -q | tail",
            "python3 -m pytest tests | tail",
            "./gradlew build | grep -v warn",
            "ow run --name t -- sh -c 'cargo test | tail'",
            "podman build . | tail -3",
            "cargo test |\n  tail",
            "cargo test 2>/dev/null </dev/null | tail",
            "set +o pipefail; cargo test | tail",
            "set -o pipefail; set +o pipefail; cargo test | tail",
            "cargo test | tail # pipefail",
            "echo pipefail; cargo test | tail",
            "cargo test | tail; date; echo ${PIPESTATUS[0]}",
            "set -o pipefail; bash -c 'cargo test | tail'",
        ] {
            assert_eq!(codes(line), ["filtered_command"], "{line}");
        }
        for line in [
            "ow wait build | tail -5",
            "ow run --until=x -- make | grep y",
            "ow run --name x --wait make | tail",
        ] {
            assert_eq!(codes(line), ["filtered_wait"], "{line}");
        }
    }

    #[test]
    fn says_what_to_run_instead() {
        let suggestion = &suggest("RUST_LOG='a b' cargo test -p 'my app' 2>&1 | tail -20")[0];
        assert!(
            suggestion.instead.starts_with(
                "run `ow run --name test --wait --tail 40 --timeout 100s --env RUST_LOG='a b' -- cargo \
                 test -p 'my app'` in place of the pipeline;"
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
            "set -euo pipefail\ncd x && cargo test | tail",
            "bash -eo pipefail -c 'cargo test | tail'",
            "setopt pipefail; cargo test | tail",
            // `ow run` has no input, and wouldn't write the file.
            "make -f - < ci.mk | tail",
            "make -f - <<'E' | tail\nall:\nE",
            "sh -c 'make -f - | tail' < ci.mk",
            "make 2>err.log | tail; cat err.log",
            "make |& tee build.log",
            "cargo test | tee log | tail",
            "cargo test | tail > out.txt",
            "make | awk '{print > \"f\"}'",
            "ow wait build | tee out.txt",
            // The rest of the pipe has a purpose.
            "cargo build --message-format=json | jq .reason | head",
            "cargo test | grep -q 'result: ok' && echo ok",
            // These start nothing slow.
            "make -np | head",
            "pytest --fixtures | head",
            "command -v make | grep -q /usr/bin",
            "make help | head",
            "make -v | head -1",
            "pytest --collect-only -q | tail",
            // `--wait` belongs to the command.
            "ow run docker compose up --wait | tail -1",
            "ow run --name x docker compose up --wait | tail -1",
            "cargo --version | head -1",
            "cargo test --help | grep -A3 nocapture",
            "cargo metadata | jq .packages | head",
            "make -n | head",
            "just --list | grep test",
            "npm run | grep test",
            "git log | head; grep 'cargo test | tail' README.md",
            "echo 'cargo test | tail'",
            "git commit -F - <<'EOF'\nuntil pgrep -f x; do sleep 1; done\nEOF",
            // Stopping a process and waiting for that.
            "kill $PID; while kill -0 $PID; do sleep 1; done",
            "pkill server; sleep 5; pgrep server",
            "while pgrep x; do pkill x; sleep 1; done",
            // Retrying isn't waiting, and going through files isn't either.
            "until grep -q ok out; do ./run.sh > out; sleep 5; done",
            "until grep -q ok log; do curl -s localhost; sleep 1; done",
            "for f in *.log; do grep -q x \"$f\" && break; sleep 1; done",
            // Not the output of a command.
            "while [ -f /tmp/x.lock ]; do sleep 1; done",
            "until [ -e /tmp/x.sock ]; do sleep 1; done",
            // Remote things aren't jobs that `ow` could wait for, whatever else the loop shows.
            "until curl -fsS example.org; do tail -1 health.log; sleep 5; done",
            "until curl -fsS example.org || grep -q bad log; do sleep 5; done",
            "while true; do tail -1 x.log; curl -s localhost && break; sleep 5; done",
            "while true; do if curl -s localhost; then break; fi; cat x.log; sleep 5; done",
            "while [ \"$(curl -s x)\" != ok ]; do cat x.log; sleep 5; done",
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
