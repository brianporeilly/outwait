//! `outwait suggest`.

use std::env;
use std::io::{self, Read, Write};
use std::time::Duration;

use clap::Args;
use serde::{Deserialize, Serialize};

use super::wait::{Timeout, parse_timeout};
use crate::Failure;
use crate::exit;
use crate::suggest::{Mode, Suggestion, suggest, suggest_line};

/// Says how long the harness lets a shell line run, when `--shell-timeout` doesn't.
const SHELL_TIMEOUT_ENV: &str = "OUTWAIT_SHELL_TIMEOUT";

const DEFAULT_SHELL_TIMEOUT: Duration = Duration::from_mins(2);

/// Say whether a shell line should use `ow` instead, why, and how.
///
/// Flags loops that wait for a local process or file, sleeping before a look at one, and builds,
/// tests and `ow wait` piped into a filter, which hides their exit code. Nothing is run. Exits
/// with 0 if there is nothing to suggest, and 1 if there is.
#[derive(Debug, Args)]
pub(crate) struct SuggestArgs {
    /// The shell line, as one argument.
    #[arg(
        value_name = "LINE",
        required_unless_present = "hook",
        allow_hyphen_values = true
    )]
    line: Option<String>,
    /// Act as an agent's pre-tool-use hook: read its JSON from stdin, check `tool_input.command`, and
    /// refuse with the reason on stderr and exit code 2. Lets a wait for something outside `ow` pass
    /// if no `ow wait` is certain to do the same.
    #[arg(long, conflicts_with_all = ["line", "json"])]
    hook: bool,
    /// The line will run in the background, and the agent is told when it ends: waiting is fine then.
    /// With `--hook`, `tool_input.run_in_background` says so.
    #[arg(long, conflicts_with = "hook")]
    background: bool,
    /// How long the harness lets a shell line run, or `none` for no limit [default:
    /// `OUTWAIT_SHELL_TIMEOUT`, or 2m]. Suggested waits end shortly before that.
    #[arg(long, value_name = "DURATION|none", value_parser = parse_timeout)]
    shell_timeout: Option<Timeout>,
    /// Print one JSON object.
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Debug, Serialize)]
struct Reply {
    v: u32,
    suggestions: Vec<Suggestion>,
    /// What to run in place of the line, without anything to refuse.
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<String>,
}

/// The part of a hook's input that matters here.
#[derive(Debug, Deserialize)]
struct HookInput {
    tool_input: ToolInput,
}

#[derive(Debug, Deserialize)]
struct ToolInput {
    command: Option<String>,
    run_in_background: Option<bool>,
}

fn mode(background: bool, shell_timeout: Option<Timeout>) -> Result<Mode, Failure> {
    if background {
        return Ok(Mode::Background);
    }
    let shell_timeout = match (shell_timeout, env::var(SHELL_TIMEOUT_ENV)) {
        (Some(timeout), _) => timeout,
        (None, Ok(text)) if !text.is_empty() => parse_timeout(&text)
            .map_err(|error| Failure::invalid_arguments(format!("{SHELL_TIMEOUT_ENV}: {error}")))?,
        _ => Timeout::After(DEFAULT_SHELL_TIMEOUT),
    };
    Ok(Mode::within(match shell_timeout {
        Timeout::After(limit) => Some(limit),
        Timeout::Never => None,
    }))
}

pub(crate) fn run(args: SuggestArgs) -> Result<u8, Failure> {
    let Some(line) = args.line else {
        return hook(args.shell_timeout);
    };
    let (suggestions, line) = suggest_line(&line, mode(args.background, args.shell_timeout)?);
    let code = if suggestions.is_empty() {
        exit::SUCCESS
    } else {
        exit::SUGGESTED
    };
    let mut out = io::stdout().lock();
    if args.json {
        let reply = Reply {
            v: 1,
            suggestions,
            line,
        };
        serde_json::to_writer(&mut out, &reply)?;
        writeln!(out)?;
    } else {
        print(&mut out, &suggestions)?;
    }
    Ok(code)
}

fn print(out: &mut impl Write, suggestions: &[Suggestion]) -> io::Result<()> {
    for suggestion in suggestions {
        writeln!(out, "{}\nInstead: {}.", suggestion.why, suggestion.instead)?;
    }
    Ok(())
}

/// Input it can't read is an error that doesn't refuse the call: a hook that breaks mustn't stop the
/// agent.
fn hook(shell_timeout: Option<Timeout>) -> Result<u8, Failure> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let input: HookInput = serde_json::from_str(&input)?;
    let mut suggestions = suggest(
        &input.tool_input.command.unwrap_or_default(),
        mode(
            input.tool_input.run_in_background.unwrap_or_default(),
            shell_timeout,
        )?,
    );
    suggestions.retain(|suggestion| suggestion.refuse);
    if suggestions.is_empty() {
        return Ok(exit::SUCCESS);
    }
    print(&mut io::stderr().lock(), &suggestions)?;
    Ok(exit::HOOK_REFUSES)
}
