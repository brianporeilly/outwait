//! Finds shell lines that lose time or an exit code in a way that `ow` avoids
//! ([ADR 0017](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0017-suggest-flags-patterns-not-durations.md)).
//!
//! A harness may refuse what is flagged here, so a rule must be right about what the line does. When
//! in doubt, nothing is flagged.

mod rewrite;
mod waits;

use std::sync::LazyLock;
use std::time::Duration;

use clap::CommandFactory;
use regex::Regex;
use serde::Serialize;

use self::rewrite::Edit;
use crate::cmd::wait::Timeout;
use crate::name;
use crate::shell::{self, Command, Item, Word};
use crate::shell_timeout::longest_wait;

/// What to do differently, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Suggestion {
    /// The rule: `wait_loop`, `sleep_then_check`, `filtered_command` or `filtered_wait`.
    pub(crate) code: &'static str,
    pub(crate) why: String,
    #[serde(rename = "use")]
    pub(crate) instead: String,
    /// Whether a hook should refuse the line. Not if following the suggestion may be impossible by
    /// now, as for a command that already runs outside `ow`.
    pub(crate) refuse: bool,
}

/// How deep `sh -c` may nest.
const MAX_DEPTH: usize = 4;

/// Shortest `sleep` before a check that counts as waiting for something, in seconds.
const MIN_SLEEP_S: f64 = 5.0;

/// `sed` scripts that only pick or change lines of what it shows, such as `1,20p`, `/x/d` or
/// `s/a/b/g`. Others can write files or run commands.
static SED_SHOWS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let part = r"(?:[^/\\\n]|\\.)*";
    let address = format!(r"(?:[0-9]+|\$|/{part}/)");
    let command = format!(r"(?:{address}(?:,{address})?!?)?(?:[pdq]|s/{part}/{part}/[gpI0-9]*)");
    Regex::new(&format!("^{command}(?:; *{command})*;?$")).ok()
});

/// Commands in a loop that neither change nor start anything.
const PASSIVE: [&str; 16] = [
    "sleep", "echo", "printf", "date", "true", ":", "test", "[", "[[", "break", "exit", "return",
    "continue", "ls", "wc", "cd",
];

/// Arguments with which a build tool only prints something.
const INFO: [&str; 12] = [
    "--help",
    "-h",
    "--version",
    "-V",
    "--list",
    "--dry-run",
    "--collect-only",
    "--co",
    "--show-only",
    "--list-tests",
    "--fixtures",
    "--markers",
];

/// How the harness runs a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// The agent waits for it. A suggested wait ends after this long (`None`: no limit), before the
    /// harness stops the shell.
    Foreground(Option<Duration>),
    /// The agent goes on, and is told when it ends.
    Background,
}

impl Mode {
    /// A line that the agent waits for, in a shell that the harness stops after `shell_timeout`.
    pub(crate) fn within(shell_timeout: Timeout) -> Self {
        Self::Foreground(longest_wait(shell_timeout))
    }

    /// For the `--timeout` of a suggested wait. In the background, one that ends early would look like
    /// the end of the job.
    fn limit(self) -> String {
        match self {
            Self::Foreground(Some(wait)) => format!("{}s", wait.as_secs()),
            Self::Foreground(None) | Self::Background => "none".to_owned(),
        }
    }

    fn is_foreground(self) -> bool {
        matches!(self, Self::Foreground(_))
    }
}

/// Suggestions for a shell line; none if it is fine or can't be read.
pub(crate) fn suggest(line: &str, mode: Mode) -> Vec<Suggestion> {
    read(line, mode).0
}

/// Suggestions for a shell line, and the line to run in its place: with everything replaced that a
/// hook should refuse, if there is something and all of it can be.
pub(crate) fn suggest_line(line: &str, mode: Mode) -> (Vec<Suggestion>, Option<String>) {
    let (suggestions, edits) = read(line, mode);
    let line = edits
        .filter(|edits| !edits.is_empty())
        .and_then(|edits| rewrite::apply(line, edits, &mode.limit()))
        // Refusing it again would lead nowhere.
        .filter(|line| suggest(line, mode).iter().all(|suggestion| !suggestion.refuse));
    (suggestions, line)
}

/// Suggestions for a line, and how to replace what should be refused. `None` if that isn't possible.
fn read(line: &str, mode: Mode) -> (Vec<Suggestion>, Option<Vec<Edit>>) {
    let mut edits = Some(Vec::new());
    let mut add = |edit: Option<Edit>| match (&mut edits, edit) {
        (Some(edits), Some(edit)) => edits.push(edit),
        (edits, _) => *edits = None,
    };
    let mut found = Vec::new();
    if let Some(items) = shell::parse(line) {
        check(&items, false, (mode, 0), &mut found);
    }
    let mut suggestions: Vec<Suggestion> = Vec::new();
    let mut pipes = Vec::new();
    let mut names = Vec::new();
    for finding in found {
        let suggestion = match finding {
            Finding::Wait(suggestion, edit) => {
                if suggestion.refuse {
                    add(edit);
                }
                suggestion
            }
            Finding::Pipe(mut pipe) => {
                let suggestion = pipe.suggestion(mode);
                let edits = std::mem::take(&mut pipe.edits);
                for edit in edits {
                    add(edit);
                }
                if pipes.contains(&suggestion) {
                    continue;
                }
                pipes.push(suggestion);
                pipe.job.make_unique(&names);
                names.push(pipe.job.name.clone());
                pipe.suggestion(mode)
            }
        };
        // Each pipeline has its own, so that one refusal is enough for the line. Waits have the same,
        // unless there is a command for them.
        let is_own = suggestion.refuse && suggestion.code != "filtered_wait";
        if !suggestions
            .iter()
            .any(|other| *other == suggestion || (!is_own && other.code == suggestion.code))
        {
            suggestions.push(suggestion);
        }
    }
    (suggestions, edits)
}

/// What a suggested job is called.
#[derive(Debug, Clone, PartialEq, Eq)]
struct JobName {
    name: String,
    /// Whether `ow run` gives it this name without `--name`.
    is_automatic: bool,
}

impl JobName {
    /// For a command after `ow run --`.
    fn of(words: &[Word]) -> Self {
        let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
        let name = name::of(&texts);
        // What the shell puts in could change the name.
        let is_certain = words.iter().all(|word| {
            word.expansions.is_empty() && !word.raw.contains(['*', '?', '[', '{', '~'])
        });
        Self {
            is_automatic: is_certain && !name::is_shell(&name),
            name,
        }
    }

    /// The option for `ow run`, with a space after it, if it is needed.
    fn option(&self) -> String {
        if self.is_automatic {
            String::new()
        } else {
            format!("--name {} ", self.name)
        }
    }

    /// Uses the first of `name-b`, `name-c` and so on if other jobs have the name: `ow read NAME` would only
    /// show the latest of them. Not `name-2`, which is the id of the second job called `name`.
    fn make_unique(&mut self, names: &[String]) {
        if !names.contains(&self.name) {
            return;
        }
        let unused = ('b'..='z')
            .map(|letter| format!("{}-{letter}", self.name))
            .find(|other| !names.contains(other));
        if let Some(name) = unused {
            self.name = name;
            self.is_automatic = false;
        }
    }
}

/// Something found in a line.
#[derive(Debug)]
enum Finding {
    /// With how to replace it.
    Wait(Suggestion, Option<Edit>),
    Pipe(Pipe),
}

/// A build or test whose output goes through a filter.
#[derive(Debug)]
struct Pipe {
    /// What to call it, and the last filter.
    what: String,
    filter: String,
    /// The job's name, and what follows the options of `ow run`.
    job: JobName,
    run: String,
    /// The filters as written, unless `--tail` does.
    views: Vec<View>,
    in_loop: bool,
    /// How to replace each pipeline, if that is possible.
    edits: Vec<Option<Edit>>,
}

#[derive(Debug)]
struct View {
    filters: String,
    writes_file: bool,
}

impl Pipe {
    fn suggestion(&self, mode: Mode) -> Suggestion {
        let Self { job, run, .. } = self;
        let (task, name) = (&job.name, job.option());
        let place = if self.in_loop {
            "in place of the pipeline, inside the loop"
        } else {
            "in place of the pipeline"
        };
        // Programs may write something else to a terminal than the filters expect.
        let (io, view) = if self.views.is_empty() {
            ("", format!("`ow read {task} --grep REGEX` searches it"))
        } else {
            let views: Vec<String> = self
                .views
                .iter()
                .map(|view| {
                    let does = if view.writes_file {
                        "writes the same file"
                    } else {
                        "shows the same part"
                    };
                    format!("`ow read {task} --max-bytes 0 | {}` {does}", view.filters)
                })
                .collect();
            ("--io pipes ", format!("then {}", views.join(", and ")))
        };
        let after = match mode {
            Mode::Foreground(_) => format!(
                ". After the timeout the command goes on, and `ow wait {task}` waits for it again"
            ),
            Mode::Background => String::new(),
        };
        Suggestion {
            code: "filtered_command",
            why: hides_exit_code(&self.filter, &self.what),
            instead: format!(
                "run `ow run {name}--wait --tail 40 --timeout {} {io}{run}` {place}; it keeps \
                 the exit code and all of the output; {view}{after}",
                mode.limit()
            ),
            refuse: true,
        }
    }
}

/// Adds a pipe. `again` says whether nothing else ran since the one before: if that is the same
/// command, once is enough.
fn add_pipe(found: &mut Vec<Finding>, pipe: Pipe, again: bool) {
    if again
        && let Some(Finding::Pipe(last)) = found.last_mut()
        && (&last.job, &last.run) == (&pipe.job, &pipe.run)
    {
        last.views.extend(pipe.views);
        last.edits.extend(pipe.edits);
    } else {
        found.push(Finding::Pipe(pipe));
    }
}

/// Adds what it finds in a script to `found`. `pipefail` says whether that option is on, so that a
/// pipe doesn't hide a failure.
fn check(
    items: &[Item],
    mut pipefail: bool,
    (mode, depth): (Mode, usize),
    found: &mut Vec<Finding>,
) {
    if depth > MAX_DEPTH {
        return;
    }
    let mut loops: Vec<LoopFacts> = Vec::new();
    // Where each loop starts.
    let mut starts = Vec::new();
    let mut slept = false;
    // Whether the last command was a build in a pipe.
    let mut piped = false;
    // Waiting for a process to end after stopping it is no job for `ow`.
    let mut stopped = false;
    // The option outside each subshell, which can't change it.
    let mut outside = Vec::new();
    // Whether this is a condition, whose exit code decides on something.
    let mut tested = false;
    for (at, item) in items.iter().enumerate() {
        let rest = &items[at + 1..];
        tested = match item {
            Item::If | Item::Loop(..) => true,
            Item::Then | Item::LoopBody => false,
            _ => tested,
        };
        if let Some(facts) = loops.last_mut() {
            facts.add(item, matches!(rest.first(), Some(Item::And | Item::Or)));
        }
        // What runs in the background isn't waited for.
        let background = rest.first() == Some(&Item::Background);
        match item {
            Item::Loop(..) => {
                slept = false;
                loops.push(LoopFacts::default());
                starts.push(at);
            }
            Item::LoopEnd => {
                slept = false;
                let start = starts.pop().unwrap_or(at);
                if let Some(facts) = loops.pop()
                    && !background
                    && !output_is_used(rest)
                {
                    found.extend(facts.suggestion(stopped, &items[start..at], mode));
                }
            }
            Item::Pipeline(pipeline) => {
                if loops.is_empty()
                    && slept
                    && !lists_files(pipeline)
                    && let Some(check) = looks_at(pipeline)
                    && !(stopped && check.is_process())
                {
                    found.push(Finding::Wait(sleep_then_check(check, mode), None));
                }
                stopped |= pipeline.iter().any(stops_process);
                slept = sleeps(pipeline).map_or(slept && only_moves(pipeline), |seconds| {
                    seconds >= MIN_SLEEP_S
                });
                if let [command] = pipeline.as_slice()
                    && let Some(on) = sets_pipefail(command)
                {
                    pipefail = on;
                }
                if !pipefail && !background && !reads_pipestatus(rest) {
                    let is_used = rewrite::exit_code_is_used(pipeline, tested, rest);
                    let pipe = filtered(pipeline, !loops.is_empty(), is_used);
                    let is_pipe = pipe.is_some();
                    if let Some(pipe) = pipe {
                        add_pipe(found, pipe, piped);
                    }
                    let prints = |command| program(command).is_some_and(|(name, _)| name == "echo");
                    piped = is_pipe || (piped && pipeline.iter().all(prints));
                    found.extend(filtered_wait(pipeline).map(|suggestion| {
                        let edit = Edit::without_filters(pipeline).filter(|_| !is_used);
                        Finding::Wait(suggestion, edit)
                    }));
                } else {
                    piped = false;
                }
                for command in pipeline {
                    for nested in command.words.iter().flat_map(|word| &word.nested) {
                        check(nested, pipefail, (mode, depth + 1), found);
                    }
                    if let Some((items, pipefail)) = inner_script(command) {
                        check(&items, pipefail, (mode, depth + 1), found);
                    }
                }
            }
            Item::Background => slept = false,
            Item::SubshellStart => outside.push(pipefail),
            Item::SubshellEnd(script, start) => {
                pipefail = outside.pop().unwrap_or(pipefail);
                if !pipefail {
                    let pipe = filtered_group(&items[..at], script, *start, tested, rest);
                    found.extend(pipe.map(Finding::Pipe));
                }
            }
            Item::LoopBody
            | Item::If
            | Item::Then
            | Item::Else
            | Item::Fi
            | Item::And
            | Item::Or => {}
        }
    }
}

/// Whether a pipeline only changes the directory or prints a text.
fn only_moves(pipeline: &[Command]) -> bool {
    pipeline.iter().all(|command| {
        !command.redirected
            && program(command).is_some_and(|(name, _)| matches!(name, "cd" | "echo"))
            && command.words.iter().all(|word| word.nested.is_empty())
    })
}

/// Whether a pipeline starts with `ls` or `stat`, which after a `sleep` needn't be a look at output.
fn lists_files(pipeline: &[Command]) -> bool {
    pipeline
        .first()
        .and_then(program)
        .is_some_and(|(name, _)| matches!(name, "ls" | "stat"))
}

/// Whether the output of a loop that just ended goes to a file or a program.
fn output_is_used(rest: &[Item]) -> bool {
    let Some(Item::Pipeline(pipeline)) = rest.first() else {
        return false;
    };
    pipeline.split_first().is_some_and(|(done, filters)| {
        done.words.is_empty() && (done.redirected || !filters.iter().all(shows_only))
    })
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
    // `PIPESTATUS` in Bash, `pipestatus` in Zsh.
    let named = |text: &str| text.to_lowercase().contains("pipestatus");
    next.into_iter()
        .flatten()
        .flat_map(|command| &command.words)
        // Without `$` in arithmetic: `((PIPESTATUS[0]))`.
        .any(|word| word.expansions.iter().any(|text| named(text)) || word.raw.starts_with("PIPESTATUS["))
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
    program(command).is_some_and(|(name, arguments)| {
        let any = |wanted: &[&str]| arguments.iter().any(|word| wanted.contains(&&*word.text));
        match name {
            "kill" | "pkill" | "killall" => !any(&["-0"]),
            "systemctl" | "service" => any(&["stop", "restart", "kill"]),
            "launchctl" => any(&["stop", "kill", "bootout", "unload", "remove"]),
            _ => false,
        }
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
    /// What the commands before `&&` or `||` look at.
    before: Option<Check>,
    /// The variables in the condition: setting one decides on leaving the loop too.
    counters: Vec<String>,
    /// Variables with what a check in the body printed.
    results: Vec<(String, Check)>,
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
        // Counts, or does nothing; not the output of a command.
        let neutral = |command: &Command| {
            !command.redirected
                && program(command).is_some_and(|(name, arguments)| match name {
                    "for" => true,
                    "sleep" | "true" | ":" | "echo" | "test" | "[" | "[[" => {
                        arguments.iter().all(|word| word.nested.is_empty())
                    }
                    _ => false,
                })
        };
        let variables = pipeline.iter().flat_map(|command| &command.words);
        self.counters.extend(
            variables
                .flat_map(|word| &word.expansions)
                .map(|text| variable(text).to_owned()),
        );
        match looks_at(pipeline) {
            Some(check) => see(&mut self.condition, check),
            None => self.other |= !pipeline.iter().all(neutral),
        }
    }

    /// A look at something only counts if it decides whether `break` or `exit` runs. Otherwise it
    /// may just show progress.
    fn add_body(&mut self, pipeline: &[Command], and_or: bool) {
        if let [command] = pipeline
            && let Some(result) = checked_variable(command)
        {
            self.results.push(result);
            return;
        }
        let sets_counter = pipeline.first().is_some_and(|command| {
            program(command).is_none()
                && command.words.iter().any(|word| {
                    let name = word.raw.split('=').next().unwrap_or_default();
                    self.counters.iter().any(|counter| counter == name)
                })
        });
        let leaves = sets_counter
            || pipeline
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
        let check = looks_at(pipeline)
            .or_else(|| self.tested_result(pipeline))
            .filter(|_| !uses_variable);
        self.acts |= check.is_none() && !pipeline.iter().all(is_passive);
        if self.part == Part::BodyIf {
            self.tested = check;
        }
        self.before = check.or(self.before).filter(|_| and_or);
    }

    /// What a test of a variable looks at: `[ "$new" != "$old" ]` after `new=$(stat log)`.
    fn tested_result(&self, pipeline: &[Command]) -> Option<Check> {
        let [command] = pipeline else { return None };
        let (name, arguments) = program(command)?;
        if !matches!(name, "test" | "[" | "[[") {
            return None;
        }
        let mut used = arguments.iter().flat_map(|word| &word.expansions);
        used.find_map(|text| {
            let result = self.results.iter().find(|(name, _)| name == variable(text));
            result.map(|(_, check)| *check)
        })
    }

    /// `stopped` says whether the script has stopped a process; `items` is the loop.
    fn suggestion(&self, stopped: bool, items: &[Item], mode: Mode) -> Option<Finding> {
        if !self.sleeps || self.other || self.acts {
            return None;
        }
        let check = self.condition.or(self.leaves)?;
        if stopped && check.is_process() {
            return None;
        }
        let wait = waits::translate(items);
        let endless = match wait {
            None => waits::endless(items),
            Some(_) => None,
        };
        let why = match check {
            _ if endless.is_some() => {
                "This loop never ends if the shell got it as an argument, as from most agents: it goes \
                 on while `pgrep -f` finds a process, and that finds this shell too."
            }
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
            format!(
                "`ow wait ID --timeout {}` returns when the job ends; add `--until REGEX` for a line of \
                 output",
                mode.limit()
            )
        } else if let Some(wait) = &wait {
            format!(
                "run `ow wait --timeout {} {}` in place of the loop; {}{}",
                mode.limit(),
                wait.options,
                match mode {
                    Mode::Foreground(_) => {
                        "it exits with 124 when that time is over, and can then be run again. "
                    }
                    Mode::Background => "",
                },
                next_time(waited_command(items).as_ref())
            )
        } else if let Some(pids) = &endless {
            format!(
                "run `ow wait --timeout {} {pids}`, which leaves out that shell, and then check once \
                 what else the loop looks at. {}",
                mode.limit(),
                next_time(waited_command(items).as_ref())
            )
        } else {
            wait_for_job(waited_command(items).as_ref(), mode)
        };
        let suggestion = Suggestion {
            code: "wait_loop",
            why: why.to_owned(),
            instead,
            // In the background a loop costs no time, unless it never ends.
            refuse: endless.is_some()
                || (check == Check::Job || wait.as_ref().is_some_and(|wait| wait.exact))
                    && (mode.is_foreground() || check == Check::CommandLine),
        };
        let edit = wait
            .filter(|_| check != Check::Job)
            .and_then(|wait| Edit::of_loop(items, wait.options));
        Some(Finding::Wait(suggestion, edit))
    }
}

/// The name in `$name`, `${name}` or `${name:-x}`.
fn variable(expansion: &str) -> &str {
    let name = expansion.trim_start_matches(['$', '{']);
    let end = name
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(name.len());
    &name[..end]
}

/// The variable that a command only sets to what a check prints, as in `n=$(stat -c %Y log)`.
fn checked_variable(command: &Command) -> Option<(String, Check)> {
    let [word] = command.words.as_slice() else {
        return None;
    };
    let [nested] = word.nested.as_slice() else {
        return None;
    };
    let [Item::Pipeline(pipeline)] = nested.as_slice() else {
        return None;
    };
    let (name, _) = word.raw.split_once('=').filter(|_| is_assignment(word))?;
    (!command.redirected).then_some((name.to_owned(), looks_at(pipeline)?))
}

/// The build or test that a loop waits for, if `pgrep -f` names it in full.
fn waited_command(items: &[Item]) -> Option<Command> {
    items.iter().find_map(|item| {
        let Item::Pipeline(pipeline) = item else {
            return None;
        };
        pipeline.iter().find_map(|command| {
            let nested = command.words.iter().flat_map(|word| &word.nested);
            if let Some(found) = nested.into_iter().find_map(|items| waited_command(items)) {
                return Some(found);
            }
            let (_, arguments) = program(command).filter(|(name, _)| *name == "pgrep")?;
            let pattern = &arguments.last()?.text;
            let is_plain = |c: char| c.is_ascii_alphanumeric() || " _-/:=".contains(c);
            if !pattern.chars().all(is_plain) {
                return None;
            }
            let items = shell::parse(pattern)?;
            let [Item::Pipeline(waited)] = items.as_slice() else {
                return None;
            };
            let [waited] = waited.as_slice() else {
                return None;
            };
            let (name, arguments) = program(waited)?;
            is_build(name, arguments).then(|| waited.clone())
        })
    })
}

/// Whether a command in a loop's body only looks, tells or counts.
fn is_passive(command: &Command) -> bool {
    let plain = command.words.iter().all(|word| word.nested.is_empty());
    if command.redirected {
        return false;
    }
    match program(command) {
        // Only variables set, such as `i=$((i+1))`.
        None => plain,
        Some((name, arguments)) => {
            let reads_git = name == "git"
                && arguments
                    .first()
                    .is_some_and(|word| matches!(&*word.text, "diff" | "log" | "status"));
            (plain && (PASSIVE.contains(&name) || reads_git))
                || shows_only(command)
                || looks_at(std::slice::from_ref(command)).is_some()
        }
    }
}

/// Whether a command only shows its input or part of it, without another effect. A filter that isn't
/// known to be harmless isn't one.
fn shows_only(command: &Command) -> bool {
    if command.redirected || command.words.iter().any(|word| !word.nested.is_empty()) {
        return false;
    }
    let Some((name, arguments)) = program(command) else {
        return false;
    };
    let (options, operands): (Vec<&str>, Vec<&str>) = arguments
        .iter()
        .map(|word| word.text.as_str())
        .partition(|text| text.starts_with('-'));
    // Values of options, such as `-n 20`.
    let is_number = |text: &&str| text.trim_start_matches('+').parse::<u64>().is_ok();
    let others = operands.iter().filter(|text| !is_number(text)).count();
    match name {
        // Not of a file; `uniq` would write to a second one.
        "tail" | "head" | "uniq" | "wc" | "paste" | "column" => others == 0,
        "grep" | "egrep" | "fgrep" | "rg" => {
            others <= 1 || options.iter().any(|option| is_short_flag(option, 'e'))
        }
        // These only write to stdout.
        "cut" | "tr" => true,
        "sort" => {
            others == 0
                && !options.iter().any(|option| {
                    is_short_flag(option, 'o')
                        || ["--o", "--c", "--f"]
                            .iter()
                            .any(|start| option.starts_with(start))
                })
        }
        "less" => arguments.is_empty() || (others == 0 && options == ["-R"]),
        "sed" => {
            let known = [
                "-n", "-E", "-r", "-u", "-e", "-ne", "-nE", "-En", "-nr", "-rn",
            ];
            options.iter().all(|option| known.contains(option))
                && !operands.is_empty()
                && SED_SHOWS
                    .as_ref()
                    .is_some_and(|shows| operands.iter().all(|script| shows.is_match(script)))
        }
        // A program that writes, pipes, reads or runs something uses one of these.
        "awk" => {
            others == 1
                && options.iter().all(|option| option.starts_with("-F"))
                && !operands.iter().any(|text| {
                    ["|", ">", "<", "system", "getline"]
                        .iter()
                        .any(|part| text.contains(part))
                })
        }
        _ => false,
    }
}

/// Adds a check; the one that may never end is the most important to name.
fn see(known: &mut Option<Check>, check: Check) {
    if known.is_none() || check == Check::CommandLine {
        *known = Some(check);
    }
}

/// What a pipeline looks at, if that is all it does: its first command, or the commands in a test
/// such as `[ -n "$(pgrep x)" ]`.
fn looks_at(pipeline: &[Command]) -> Option<Check> {
    let (first, rest) = pipeline.split_first()?;
    // These only pass on or count what they read.
    let only_reads = |command: &Command| {
        !command.redirected
            && program(command).is_some_and(|(name, _)| matches!(name, "wc" | "jq" | "tr" | "cut"))
            && command.words.iter().all(|word| word.nested.is_empty())
    };
    if first.redirected || !rest.iter().all(|c| shows_only(c) || only_reads(c)) {
        return None;
    }
    let (name, arguments) = program(first)?;
    let check = local_check(first);
    let mut seen = check;
    for item in first.words.iter().flat_map(|word| &word.nested).flatten() {
        // In `kill -0 $(cat pid)` too, what runs inside must only look.
        let Item::Pipeline(pipeline) = item else {
            return None;
        };
        match looks_at(pipeline) {
            Some(inner) if check.is_none() => see(&mut seen, inner),
            Some(_) => {}
            None if check.is_some() && pipeline.iter().all(is_passive) => {}
            None => return None,
        }
    }
    let is_test = matches!(name, "test" | "[" | "[[") && !arguments.is_empty();
    seen.filter(|_| check.is_some() || is_test)
}

/// The job's name, and what follows `ow run`, if the command is known.
fn job_for(waited: Option<&Command>) -> (String, String) {
    waited
        .filter(|command| program(command).is_some())
        .map_or_else(
            || ("NAME".to_owned(), "--name NAME -- COMMAND".to_owned()),
            |command| {
                let job = JobName::of(split_variables(command).1);
                let run = format!("{}{}", job.option(), as_arguments(command));
                (job.name, run)
            },
        )
}

/// How to do better than waiting from the outside.
fn next_time(waited: Option<&Command>) -> String {
    let (name, command) = job_for(waited);
    format!(
        "Next time, start the command with `ow run {command}`: then `ow wait {name}` has \
         its exit code too"
    )
}

/// What to do for a command that isn't a job; `waited` is the command if it is known.
fn wait_for_job(waited: Option<&Command>, mode: Mode) -> String {
    let limit = mode.limit();
    let (name, command) = job_for(waited);
    format!(
        "start such a command with `ow run {command}`; then `ow wait {name} --timeout \
         {limit}` returns when it ends, with its exit code; add `--until REGEX` or `--fail-on REGEX` for \
         a line of output. If it already runs without `ow`, wait with `ow wait --timeout {limit} --pid \
         PID` or `ow wait --timeout {limit} --file FILE --until REGEX`"
    )
}

fn sleep_then_check(check: Check, mode: Mode) -> Suggestion {
    let instead = if check == Check::Job {
        format!(
            "`ow wait ID --timeout {}` returns as soon as the job ends",
            mode.limit()
        )
    } else {
        wait_for_job(None, mode)
    };
    Suggestion {
        code: "sleep_then_check",
        why: "This sleeps for a fixed time and then looks whether something is done, which is either \
              too long or too short."
            .to_owned(),
        instead,
        refuse: check == Check::Job && mode.is_foreground(),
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
    // Locks, sockets, devices and documents aren't the output of a command.
    let special = arguments.iter().any(|word| {
        let text = word.text.as_str();
        // The last is a document that someone else writes, such as a shared plan.
        [".lock", ".sock", ".socket", ".md"]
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
        "tail" | "head" | "cat" | "ls" | "stat" if operands >= 1 && !special => Some(Check::File),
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

/// The name of the last filter, if a pipe only shows output. Anything else in it has a purpose that the suggested command would miss.
fn last_filter(filters: &[Command]) -> Option<&str> {
    let (last, before) = filters.split_last()?;
    // The suggested command can write the last one's file too.
    let shown = Command {
        redirected: last.redirected && last.output.is_none(),
        ..last.clone()
    };
    if !before.iter().all(shows_only) || !shows_only(&shown) {
        return None;
    }
    let (filter, options) = program(last)?;
    // If a filter shows nothing, as `grep -q`, the line is after its exit code.
    let quiet = |word: &Word| {
        let text = word.text.as_str();
        // Long options can be shortened.
        let is_long = |option: &str| text.len() > 3 && option.starts_with(text);
        is_short_flag(text, 'q') || is_long("--quiet") || is_long("--silent")
    };
    let greps = filter.ends_with("grep") || filter == "rg";
    let shows_nothing = last.discards || (greps && options.iter().any(quiet));
    (!shows_nothing).then_some(filter)
}

fn hides_exit_code(filter: &str, what: &str) -> String {
    format!(
        "The pipe into `{filter}` hides the exit code of {what}: the shell reports `{filter}`'s instead, \
         so a failure can look like success."
    )
}

/// The filters to use on the job's output; none if `--tail` does for them.
fn view(filters: &[Command]) -> Option<View> {
    let output = filters.last().and_then(|last| last.output.as_ref());
    let only_cut = filters
        .iter()
        .all(|filter| program(filter).is_some_and(|(name, _)| matches!(name, "tail" | "head")));
    if only_cut && output.is_none() {
        return None;
    }
    let texts: Vec<String> = filters
        .iter()
        .map(|filter| {
            let words: Vec<&str> = filter.words.iter().map(|word| word.raw.as_str()).collect();
            words.join(" ")
        })
        .collect();
    let mut text = texts.join(" | ");
    if let Some(output) = output {
        text.push(' ');
        text.push_str(output);
    }
    Some(View {
        filters: text,
        writes_file: output.is_some(),
    })
}

/// A subshell that ends with a build or test and whose output goes through a filter:
/// `(cd app && make) | tail`. `before` is what comes before its end, `script` what is in it, `start` where it
/// starts, and `rest` what follows. `tested` says whether it is a condition.
fn filtered_group(
    before: &[Item],
    script: &str,
    start: Option<usize>,
    tested: bool,
    rest: &[Item],
) -> Option<Pipe> {
    let (Item::Pipeline(pipeline), rest) = rest.split_first()? else {
        return None;
    };
    if rest.first() == Some(&Item::Background) || reads_pipestatus(rest) {
        return None;
    }
    let (group, filters) = pipeline.split_first()?;
    let filter = last_filter(filters)?;
    let Some(Item::Pipeline(last)) = before.last() else {
        return None;
    };
    let [last] = last.as_slice() else { return None };
    // Another shell wouldn't have this one's variables.
    if !group.words.is_empty() || group.redirected || last.redirected || script.contains(['$', '`'])
    {
        return None;
    }
    build(last)?;
    let run = format!("-- bash -c '{}'", script.replace('\'', r"'\''"));
    let edit = Edit::of_job(pipeline, &run, start)
        .filter(|_| start.is_some() && !rewrite::exit_code_is_used(pipeline, tested, rest));
    Some(Pipe {
        what: "the commands in parentheses".to_owned(),
        filter: filter.to_owned(),
        job: JobName {
            name: JobName::of(split_variables(last).1).name,
            is_automatic: false,
        },
        run,
        views: view(filters).into_iter().collect(),
        in_loop: false,
        edits: vec![edit],
    })
}

/// The program or script, if the command builds or tests something and needs no input.
fn build(command: &Command) -> Option<&str> {
    let (name, arguments) = program(command)?;
    // The suggested command wouldn't get the input, or write the file.
    let uses_stdin = |word: &Word| matches!(word.text.as_str(), "-" | "/dev/stdin");
    if command.redirected || arguments.iter().any(uses_stdin) {
        return None;
    }
    if is_build(name, arguments) {
        return Some(name);
    }
    build_script(command)
}

/// The file name of a project's own script that a command runs, if it is named after building or
/// testing: `tools/build.sh`, `bash run-tests.sh`.
fn build_script(command: &Command) -> Option<&str> {
    let (name, arguments) = program(command)?;
    let (path, arguments) = if matches!(name, "sh" | "bash" | "zsh" | "dash") {
        let (script, rest) = arguments.split_first()?;
        (script.text.as_str(), rest)
    } else {
        let at = command.words.len() - arguments.len() - 1;
        let path = command.words[at].text.as_str();
        // Otherwise a program such as `test`.
        (path.contains('/') || has_script_ending(path)).then_some(path)?;
        (path, arguments)
    };
    let file = path.rsplit('/').next()?;
    let is_info = arguments
        .iter()
        .any(|word| INFO.contains(&&*word.text) || word.text == "help");
    let stem = file.split('.').next()?;
    let named = stem.split(['-', '_']).any(|part| {
        matches!(
            part,
            "build"
                | "test"
                | "tests"
                | "check"
                | "checks"
                | "lint"
                | "bench"
                | "smoke"
                | "export"
                | "package"
        )
    });
    let runs = has_script_ending(file) || !file.contains('.');
    (named && runs && !is_info && !path.starts_with(['-', '$']) && !path.starts_with("/usr/"))
        .then_some(file)
}

fn has_script_ending(path: &str) -> bool {
    [".sh", ".bash", ".py"]
        .iter()
        .any(|end| path.ends_with(end))
}

/// A build or test whose output goes through a filter. `is_used` says whether something depends on the
/// filter's exit code.
fn filtered(pipeline: &[Command], in_loop: bool, is_used: bool) -> Option<Pipe> {
    let (first, filters) = pipeline.split_first()?;
    let filter = last_filter(filters)?;
    let name = build(first)?;
    let run = as_arguments(first);
    Some(Pipe {
        edits: vec![Edit::of_job(pipeline, &run, None).filter(|_| !is_used)],
        what: format!("`{name}`"),
        filter: filter.to_owned(),
        job: JobName::of(split_variables(first).1),
        run,
        views: view(filters).into_iter().collect(),
        in_loop,
    })
}

/// `ow wait`, or an `ow run` that waits, whose output goes through a filter.
fn filtered_wait(pipeline: &[Command]) -> Option<Suggestion> {
    let (first, filters) = pipeline.split_first()?;
    let filter = last_filter(filters)?;
    let (name, arguments) = program(first)?;
    if !matches!(name, "ow" | "outwait") {
        return None;
    }
    let waits = match arguments.first()?.text.as_str() {
        "wait" => true,
        "run" => split_run(&arguments[1..]).0.iter().any(|word| {
            ["--wait", "--until", "--fail-on", "--stall"]
                .iter()
                .any(|flag| word.text.split('=').next() == Some(flag))
        }),
        _ => false,
    };
    waits.then(|| Suggestion {
        code: "filtered_wait",
        why: hides_exit_code(filter, "`ow`"),
        instead:
            "the same command without the pipe: `--tail N` limits the output, and `ow read ID \
                  --grep REGEX` searches it"
                .to_owned(),
        refuse: true,
    })
}

/// The command as arguments of `ow run`: variables set for it become `--env`.
fn as_arguments(command: &Command) -> String {
    let (variables, words) = split_variables(command);
    let mut text = String::new();
    for variable in variables {
        text.push_str("--env ");
        // Setting a variable doesn't split its value, but an argument is split.
        if !variable.expansions.is_empty() && rewrite::is_bare(&variable.raw) {
            text.extend(["\"", &variable.raw, "\""]);
        } else {
            text.push_str(&variable.raw);
        }
        text.push(' ');
    }
    text.push_str("--");
    // `ow run` refuses `timeout` before the command.
    let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
    let (start, end) = name::time_limit(&texts).unwrap_or_default();
    for word in words[..start].iter().chain(&words[end..]) {
        text.push(' ');
        text.push_str(&word.raw);
    }
    text
}

/// The variables set before a command, and the command.
fn split_variables(command: &Command) -> (&[Word], &[Word]) {
    let split = command
        .words
        .iter()
        .position(|word| !is_assignment(word))
        .unwrap_or(command.words.len());
    command.words.split_at(split)
}

/// Whether this builds or tests something: slow enough to matter, with an exit code that does.
fn is_build(name: &str, arguments: &[Word]) -> bool {
    let has = |flags: &[&str]| arguments.iter().any(|word| flags.contains(&&*word.text));
    let is_info = has(&INFO)
        || match name {
            // Prints its rules or what it would do.
            "make" | "gmake" => arguments.iter().any(|word| {
                ['n', 'p', 'q', 'v']
                    .iter()
                    .any(|flag| is_short_flag(&word.text, *flag))
            }),
            "ninja" | "go" => has(&["-n"]),
            "ctest" => has(&["-N"]),
            "gradle" | "gradlew" => has(&["-v", "-m", "--stop", "--status"]),
            "mvn" | "mvnw" | "tsc" => has(&["-v"]),
            "just" => has(&["-l", "--summary", "--show", "-s", "-n"]),
            "rustc" => arguments.iter().any(|word| {
                word.text.starts_with("--print")
                    || matches!(&*word.text, "--explain" | "-vV" | "help")
            }),
            _ => false,
        }
        || arguments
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
        | "phpunit" | "rustc" => true,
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
            .any(|arg| {
                arg.get_long() == Some(option)
                    && arg.get_action().takes_values()
                    // `--reap` or `--reap=5s`, but not `--reap 5s`.
                    && !arg.is_require_equals_set()
            })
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
            ..Command::default()
        });
    }
    if !matches!(name, "sh" | "bash" | "zsh" | "dash") {
        return None;
    }
    // Options end at the first other word: in `sh x.sh -c y`, `-c` belongs to the script.
    let mut at = 0;
    let mut has_script = false;
    while let Some(option) = arguments.get(at).map(|word| word.text.as_str()) {
        if option == "--" {
            at += 1;
            break;
        }
        if !option.starts_with(['-', '+']) {
            break;
        }
        has_script |= is_short_flag(option, 'c');
        let is_long = option.starts_with("--");
        // `-o pipefail`, `-O extglob`, `--rcfile file`.
        let takes_value = matches!(option, "--rcfile" | "--init-file")
            || (!is_long && option.contains(['o', 'O']));
        at += if takes_value { 2 } else { 1 };
    }
    let script = arguments.get(at).filter(|_| has_script)?;
    let items = shell::parse_inner(&script.text)?;
    Some((items, pipefail_option(&arguments[..at]).unwrap_or(false)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOREGROUND: Mode = Mode::Foreground(Some(Duration::from_secs(100)));

    fn suggest(line: &str) -> Vec<Suggestion> {
        super::suggest(line, FOREGROUND)
    }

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
            "until cat log | grep -q ok; do sleep 1; done",
            "while pgrep -f 'cargo build' >/dev/null || ! ls x.wasm >/dev/null 2>&1; do sleep 9; done",
            "n=0; while [ $n -lt 9 ]; do if pgrep -f x; then n=0; else n=$((n+1)); fi; sleep 5; done",
            "for i in 1 2; do if ! git diff --quiet -- a.md && ! pgrep -f x; then echo ok; break; fi; sleep 9; done",
            "m=$(stat -c %Y $f); for i in 1 2; do sleep 6; n=$(stat -c %Y $f); [ $n != $m ] && echo new && break; done",
            "while pgrep make; do date; sleep 5; done | tail -1",
            "while pgrep make; do date; sleep 5; done 2>&1; echo x > y",
            "while kill -0 $(cat pid); do sleep 1; done",
            "while ps aux | grep make | grep -v grep >/dev/null; do sleep 1; done",
            "systemctl status x; while pgrep make; do sleep 1; done",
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
            "sleep 60; cd /tmp/x; tail -5 run-*.log",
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
            "cd x && python3 -m pytest -q -p no:cacheprovider -n 4 2>&1 | tail -30",
            "pytest -n auto | tail",
            "cargo test 2>&1 | grep -E '^test ' | sort | uniq -c",
            "cargo test 2>&1 | grep -E error | sort -u | cut -c1-230 | head",
            "make | wc -l",
            "cargo test 2>&1 | grep -E 'Running|ok' | paste - - | column -t",
            "cargo test | tail > out.txt",
            "make | grep x | sort -u >> errs.txt; wc -l errs.txt",
            "tools/export.sh | tail",
            "rustc -O x.rs -o x 2>&1 | grep -A6 '^error' | head -15",
            "tools/build.sh 2>&1 | tail -5",
            "bash scripts/run-tests.sh | tail",
            "(tools/build.sh && tools/test.sh) 2>&1 | tail -40",
            "(cd app && make) | grep error",
            "cargo test | sed -n '/FAILED/p;1,20p'",
            "cargo test | sed 's/a/b/g' | awk '{print $1}'",
            "cargo test | grep -A 5 -E 'a|b' | tail -n 20",
            "(set -o pipefail; true); cargo test | tail",
            "cargo test | tail; echo 'PIPESTATUS'",
            "bash -c -e 'cargo test | tail'",
            "bash --norc -O extglob -c 'cargo test | tail'",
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
            "ow run --reap --wait make | tail",
        ] {
            assert_eq!(codes(line), ["filtered_wait"], "{line}");
        }
    }

    #[test]
    fn says_what_to_run_instead() {
        let suggestion = &suggest("RUST_LOG='a b' cargo test -p 'my app' 2>&1 | tail -20")[0];
        assert!(
            suggestion.instead.starts_with(
                "run `ow run --wait --tail 40 --timeout 100s --env RUST_LOG='a b' -- cargo \
                 test -p 'my app'` in place of the pipeline;"
            ),
            "{}",
            suggestion.instead
        );
        assert!(
            suggestion
                .instead
                .contains("`ow read cargo-test --grep REGEX`")
        );
        assert!(suggestion.why.contains("`tail`"), "{}", suggestion.why);
        assert!(
            suggest("./gradlew :app:test | tail")[0]
                .instead
                .contains("`ow read gradlew ")
        );
        for (line, part) in [
            (
                "cargo test 2>&1 | grep -o 'left: .*' | head -1",
                "--io pipes -- cargo test` in place of the pipeline; it keeps the exit code and all of the \
                 output; then `ow read cargo-test --max-bytes 0 | grep -o 'left: .*' | head -1` shows",
            ),
            // The limit would stop the job.
            (
                "timeout 600 cargo test | tail",
                "--timeout 100s -- cargo test` in place",
            ),
            (
                "env A=1 timeout $T make | tail",
                "--name make --wait --tail 40 --timeout 100s -- env A=1 make` in place",
            ),
            (
                "for f in a b; do OUT=$f cargo test | tail; done",
                "--env \"OUT=$f\" -- cargo test` in place of the pipeline, inside the loop",
            ),
            (
                "make | grep x | sort > \"$d/a b\"; wc -l \"$d/a b\"",
                "| grep x | sort > \"$d/a b\"` writes the same file",
            ),
            (
                "make | grep a; echo; make | grep b",
                "0 | grep a` shows the same part, and `ow read make --max-bytes 0 | grep b` shows",
            ),
            ("python3 -I -m unittest x | tail", "`ow read unittest "),
            ("./tools/run-tests.sh -v | tail", "`ow read run-tests "),
            (
                "(cd 'a b' && make) | tail",
                r"--name make --wait --tail 40 --timeout 100s -- bash -c 'cd '\''a b'\'' && make'`",
            ),
            (
                "while pgrep -f 'cargo test -p game'; do sleep 5; done",
                "`ow run -- cargo test -p game`: then `ow wait cargo-test` ",
            ),
            (
                "sleep 1; until grep -q ok x.log; do sleep 5; done",
                "run `ow wait --timeout 100s --file x.log --until 'ok'` in place of the loop",
            ),
            // The shell may put in something that changes the name.
            ("make $TARGET | tail", "`ow run --name make --wait"),
            (
                "while pgrep -f 'cargo (test|b)'; do sleep 5; done",
                "`ow run --name NAME -- COMMAND`",
            ),
        ] {
            let instead = &suggest(line)[0].instead;
            assert!(instead.contains(part), "{line}: {instead}");
        }
    }

    /// One refusal should be enough to get the whole line right.
    #[test]
    fn suggests_something_for_each_pipeline() {
        let of = |line: &str| {
            let suggestions = suggest(line).into_iter();
            suggestions.map(|s| s.instead).collect::<Vec<_>>()
        };
        let both = of("tools/build.sh | head -5 && tools/test.sh | sed 5q");
        assert_eq!(both.len(), 2, "{both:?}");
        assert!(both[0].contains("-- tools/build.sh`"), "{both:?}");
        assert!(both[1].contains("-- tools/test.sh`"), "{both:?}");
        assert_eq!(of("make | tail; make | head").len(), 1);
        // `ow read` must find the output of each.
        let runs = of("A=1 ./bench.sh | grep x; A=2 ./bench.sh | grep x; ./bench.sh | tail");
        assert_eq!(runs.len(), 3, "{runs:?}");
        assert!(runs[0].contains("`ow run --wait"), "{runs:?}");
        assert!(runs[0].contains("`ow read bench "), "{runs:?}");
        assert!(runs[1].contains("--name bench-b --wait"), "{runs:?}");
        assert!(runs[1].contains("`ow read bench-b "), "{runs:?}");
        assert!(runs[2].contains("--name bench-c --wait"), "{runs:?}");
        // The second run may give another result.
        assert_eq!(of("make | grep a; git pull; make | grep b").len(), 2);
        assert_eq!(
            of("while pgrep x; do sleep 5; done; sleep 9; cat y").len(),
            2
        );
        let waits = of("until test -s a; do sleep 5; done; until test -s b; do sleep 5; done");
        assert_eq!(waits.len(), 2);
        assert_eq!(of("sleep 9; cat x; sleep 9; cat y").len(), 1);
    }

    /// Only what can be followed at that point.
    #[test]
    fn refuses_only_what_has_a_replacement() {
        for (line, refuse) in [
            ("cargo test | tail", true),
            ("ow wait x | tail", true),
            ("sleep 9; ow status x", true),
            ("until ow status x | grep exited; do sleep 5; done", true),
            ("sleep 9; tail x.log", false),
            ("while pgrep -f 'cargo test'; do sleep 5; done", true),
            ("until grep -q ok x.log; do sleep 5; done", true),
            // No `ow wait` that is certain to end when they do.
            ("while pgrep rustc; do sleep 5; done", false),
            ("until [ -f done ]; do sleep 5; done", false),
            ("until tail -1 x.log | grep -q ok; do sleep 5; done", false),
        ] {
            assert_eq!(suggest(line)[0].refuse, refuse, "{line}");
        }
    }

    /// Just under the harness's limit, so that a build takes as few calls as possible.
    #[test]
    fn suggests_waits_within_the_shell_timeout() {
        for (shell, wait) in [(1, 1), (30, 25), (120, 100), (600, 580), (1800, 1780)] {
            let mode = Mode::within(Timeout::After(Duration::from_secs(shell)));
            assert_eq!(mode.limit(), format!("{wait}s"));
        }
        for line in [
            "cargo test | tail",
            "sleep 9; ow status x",
            "sleep 9; tail x.log",
            "until ow status x | grep exited; do sleep 5; done",
            "until grep -q ok x.log; do sleep 5; done",
            "while pgrep rustc; do sleep 5; done",
        ] {
            for (shell, wait) in [
                (Timeout::After(Duration::from_mins(30)), "1780s"),
                (Timeout::Never, "none"),
            ] {
                let (suggestions, line) = suggest_line(line, Mode::within(shell));
                let text = format!("{} {}", suggestions[0].instead, line.unwrap_or_default());
                assert!(text.contains(&format!("--timeout {wait}")), "{text}");
                assert!(!text.contains("100s"), "{text}");
            }
        }
    }

    /// Nothing does the same as such a loop, but it is of no use either.
    #[test]
    fn refuses_loops_that_never_end() {
        let line = "while pgrep -f 'cargo build' || ! ls a/*.wasm; do sleep 9; done";
        for (mode, limit) in [(FOREGROUND, "100s"), (Mode::Background, "none")] {
            let (suggestions, instead) = suggest_line(line, mode);
            let [suggestion] = suggestions.as_slice() else {
                panic!("{suggestions:?}");
            };
            assert!(suggestion.refuse, "{suggestion:?}");
            assert!(suggestion.why.contains("never ends"), "{suggestion:?}");
            let wait = format!("`ow wait --timeout {limit} --pid $(pgrep -f 'cargo build')`");
            assert!(suggestion.instead.contains(&wait), "{suggestion:?}");
            assert_eq!(instead, None);
        }
    }

    /// The agent goes on meanwhile, so waiting costs nothing, but a lost exit code does.
    #[test]
    fn lets_waits_in_the_background_pass() {
        for (line, refuse) in [
            ("cargo test | tail", true),
            ("ow wait x | tail", true),
            // May find its own shell, and then never ends.
            ("while pgrep -f 'cargo test'; do sleep 5; done", true),
            ("until grep -q ok x.log; do sleep 5; done", false),
            ("while kill -0 $PID; do sleep 5; done", false),
            ("until ow status x | grep exited; do sleep 5; done", false),
            ("sleep 9; ow status x", false),
        ] {
            let suggestion = &super::suggest(line, Mode::Background)[0];
            assert_eq!(suggestion.refuse, refuse, "{line}");
            if refuse {
                assert!(!suggestion.instead.contains("100s"), "{suggestion:?}");
            }
        }
        let line = |line| suggest_line(line, Mode::Background).1;
        let build = line("cargo test | tail").expect("a line");
        assert!(build.contains("--tail 0 --timeout none >"), "{build}");
        assert_eq!(
            line(
                "while pgrep -f x; do sleep 5; done; make | tail; until test -s x; do sleep 5; done"
            )
            .map(|line| line
                .starts_with("ow wait --timeout none --pid $(pgrep -f x); {")
                && line.ends_with("; until test -s x; do sleep 5; done")),
            Some(true)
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
            "cargo test | tail < x > out.txt",
            "cargo test | grep x > out.txt | tail",
            "ow run --name t -- make | tail > x",
            "make | awk '{print > \"f\"}'",
            "ow wait build | tee out.txt",
            "cargo test | sed -n '/FAILED/w failures.txt' && cat failures.txt",
            "cargo test | sed 's/a/b/w out.txt'",
            "cargo test | sed '1e date'",
            "cargo test | sed -f script.sed",
            "cargo test | awk '{print | \"sort\"}'",
            "cargo test | less -o log.txt",
            // The rest of the pipe has a purpose.
            "cargo test | tail -5 other.log",
            "cargo test | grep --silent ok && echo ok",
            "cargo test | grep ok > /dev/null && echo ok",
            "cargo build --message-format=json | jq .reason | head",
            "cargo test | grep -q 'result: ok' && echo ok",
            "cargo test | sort -o out.txt",
            "cargo test | uniq - out.txt",
            "(cd $x && make) | tail",
            "(make; echo done) | tail",
            "(make > log) | tail",
            "(set -o pipefail; make) > log",
            "set -o pipefail; (cd x && make) | tail",
            "(cd x && make) | tail & wait",
            // Not waited for.
            "sleep 60 & tail -5 build.log",
            "(sleep 60; echo x) & cat build.log",
            "while pgrep make; do sleep 5; done & ls",
            "cargo test | tail &",
            // The rest of the group, or the output of the loop, would be lost.
            "cargo test | { tail; cp a b; }",
            "cargo test | if grep x; then touch y; fi",
            "while pgrep make; do date; sleep 5; done > progress.txt",
            "while pgrep make; do date; sleep 5; done | tee progress.txt",
            // `--wait` belongs to the command.
            "ow run --reap docker compose up --wait | tail -1",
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
            "until cat request.json | curl -fsS --data-binary @- \"$url\"; do sleep 5; done",
            "until cat log | tee copy | grep -q ok; do sleep 5; done",
            "until grep -q \"$(curl -s x)\" log; do sleep 5; done",
            "while true; do cat x | ssh host sh && break; sleep 5; done",
            "until grep -q ok log; do echo go > trigger; sleep 5; done",
            "until echo x | nc host 80; do sleep 5; done",
            "sleep 10; cat request.json | curl -d @- localhost",
            "for f in *.log; do grep -q x \"$f\" && break; sleep 1; done",
            // Not the output of a command.
            "while [ -f /tmp/x.lock ]; do sleep 1; done",
            "until [ -e /tmp/x.sock ]; do sleep 1; done",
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

    #[test]
    fn leaves_other_waits_alone() {
        for line in [
            // Someone else writes it; there is no command to start.
            "until grep -q '## M10' PLAN.md; do sleep 5; done",
            "sleep 120; git status",
            "sleep 30; ls out",
            "sleep 900",
            "for i in 1 2 3; do n=$(curl -s x); [ $n = ok ] && break; sleep 5; done",
            "n=0; while [ $n -lt 3 ]; do if curl x; then n=9; fi; sleep 5; done",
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
        ] {
            assert_eq!(codes(line), Vec::<&str>::new(), "{line}");
        }
    }

    #[test]
    fn leaves_commands_that_only_print_alone() {
        for line in [
            // These start nothing slow.
            "rustc --print cfg | grep unix",
            "ninja -n | head",
            "./gradlew --stop | tail -1",
            "dotnet test --list-tests | grep x | wc -l",
            "cargo test | paste - other.txt",
            "tools/build.sh --help | head",
            "/usr/bin/test x | head",
            "cat tools/build.sh | head",
            "./tests/data.json | head",
            // Its output may be what the line is after.
            "cargo run -- list | head",
            "make -np | head",
            "pytest --fixtures | head",
            "command -v make | grep -q /usr/bin",
            "make help | head",
            "make -v | head -1",
            "pytest --collect-only -q | tail",
            "(set -o pipefail; cargo test | tail)",
            "cargo test | tail; echo 'x: '\"${PIPESTATUS[0]}\"",
            "cargo test | tail; (( PIPESTATUS[0] == 0 ))",
            "bash x.sh -c 'cargo test | tail'",
        ] {
            assert_eq!(codes(line), Vec::<&str>::new(), "{line}");
        }
    }
}
