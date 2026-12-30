//! Names jobs after their command
//! ([ADR 0027](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0027-jobs-are-named-after-their-command.md)).
//!
//! Arguments can hold secrets, so only the program and a known kind of subcommand, task or script
//! gets into a name. If an option isn't known, its value could be taken for one of these, so the name is
//! then just the program.
//!
//! Also finds `timeout` before the command, which `ow run` refuses
//! ([ADR 0028](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0028-refuse-timeout-as-the-command.md)).

use outwait_core::job::validate_name;

use crate::shell::{self, Item};

/// Longest name made from a command.
const MAX_LEN: usize = 40;

/// How deep `sh -c` may nest.
const MAX_DEPTH: usize = 4;

/// Options that may come before an operand.
struct Options {
    /// Without a value.
    flags: &'static [&'static str],
    /// With a value: the next word, or attached as in `-n5` and `--adjustment=5`.
    valued: &'static [&'static str],
}

const NONE: Options = Options {
    flags: &[],
    valued: &[],
};

/// A program that runs the command in its arguments.
struct Wrapper {
    program: &'static str,
    /// Such as `run` in `uv run`.
    subcommand: Option<&'static str>,
    options: Options,
    /// How many operands come before the command.
    operands: usize,
}

const fn wrapper(
    program: &'static str,
    flags: &'static [&'static str],
    valued: &'static [&'static str],
    operands: usize,
) -> Wrapper {
    Wrapper {
        program,
        subcommand: None,
        options: Options { flags, valued },
        operands,
    }
}

const fn runner(
    program: &'static str,
    subcommand: &'static str,
    flags: &'static [&'static str],
    valued: &'static [&'static str],
) -> Wrapper {
    Wrapper {
        program,
        subcommand: Some(subcommand),
        options: Options { flags, valued },
        operands: 0,
    }
}

const WRAPPERS: [Wrapper; 18] = [
    wrapper(
        "env",
        &["-i", "-", "--ignore-environment"],
        &["-u", "--unset", "-C", "--chdir"],
        0,
    ),
    wrapper("nohup", &[], &[], 0),
    wrapper("setsid", &["-w", "--wait", "-f", "--fork"], &[], 0),
    wrapper("exec", &[], &[], 0),
    wrapper("command", &[], &[], 0),
    wrapper("nice", &[], &["-n", "--adjustment"], 0),
    wrapper(
        "ionice",
        &["-t"],
        &["-c", "-n", "--class", "--classdata"],
        0,
    ),
    wrapper("time", &["-p", "-v", "-l"], &["-f", "-o"], 0),
    wrapper("caffeinate", &["-d", "-i", "-m", "-s", "-u"], &["-t"], 0),
    wrapper(
        "sudo",
        &[
            "-n",
            "-E",
            "-H",
            "-b",
            "--preserve-env",
            "--non-interactive",
        ],
        &["-u", "--user", "-g", "--group"],
        0,
    ),
    wrapper(
        "stdbuf",
        &[],
        &["-i", "-o", "-e", "--input", "--output", "--error"],
        0,
    ),
    wrapper("xvfb-run", &["-a", "--auto-servernum"], &[], 0),
    wrapper(
        "timeout",
        &["--preserve-status", "--foreground", "-v", "--verbose"],
        &["-s", "--signal", "-k", "--kill-after"],
        1,
    ),
    wrapper(
        "gtimeout",
        &["--preserve-status", "--foreground", "-v", "--verbose"],
        &["-s", "--signal", "-k", "--kill-after"],
        1,
    ),
    runner(
        "uv",
        "run",
        &[
            "--frozen",
            "--locked",
            "--no-sync",
            "--all-extras",
            "--isolated",
            "-q",
        ],
        &[
            "--with",
            "--extra",
            "--group",
            "-p",
            "--python",
            "--directory",
            "--project",
        ],
    ),
    runner("poetry", "run", &[], &[]),
    runner("pipenv", "run", &[], &[]),
    runner("bundle", "exec", &[], &[]),
];

/// The endings of scripts that aren't part of a name.
const SCRIPT_ENDINGS: [&str; 13] = [
    ".sh", ".bash", ".zsh", ".py", ".js", ".mjs", ".cjs", ".ts", ".tsx", ".rb", ".pl", ".exe",
    ".php",
];

/// A name for a job that runs `command`: the program, with its subcommand or task if that is known.
pub(crate) fn of(command: &[&str]) -> String {
    let name = parts(command, 0).unwrap_or_else(|| "job".to_owned());
    clean(&name)
        .filter(|name| validate_name(name).is_ok())
        .unwrap_or_else(|| "job".to_owned())
}

/// Whether `name` is that of a shell, which says nothing about the job.
pub(crate) fn is_shell(name: &str) -> bool {
    matches!(name, "sh" | "bash" | "zsh" | "dash" | "ksh")
}

/// Where `timeout`, with its options and limit, is in a command: from the first index up to the second. It may
/// be behind other wrappers, as in `env A=1 timeout 60 make`. `None` without one, or if it sets no limit.
pub(crate) fn time_limit(command: &[&str]) -> Option<(usize, usize)> {
    let mut rest = command;
    loop {
        let (first, arguments) = rest.split_first()?;
        let program = file_stem(first)?;
        let inner = unwrapped(program, arguments)??;
        let (start, end) = (command.len() - rest.len(), command.len() - inner.len());
        if matches!(program, "timeout" | "gtimeout") {
            // 0 means no limit.
            let limit = command[end - 1].trim_end_matches(['s', 'm', 'h', 'd']);
            return (limit.parse() != Ok(0.0)).then_some((start, end));
        }
        rest = inner;
    }
}

/// The name before characters that names can't have are replaced.
fn parts(command: &[&str], depth: usize) -> Option<String> {
    let (first, arguments) = command.split_first()?;
    let program = file_stem(first)?;
    if let Some(inner) = unwrapped(program, arguments) {
        return Some(match inner {
            Some(inner) => parts(inner, depth).unwrap_or_else(|| program.to_owned()),
            None => program.to_owned(),
        });
    }
    if is_shell(program) {
        let inner = in_shell(arguments, depth);
        return Some(inner.unwrap_or_else(|| program.to_owned()));
    }
    // `python3.12` is `python`, in what it takes.
    let kind = if program.starts_with("python") {
        "python"
    } else {
        program
    };
    if let Some(script) = script_or_package(kind, arguments) {
        return Some(script.to_owned());
    }
    Some(match task(kind, arguments) {
        Some(task) => format!("{program}-{task}"),
        None => program.to_owned(),
    })
}

/// The command that a wrapper runs: `None` if `program` isn't one, `Some(None)` if it isn't clear which
/// command that is.
#[expect(
    clippy::option_option,
    reason = "not a wrapper, or not clear what it runs"
)]
fn unwrapped<'a>(program: &str, arguments: &'a [&'a str]) -> Option<Option<&'a [&'a str]>> {
    let wrapper = WRAPPERS.iter().find(|wrapper| {
        let starts = |subcommand| arguments.first() == Some(&subcommand);
        wrapper.program == program && wrapper.subcommand.is_none_or(starts)
    })?;
    let mut rest = &arguments[usize::from(wrapper.subcommand.is_some())..];
    let inner = || {
        rest = operands(rest, &wrapper.options)?.get(wrapper.operands..)?;
        if program == "env" {
            let command = rest.iter().position(|word| !word.contains('='))?;
            rest = &rest[command..];
        }
        (!rest.is_empty()).then_some(rest)
    };
    Some({ inner }())
}

/// The arguments from the first operand on. `None` if there is an option that isn't in `options`.
fn operands<'a>(mut arguments: &'a [&'a str], options: &Options) -> Option<&'a [&'a str]> {
    while let Some(word) = arguments.first() {
        let used = if *word == "--" {
            return Some(&arguments[1..]);
        } else if options.flags.contains(word) {
            1
        } else if !word.starts_with('-') {
            break;
        } else if options.valued.contains(word) {
            2
        } else if options.valued.iter().any(|option| {
            word.strip_prefix(option)
                .is_some_and(|value| !option.starts_with("--") || value.starts_with('='))
        }) {
            1
        } else {
            return None;
        };
        arguments = arguments.get(used..)?;
    }
    Some(arguments)
}

/// The name for `sh SCRIPT` or `sh -c COMMAND`.
fn in_shell(arguments: &[&str], depth: usize) -> Option<String> {
    let mut rest = arguments;
    let mut is_command = false;
    while let Some(flags) = rest
        .first()
        .and_then(|word| word.strip_prefix(['-', '+']))
        .filter(|flags| *flags != "-")
    {
        if !flags.bytes().all(|b| b"ceuxlivo".contains(&b)) {
            return None;
        }
        is_command |= flags.contains('c');
        // `-o pipefail`
        rest = rest.get(1 + usize::from(flags.contains('o'))..)?;
    }
    let (script, after) = rest.split_first()?;
    if !is_command {
        return file_stem(script).map(Into::into);
    }
    if depth >= MAX_DEPTH {
        return None;
    }
    let items = shell::parse_inner(script)?;
    let [Item::Pipeline(pipeline)] = items.as_slice() else {
        return None;
    };
    let [command] = pipeline.as_slice() else {
        return None;
    };
    let words: Vec<&str> = command
        .words
        .iter()
        .map(|word| word.text.as_str())
        .skip_while(|word| is_assignment(word))
        .collect();
    if words == ["exec", "$@"] {
        // The first one is `$0`.
        return parts(after.get(1..)?, depth + 1);
    }
    parts(&words, depth + 1)
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

/// The script, module or package that an interpreter or `npx` runs.
fn script_or_package<'a>(program: &str, arguments: &'a [&'a str]) -> Option<&'a str> {
    let options = match program {
        "python" => {
            let flags = Options {
                flags: &[
                    "-u", "-I", "-B", "-O", "-OO", "-s", "-S", "-E", "-q", "-v", "-b", "-P",
                ],
                valued: &["-W", "-X"],
            };
            // `-m` ends the options, as a script does.
            let module = arguments.iter().position(|word| *word == "-m");
            if let Some(at) = module
                && operands(&arguments[..at], &flags).is_some_and(<[_]>::is_empty)
            {
                return arguments.get(at + 1).copied().filter(|name| is_plain(name));
            }
            flags
        }
        "node" | "ruby" | "perl" | "php" | "tsx" | "ts-node" => NONE,
        "npx" | "bunx" => Options {
            flags: &["-y", "--yes", "-q", "--quiet", "--no-install"],
            valued: &["-p", "--package"],
        },
        _ => return None,
    };
    let first = operands(arguments, &options)?.first()?;
    if matches!(program, "npx" | "bunx") {
        // `@scope/package@1.2`
        let name = first.rsplit('/').next()?;
        return name.split('@').next().filter(|name| is_plain(name));
    }
    file_stem(first)
}

/// The subcommand or task, if `program` is known to have one.
fn task<'a>(program: &str, arguments: &'a [&'a str]) -> Option<&'a str> {
    let known: &[&str] = match program {
        "make" | "gmake" | "ninja" | "just" | "task" => {
            let options = if program == "just" {
                Options {
                    flags: &["-q", "--quiet", "-v", "--verbose"],
                    valued: &["-f", "--justfile", "-d", "--working-directory"],
                }
            } else {
                Options {
                    flags: &[
                        "-j",
                        "-k",
                        "-s",
                        "-B",
                        "-i",
                        "-v",
                        "--silent",
                        "--keep-going",
                    ],
                    valued: &[
                        "-C",
                        "-f",
                        "-j",
                        "-l",
                        "-o",
                        "--directory",
                        "--file",
                        "--jobs",
                    ],
                }
            };
            let operands = attached_jobs(arguments, &options)?;
            let target = operands.iter().find(|word| !word.contains('='))?;
            return is_plain(target).then_some(target);
        }
        "npm" | "pnpm" | "yarn" | "bun" | "deno" => return package_task(program, arguments),
        "gradle" | "gradlew" | "mvn" | "mvnw" => {
            let tasks = [
                "build", "test", "check", "assemble", "compile", "package", "verify", "install",
            ];
            return arguments.iter().find(|word| tasks.contains(word)).copied();
        }
        "cmake" => {
            let does = |option| arguments.contains(&option);
            return ["--build", "--install"]
                .into_iter()
                .find(|option| does(option))
                .map(|option| &option[2..]);
        }
        "cargo" => &[
            "build", "test", "check", "clippy", "nextest", "bench", "doc", "install", "run", "fmt",
            "publish", "update", "fetch", "audit", "deny", "miri",
        ],
        "go" => &["build", "test", "vet", "install", "run", "generate", "mod"],
        "docker" | "podman" | "docker-compose" | "podman-compose" => &[
            "build", "buildx", "compose", "run", "pull", "push", "up", "exec", "logs",
        ],
        "bazel" | "bazelisk" | "dotnet" | "swift" | "zig" | "mix" | "flutter" | "dart"
        | "meson" => &[
            "build", "test", "compile", "analyze", "run", "publish", "restore",
        ],
        "terraform" | "tofu" => &["init", "plan", "apply", "destroy"],
        "kubectl" => &["apply", "rollout", "wait", "logs"],
        "helm" => &["install", "upgrade"],
        "git" => &["clone", "fetch", "pull", "push", "bisect", "gc"],
        "pip" | "pip3" | "uv" | "poetry" | "pipenv" | "conda" | "mamba" | "brew" | "apt"
        | "apt-get" | "bundle" | "rustup" | "gem" | "composer" => &[
            "install", "sync", "lock", "build", "download", "update", "upgrade", "create",
            "publish", "pip",
        ],
        _ => return None,
    };
    let first = arguments
        .iter()
        .find(|word| !word.starts_with(['-', '+']))
        .copied()?;
    let first = match (program, first) {
        ("cargo", "b") => "build",
        ("cargo", "t") => "test",
        ("cargo", "c") => "check",
        ("cargo", "r") => "run",
        _ => first,
    };
    known.contains(&first).then_some(first)
}

/// [`operands`] for `make` and the like: the number after `-j` may be left out, or be a word of its own.
fn attached_jobs<'a>(arguments: &'a [&'a str], options: &Options) -> Option<&'a [&'a str]> {
    let mut rest = operands(arguments, options)?;
    while rest
        .first()
        .is_some_and(|word| word.bytes().all(|b| b.is_ascii_digit()))
    {
        rest = operands(&rest[1..], options)?;
    }
    Some(rest)
}

/// The script of `npm run SCRIPT`, or another known subcommand.
fn package_task<'a>(program: &str, arguments: &'a [&'a str]) -> Option<&'a str> {
    let options = Options {
        flags: &[
            "-s",
            "--silent",
            "-q",
            "--quiet",
            "-r",
            "--recursive",
            "--if-present",
            "--workspaces",
            "-A",
            "--allow-all",
        ],
        valued: &[
            "--prefix",
            "-w",
            "--workspace",
            "-C",
            "--dir",
            "--cwd",
            "--filter",
        ],
    };
    let (first, rest) = operands(arguments, &options)?.split_first()?;
    match *first {
        "run" | "run-script" | "task" => {
            let script = operands(rest, &options)?.first()?;
            // `bun run` and `deno run` also take files.
            if program == "deno" || SCRIPT_ENDINGS.iter().any(|end| script.ends_with(end)) {
                return file_stem(script);
            }
            is_plain(script).then_some(script)
        }
        "t" => Some("test"),
        "i" => Some("install"),
        "test" | "ci" | "install" | "build" | "lint" | "add" | "publish" | "exec" | "dlx" => {
            Some(first)
        }
        _ => None,
    }
}

/// The file name of a program or script, without the ending of a script.
fn file_stem(path: &str) -> Option<&str> {
    let name = path.rsplit('/').next().filter(|_| is_plain(path))?;
    let stem = SCRIPT_ENDINGS
        .iter()
        .find_map(|ending| name.strip_suffix(ending));
    stem.or(Some(name)).filter(|name| !name.is_empty())
}

/// Whether a word is a name or path, and not something that a shell would have replaced or a URL, which can hold
/// a password.
fn is_plain(word: &str) -> bool {
    !word.is_empty()
        && !word.starts_with('-')
        && !word.contains("://")
        && !word.contains(['$', '`', '*', '?', '=', '@', ' ', '\n'])
}

/// The name with `-` for characters that names can't have, and not too long.
fn clean(name: &str) -> Option<String> {
    let mut clean = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || (matches!(c, '_' | '.') && !clean.is_empty()) {
            clean.push(c);
        } else if !clean.is_empty() && !clean.ends_with('-') {
            clean.push('-');
        }
        if clean.len() == MAX_LEN {
            break;
        }
    }
    let clean = clean.trim_end_matches(['-', '.', '_']);
    (!clean.is_empty()).then(|| clean.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The name for a line, split at spaces; `|` stands for a space inside a word.
    fn name(line: &str) -> String {
        let words: Vec<String> = line.split(' ').map(|word| word.replace('|', " ")).collect();
        of(&words.iter().map(String::as_str).collect::<Vec<_>>())
    }

    #[test]
    fn programs_with_their_subcommand_or_task() {
        for (line, expected) in [
            ("cargo test -p core", "cargo-test"),
            ("cargo +nightly t", "cargo-test"),
            ("cargo frobnicate", "cargo"),
            ("/usr/bin/go test ./...", "go-test"),
            ("make", "make"),
            ("make -j8 -C sub CC=clang release", "make-release"),
            ("make -j 8 all", "make-all"),
            ("make build/app.o", "make-build-app.o"),
            ("just ci", "just-ci"),
            ("npm run build", "npm-build"),
            ("npm run test:unit -- --watch", "npm-test-unit"),
            ("npm --prefix web t", "npm-test"),
            ("pnpm --filter=web run -s lint", "pnpm-lint"),
            ("bun run scripts/gen.ts", "bun-gen"),
            ("deno task dev", "deno-dev"),
            ("./gradlew :app:x clean build", "gradlew-build"),
            ("cmake --build out", "cmake-build"),
            ("docker compose up", "docker-compose"),
            ("podman build -t x .", "podman-build"),
            ("terraform -chdir=infra plan", "terraform-plan"),
            ("pytest -q tests", "pytest"),
            ("sleep 60", "sleep"),
        ] {
            assert_eq!(name(line), expected, "{line}");
        }
    }

    #[test]
    fn scripts_modules_and_packages() {
        for (line, expected) in [
            ("python3 -m pytest -q", "pytest"),
            ("python3.12 -I -X dev -m http.server", "http.server"),
            ("python3 tools/train.py --token x", "train"),
            ("python3 -c print(1)", "python3"),
            ("python3 -", "python3"),
            ("node server.js", "server"),
            ("npx vitest run", "vitest"),
            ("npx -y @scope/pkg@1.2 x", "pkg"),
            ("./scripts/run-tests.sh -v", "run-tests"),
            ("bash scripts/ci.sh", "ci"),
        ] {
            assert_eq!(name(line), expected, "{line}");
        }
    }

    #[test]
    fn looks_through_wrappers_and_plain_shell_commands() {
        for (line, expected) in [
            ("env -u X A=1 nice -n 5 make lint", "make-lint"),
            ("timeout -s KILL -k5 10m cargo test", "cargo-test"),
            ("stdbuf -oL ./run.sh", "run"),
            ("sudo -u alice make", "make"),
            ("uv run --with x pytest", "pytest"),
            ("uv sync", "uv-sync"),
            ("bundle exec rspec", "rspec"),
            ("sh -c cargo|test|2>&1", "cargo-test"),
            ("bash -eo pipefail -c A=1|npm|run|build", "npm-build"),
            ("bash -lc sh|-c|make", "make"),
            ("sh -c exec|\"$@\"|2>&1 sh cargo test", "cargo-test"),
            // Not a single plain command.
            ("sh -c cd|app|&&|make", "sh"),
            ("bash -c for|x|in|1;|do|make;|done", "bash"),
            ("sh -c $CMD", "sh"),
            ("sh", "sh"),
        ] {
            assert_eq!(name(line), expected, "{line}");
        }
    }

    /// Arguments that could be secrets, where a value may be taken for something else.
    #[test]
    fn never_uses_other_arguments() {
        for (line, expected) in [
            ("sudo --unknown s3cret make", "sudo"),
            ("env --unknown s3cret make", "env"),
            ("env TOKEN=s3cret", "env"),
            ("timeout", "timeout"),
            ("make --unknown s3cret", "make"),
            ("make TOKEN=s3cret", "make"),
            ("npm --token s3cret run build", "npm"),
            ("npm run --token s3cret", "npm"),
            ("npm login s3cret", "npm"),
            ("just --set token s3cret", "just"),
            ("python3 --unknown s3cret x.py", "python3"),
            ("python3 --unknown s3cret -m pytest", "python3"),
            ("node -e s3cret", "node"),
            ("npx --token s3cret pkg", "npx"),
            ("bash --rcfile s3cret x", "bash"),
            ("cargo login s3cret", "cargo"),
            ("git clone https://u:s3cret@host/x", "git-clone"),
            ("deno run https://u:s3cret@host/x.ts", "deno"),
            ("curl -H Authorization:s3cret x", "curl"),
            ("sh -c TOKEN=s3cret|make", "make"),
        ] {
            assert_eq!(name(line), expected, "{line}");
        }
    }

    #[test]
    fn finds_timeout_before_the_command() {
        for (line, expected) in [
            ("timeout 60 make", Some((0, 2))),
            (
                "/usr/bin/timeout -k 5 --signal=INT 10m make x",
                Some((0, 5)),
            ),
            ("env A=1 nice timeout 60 timeout 5 make", Some((3, 5))),
            ("gtimeout 1.5h make", Some((0, 2))),
            ("timeout 60 sh -c make", Some((0, 2))),
            ("make", None),
            ("make timeout 60", None),
            ("pytest --timeout 60", None),
            ("sh -c timeout|60|make", None),
            ("timeout 0 make", None),
            ("timeout 0s make", None),
            ("timeout --help", None),
            ("timeout 60", None),
            ("timeout --unknown 60 make", None),
            ("env", None),
        ] {
            let words: Vec<String> = line.split(' ').map(|word| word.replace('|', " ")).collect();
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            assert_eq!(time_limit(&words), expected, "{line}");
        }
    }

    #[test]
    fn names_are_always_valid() {
        for line in ["", "[ x", "/", "...", "é", "-x", "_x", "a|b"] {
            let name = name(line);
            assert!(validate_name(&name).is_ok(), "{line}: {name}");
        }
        assert_eq!(of(&[]), "job");
        assert_eq!(of(&["my_tool-1.2"]), "my_tool-1.2");
        assert_eq!(of(&[&"x".repeat(100)]).len(), MAX_LEN);
    }
}
