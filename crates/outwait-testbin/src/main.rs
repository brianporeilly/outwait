//! A scriptable process for outwait's tests, so they never depend on real tools.
//!
//! Each argument is one step, run in order:
//!
//! | Step | Effect |
//! | --- | --- |
//! | `out:TEXT` | write `TEXT` and a newline to stdout, then flush |
//! | `err:TEXT` | write `TEXT` and a newline to stderr, then flush |
//! | `write:TEXT` | write `TEXT` to stdout without a newline (a prompt), then flush |
//! | `sleep:MS` | sleep for `MS` milliseconds |
//! | `alloc:MIB` | allocate `MIB` MiB, write to all of it and keep it until the end |
//! | `exit:CODE` | exit immediately with `CODE` (0 to 255) |
//! | `cwd:` | write the working directory and a newline to stdout |
//! | `env:NAME` | write the value of variable `NAME` (empty if unset) and a newline to stdout |
//! | `signal:NAME` | send itself `TERM`, `KILL`, `INT` or `HUP` |
//! | `ignore:NAME` | survive `TERM`, `INT` or `HUP` from now on (only `SIGKILL` ends it) |
//! | `bg:STEPS` | start a copy of itself running `STEPS` (separated by `,`) in the background, sharing stdout and stderr, and don't wait for it |
//! | `bg-quiet:STEPS` | the same, with stdin, stdout and stderr on `/dev/null` |
//! | `tty:` | write to stdout which of stdin, stdout and stderr are terminals and whether `/dev/tty` opens, as `in=BOOL out=BOOL err=BOOL ctl=BOOL`, and a newline |
//! | `setsid:` | start a new session (leave the process group) |
//! | `await:PATH` | wait until `PATH` exists (checking every 10 ms, failing after 60 s) |
//!
//! `TEXT` understands the escapes `\n`, `\r`, `\t`, `\e` (ESC, for color codes), `\\` and `\xHH`.
//! With no `exit` step the process exits with 0. An invalid step exits with 64 (`EX_USAGE`)
//! and a message on stderr, before any step runs.
//!
//! More steps (prompts, daemonizing children, signals) are added as tests need them.

use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;

use rustix::process::Signal;
use std::thread;
use std::time::Duration;

/// Exit status for an invalid script (`EX_USAGE` from `sysexits.h`).
const EXIT_USAGE: u8 = 64;

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Out(Vec<u8>),
    Write(Vec<u8>),
    Err(Vec<u8>),
    Sleep(Duration),
    Alloc(usize),
    Exit(u8),
    Cwd,
    Env(String),
    Signal(Signal),
    Ignore(i32),
    Background { steps: Vec<String>, quiet: bool },
    Setsid,
    Tty,
    Await(PathBuf),
}

fn main() -> ExitCode {
    let parsed: Result<Vec<Step>, String> = std::env::args()
        .skip(1)
        .map(|arg| parse_step(&arg))
        .collect();
    let steps = match parsed {
        Ok(steps) => steps,
        Err(message) => {
            eprintln!("outwait-testbin: {message}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    match run(&steps) {
        Ok(code) => ExitCode::from(code),
        // A closed pipe or similar is part of what tests may exercise; report it plainly.
        Err(error) => {
            eprintln!("outwait-testbin: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(steps: &[Step]) -> io::Result<u8> {
    let mut allocated = Vec::new();
    for step in steps {
        match step {
            // Not zeros, which the system could provide without using memory.
            Step::Alloc(mib) => allocated.push(std::hint::black_box(vec![1_u8; mib << 20])),
            Step::Out(text) => write_line(&mut io::stdout().lock(), text)?,
            Step::Write(text) => {
                let mut out = io::stdout().lock();
                out.write_all(text)?;
                out.flush()?;
            }
            Step::Err(text) => write_line(&mut io::stderr().lock(), text)?,
            Step::Sleep(duration) => thread::sleep(*duration),
            Step::Exit(code) => return Ok(*code),
            Step::Cwd => {
                let cwd = std::env::current_dir()?;
                write_line(&mut io::stdout().lock(), cwd.as_os_str().as_encoded_bytes())?;
            }
            Step::Env(name) => {
                let value = std::env::var_os(name).unwrap_or_default();
                write_line(&mut io::stdout().lock(), value.as_encoded_bytes())?;
            }
            Step::Signal(signal) => {
                rustix::process::kill_process(rustix::process::getpid(), *signal)?;
                // Delivery to ourselves is immediate for these signals; this is a backstop.
                thread::sleep(Duration::from_secs(10));
            }
            Step::Ignore(signal) => {
                // A registered handler replaces the default action (terminating); the flag
                // itself is never read.
                let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                signal_hook::flag::register(*signal, flag)?;
            }
            Step::Background { steps, quiet } => {
                let mut command = Command::new(std::env::current_exe()?);
                command.args(steps);
                if *quiet {
                    command
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                }
                // Not waited for: it is meant to outlive us.
                drop(command.spawn()?);
            }
            Step::Tty => {
                let text = format!(
                    "in={} out={} err={} ctl={}",
                    io::stdin().is_terminal(),
                    io::stdout().is_terminal(),
                    io::stderr().is_terminal(),
                    std::fs::File::open("/dev/tty").is_ok(),
                );
                write_line(&mut io::stdout().lock(), text.as_bytes())?;
            }
            Step::Setsid => {
                rustix::process::setsid()?;
            }
            Step::Await(path) => {
                let deadline = Instant::now() + Duration::from_secs(60);
                while !path.exists() {
                    if Instant::now() >= deadline {
                        return Err(io::Error::other(format!(
                            "{} never appeared",
                            path.display()
                        )));
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
    Ok(0)
}

fn write_line(out: &mut impl Write, text: &[u8]) -> io::Result<()> {
    out.write_all(text)?;
    out.write_all(b"\n")?;
    out.flush()
}

fn parse_step(arg: &str) -> Result<Step, String> {
    let (kind, value) = arg
        .split_once(':')
        .ok_or_else(|| format!("step `{arg}` has no `:`"))?;
    match kind {
        "out" => Ok(Step::Out(unescape(value)?)),
        "write" => Ok(Step::Write(unescape(value)?)),
        "err" => Ok(Step::Err(unescape(value)?)),
        "sleep" => value
            .parse()
            .map(|ms| Step::Sleep(Duration::from_millis(ms)))
            .map_err(|_| format!("`sleep:{value}` needs milliseconds")),
        "alloc" => value
            .parse()
            .map(Step::Alloc)
            .map_err(|_| format!("`alloc:{value}` needs a number of MiB")),
        "exit" => value
            .parse()
            .map(Step::Exit)
            .map_err(|_| format!("`exit:{value}` needs a code from 0 to 255")),
        "cwd" if value.is_empty() => Ok(Step::Cwd),
        "cwd" => Err("`cwd:` takes no value".to_owned()),
        "env" if !value.is_empty() => Ok(Step::Env(value.to_owned())),
        "env" => Err("`env:` needs a variable name".to_owned()),
        "signal" => match value {
            "TERM" => Ok(Step::Signal(Signal::TERM)),
            "KILL" => Ok(Step::Signal(Signal::KILL)),
            "INT" => Ok(Step::Signal(Signal::INT)),
            "HUP" => Ok(Step::Signal(Signal::HUP)),
            _ => Err(format!("`signal:{value}` needs TERM, KILL, INT or HUP")),
        },
        "ignore" => match value {
            "TERM" => Ok(Step::Ignore(signal_hook::consts::SIGTERM)),
            "INT" => Ok(Step::Ignore(signal_hook::consts::SIGINT)),
            "HUP" => Ok(Step::Ignore(signal_hook::consts::SIGHUP)),
            _ => Err(format!("`ignore:{value}` needs TERM, INT or HUP")),
        },
        "bg" | "bg-quiet" => {
            let steps: Vec<String> = value.split(',').map(str::to_owned).collect();
            for step in &steps {
                parse_step(step).map_err(|error| format!("in `{kind}:`: {error}"))?;
            }
            Ok(Step::Background {
                steps,
                quiet: kind == "bg-quiet",
            })
        }
        "setsid" if value.is_empty() => Ok(Step::Setsid),
        "setsid" => Err("`setsid:` takes no value".to_owned()),
        "tty" if value.is_empty() => Ok(Step::Tty),
        "tty" => Err("`tty:` takes no value".to_owned()),
        "await" if !value.is_empty() => Ok(Step::Await(value.into())),
        "await" => Err("`await:` needs a path".to_owned()),
        _ => Err(format!("unknown step `{kind}`")),
    }
}

fn unescape(text: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            let mut buf = [0; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            continue;
        }
        match chars.next() {
            Some('n') => out.push(b'\n'),
            Some('r') => out.push(b'\r'),
            Some('t') => out.push(b'\t'),
            Some('e') => out.push(0x1b),
            Some('\\') => out.push(b'\\'),
            Some('x') => {
                let hex: String = chars.by_ref().take(2).collect();
                let byte = u8::from_str_radix(&hex, 16)
                    .ok()
                    .filter(|_| hex.len() == 2)
                    .ok_or_else(|| format!("`\\x{hex}` needs two hex digits"))?;
                out.push(byte);
            }
            Some(other) => return Err(format!("unknown escape `\\{other}`")),
            None => return Err("trailing `\\`".to_owned()),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_each_step() {
        assert_eq!(parse_step("out:hi"), Ok(Step::Out(b"hi".to_vec())));
        assert_eq!(parse_step("write:a? "), Ok(Step::Write(b"a? ".to_vec())));
        assert_eq!(parse_step("err:"), Ok(Step::Err(Vec::new())));
        assert_eq!(
            parse_step("sleep:25"),
            Ok(Step::Sleep(Duration::from_millis(25)))
        );
        assert_eq!(parse_step("exit:3"), Ok(Step::Exit(3)));
        assert_eq!(parse_step("cwd:"), Ok(Step::Cwd));
        assert_eq!(parse_step("env:HOME"), Ok(Step::Env("HOME".into())));
        assert_eq!(parse_step("signal:TERM"), Ok(Step::Signal(Signal::TERM)));
        assert_eq!(
            parse_step("bg-quiet:sleep:5,out:x"),
            Ok(Step::Background {
                steps: vec!["sleep:5".into(), "out:x".into()],
                quiet: true
            })
        );
        assert_eq!(parse_step("setsid:"), Ok(Step::Setsid));
        assert_eq!(
            parse_step("ignore:TERM"),
            Ok(Step::Ignore(signal_hook::consts::SIGTERM))
        );
        assert_eq!(parse_step("await:/x"), Ok(Step::Await("/x".into())));
    }

    #[test]
    fn text_may_contain_colons() {
        assert_eq!(parse_step("out:a:b"), Ok(Step::Out(b"a:b".to_vec())));
    }

    #[test]
    fn rejects_bad_steps() {
        assert!(parse_step("out").is_err());
        assert!(parse_step("nope:1").is_err());
        assert!(parse_step("sleep:soon").is_err());
        assert!(parse_step("alloc:-1").is_err());
        assert!(parse_step("exit:256").is_err());
        assert!(parse_step("cwd:x").is_err());
        assert!(parse_step("env:").is_err());
        assert!(parse_step("signal:USR1").is_err());
        assert!(parse_step("bg:nope").is_err());
        assert!(parse_step("ignore:KILL").is_err());
        assert!(parse_step("setsid:x").is_err());
        assert!(parse_step("await:").is_err());
        assert!(parse_step("tty:x").is_err());
    }

    #[test]
    fn unescapes() {
        assert_eq!(
            unescape(r"\e[31mred\e[0m\r\t\\\x00\xff").as_deref(),
            Ok(&b"\x1b[31mred\x1b[0m\r\t\\\x00\xff"[..])
        );
        assert_eq!(unescape("héllo").as_deref(), Ok("héllo".as_bytes()));
    }

    #[test]
    fn rejects_bad_escapes() {
        assert!(unescape(r"\q").is_err());
        assert!(unescape("\\").is_err());
        assert!(unescape(r"\x4").is_err());
        assert!(unescape(r"\xzz").is_err());
    }
}
