//! The `ow wait` that does what a loop does.
//!
//! Only for loops that are understood in full. A hook refuses these, so a wrong translation would be
//! worse than none.

use regex::Regex;

use super::{is_assignment, is_short_flag, program};
use crate::shell::{Command, Item, Loop, Word};

/// A wait that takes the place of a loop.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Wait {
    /// The options of `ow wait`, without `--timeout`.
    pub(super) options: String,
    /// It ends when the loop would. Otherwise it may end earlier or later, so that a hook shouldn't
    /// insist on it.
    pub(super) exact: bool,
}

/// What ends a loop.
#[derive(Debug)]
enum End {
    /// Options of `ow wait` for a line in a file.
    Line(String),
    /// For a file with content.
    Content { file: String, exact: bool },
    /// For processes.
    Gone { pids: String, exact: bool },
    /// The loop has waited long enough.
    Limit,
}

/// Translates a loop: its items from its start to before its end.
pub(super) fn translate(items: &[Item]) -> Option<Wait> {
    let (Item::Loop(kind, _), items) = items.split_first()? else {
        return None;
    };
    let (condition, body) = parts(items)?;
    let mut ends = match kind {
        Loop::For => Vec::new(),
        _ if is_always(condition) => Vec::new(),
        Loop::While => condition_ends(condition, &Item::And, false)?,
        Loop::Until => condition_ends(condition, &Item::Or, true)?,
    };
    ends.extend(body_ends(body)?);
    combine(ends)
}

/// The condition and the body of a loop, if nothing in them is hard to follow.
fn parts(items: &[Item]) -> Option<(&[Item], &[Item])> {
    let simple = |item: &Item| match item {
        Item::Loop(..)
        | Item::LoopEnd
        | Item::Background
        | Item::SubshellStart
        | Item::SubshellEnd(..) => false,
        // A variable may hold what a check found.
        Item::Pipeline(pipeline) => !pipeline
            .iter()
            .flat_map(|c| &c.words)
            .any(|word| is_assignment(word) && !word.nested.is_empty()),
        _ => true,
    };
    let at = items.iter().position(|item| *item == Item::LoopBody)?;
    let (condition, body) = (&items[..at], &items[at + 1..]);
    condition
        .iter()
        .chain(body)
        .all(simple)
        .then_some((condition, body))
}

/// The `--pid` of `ow wait` for a loop that can't end, because it goes on as long as `pgrep -f` finds
/// something, whatever else it checks, and that finds the shell that runs the loop.
pub(super) fn endless(items: &[Item]) -> Option<String> {
    let (Item::Loop(kind, _), items) = items.split_first()? else {
        return None;
    };
    let (condition, body) = parts(items)?;
    // With the other joint, another check can end the loop.
    let (joint, when) = match kind {
        Loop::While => (Item::Or, false),
        Loop::Until => (Item::And, true),
        Loop::For => return None,
    };
    if condition.iter().chain(body).any(leaves) {
        return None;
    }
    let (checks, joints): (Vec<_>, Vec<_>) = condition
        .iter()
        .partition(|item| matches!(item, Item::Pipeline(_)));
    if joints.len() + 1 != checks.len() || joints.iter().any(|item| **item != joint) {
        return None;
    }
    checks.into_iter().find_map(|item| {
        let Item::Pipeline(pipeline) = item else {
            return None;
        };
        let [command] = pipeline.as_slice() else {
            return None;
        };
        if !finds_itself(command) {
            return None;
        }
        match end(pipeline, when)? {
            End::Gone { pids, .. } => Some(format!("--pid {pids}")),
            _ => None,
        }
    })
}

/// Whether a command is a `pgrep -f` that finds the shell that runs it, if that has the line as an
/// argument, as from most harnesses. `[a]b` doesn't find itself.
fn finds_itself(command: &Command) -> bool {
    let Some(("pgrep", [options @ .., pattern])) = program(command) else {
        return false;
    };
    options.iter().any(|word| is_short_flag(&word.text, 'f'))
        // The whole command line must match.
        && !options.iter().any(|word| is_short_flag(&word.text, 'x'))
        && pattern.expansions.is_empty()
        && !pattern.text.is_empty()
        && Regex::new(&pattern.text)
            .is_ok_and(|regex| regex.is_match(&format!("sh -c {} ;", pattern.raw)))
}

/// Joins what ends the loop, whichever is first, into one command.
fn combine(ends: Vec<End>) -> Option<Wait> {
    let (mut file, mut content, mut pids, mut all_exact) = (None, None, None, true);
    for end in ends {
        let (place, options, exact) = match end {
            End::Limit => continue,
            End::Line(options) => (&mut file, options, true),
            End::Content { file, exact } => (&mut content, format!("--file {file}"), exact),
            End::Gone { pids: list, exact } => (&mut pids, format!("--pid {list}"), exact),
        };
        if place.replace(options).is_some() {
            return None;
        }
        all_exact &= exact;
    }
    let options = match (file, content, pids) {
        (Some(file), None, Some(pids)) => format!("{file} {pids}"),
        (Some(one), None, None) | (None, Some(one), None) | (None, None, Some(one)) => one,
        _ => return None,
    };
    Some(Wait {
        options,
        exact: all_exact,
    })
}

/// Whether a condition is `true` or `:`.
fn is_always(condition: &[Item]) -> bool {
    let [Item::Pipeline(pipeline)] = condition else {
        return false;
    };
    let [command] = pipeline.as_slice() else {
        return false;
    };
    !command.negated && matches!(program(command), Some(("true" | ":", _)))
}

/// What ends a loop by its condition: checks joined by `joint`, each of which ends it if it turns
/// out as `when`.
fn condition_ends(condition: &[Item], joint: &Item, when: bool) -> Option<Vec<End>> {
    condition
        .iter()
        .enumerate()
        .filter_map(|(at, item)| match item {
            Item::Pipeline(pipeline) if at % 2 == 0 => Some(end(pipeline, when)),
            item if at % 2 == 1 && item == joint => None,
            _ => Some(None),
        })
        .collect()
}

/// What ends a loop by `break` or `exit` in its body.
fn body_ends(mut body: &[Item]) -> Option<Vec<End>> {
    let mut ends = Vec::new();
    while let Some((item, rest)) = body.split_first() {
        match item {
            Item::If => {
                let [Item::Pipeline(check), Item::Then, then @ ..] = rest else {
                    return None;
                };
                let fi = then.iter().position(|item| *item == Item::Fi)?;
                let (last, before) = then[..fi].split_last()?;
                if !leaves(last) || !before.iter().all(only_tells) {
                    return None;
                }
                ends.push(end(check, true)?);
                body = &then[fi + 1..];
            }
            Item::Pipeline(check) => match rest {
                [Item::Or, last, after @ ..] => {
                    if !leaves(last) || matches!(after.first(), Some(Item::And | Item::Or)) {
                        return None;
                    }
                    ends.push(end(check, false)?);
                    body = after;
                }
                [Item::And, ..] => {
                    let mut after = rest;
                    loop {
                        let [Item::And, next, others @ ..] = after else {
                            return None;
                        };
                        after = others;
                        if leaves(next) {
                            break;
                        }
                        if !only_tells(next) {
                            return None;
                        }
                    }
                    if matches!(after.first(), Some(Item::And | Item::Or)) {
                        return None;
                    }
                    ends.push(end(check, true)?);
                    body = after;
                }
                _ if leaves(item) => return None,
                _ => body = rest,
            },
            _ => return None,
        }
    }
    Some(ends)
}

/// Whether an item is `break` or `exit`.
fn leaves(item: &Item) -> bool {
    let Item::Pipeline(pipeline) = item else {
        return false;
    };
    let [command] = pipeline.as_slice() else {
        return false;
    };
    matches!(program(command), Some(("break" | "exit" | "return", _)))
}

/// Whether an item only prints something.
fn only_tells(item: &Item) -> bool {
    let Item::Pipeline(pipeline) = item else {
        return false;
    };
    pipeline.iter().all(|command| {
        matches!(
            program(command),
            Some(("echo" | "printf" | "date" | "tail" | "cat", _))
        )
    })
}

/// What a check waits for, if the loop ends when it turns out as `when`.
fn end(pipeline: &[Command], when: bool) -> Option<End> {
    let (first, rest) = pipeline.split_first()?;
    let when = when != first.negated;
    if pipeline.iter().any(|command| command.redirected) {
        return None;
    }
    let (name, arguments) = program(first)?;
    if let [filter] = rest {
        // `cat log | grep -q x`
        let [file] = arguments else { return None };
        return (name == "cat" && when)
            .then(|| line(filter, Some(file)))
            .flatten();
    }
    if !rest.is_empty() {
        return None;
    }
    match name {
        "test" | "[" | "[[" => {
            let words = match arguments.split_last() {
                Some((last, before)) if name != "test" && last.text.starts_with(']') => before,
                _ => arguments,
            };
            tested(words, when)
        }
        _ if when => line(first, None),
        "kill" => {
            let (signal, pids) = arguments.split_first()?;
            (signal.text == "-0").then(|| gone(pids)).flatten()
        }
        "ps" => {
            let (option, pids) = arguments.split_first()?;
            (option.text == "-p").then(|| gone(pids)).flatten()
        }
        "pgrep" => found(arguments),
        _ => None,
    }
}

/// The end for `test` with these arguments.
fn tested(words: &[Word], when: bool) -> Option<End> {
    match words {
        [not, words @ ..] if not.text == "!" => tested(words, !when),
        [operator, operand] => match (operator.text.as_str(), when) {
            ("-s", true) => Some(End::Content {
                file: file(operand)?,
                exact: true,
            }),
            // The file may stay empty.
            ("-f" | "-e", true) => Some(End::Content {
                file: file(operand)?,
                exact: false,
            }),
            // `[ -n "$(pgrep x)" ]`
            ("-n", false) | ("-z", true) => {
                let [nested] = operand.nested.as_slice() else {
                    return None;
                };
                let [Item::Pipeline(pipeline)] = nested.as_slice() else {
                    return None;
                };
                let [command] = pipeline.as_slice() else {
                    return None;
                };
                match program(command)? {
                    ("pgrep", arguments) if !command.redirected => found(arguments),
                    _ => None,
                }
            }
            _ => None,
        },
        [_, operator, _] if words.iter().all(|word| word.nested.is_empty()) => {
            matches!(&*operator.text, "-gt" | "-ge" | "-lt" | "-le" | "-eq").then_some(End::Limit)
        }
        _ => None,
    }
}

/// The end for processes with these pids.
fn gone(pids: &[Word]) -> Option<End> {
    let is_pid = |word: &Word| {
        word.text.starts_with('$')
            || (!word.text.is_empty() && word.text.bytes().all(|b| b.is_ascii_digit()))
    };
    let raw: Vec<&str> = pids.iter().map(|word| word.raw.as_str()).collect();
    (!pids.is_empty() && pids.iter().all(is_pid)).then(|| End::Gone {
        pids: raw.join(" "),
        exact: true,
    })
}

/// The end for what `pgrep` finds with these arguments.
fn found(arguments: &[Word]) -> Option<End> {
    let (pattern, options) = arguments.split_last()?;
    if pattern.text.starts_with('-') || !pattern.nested.is_empty() {
        return None;
    }
    let mut flags = String::new();
    for option in options {
        let letters = option.text.strip_prefix('-')?;
        // `-a` and `-l` print names too, which aren't pids.
        flags.extend(letters.chars().filter(|c| !"al".contains(*c)));
    }
    if !flags.chars().all(|c| "fx".contains(c)) {
        return None;
    }
    let exact = flags.contains('f');
    if !flags.is_empty() {
        flags.insert_str(0, " -");
    }
    Some(End::Gone {
        pids: format!("$(pgrep{flags} {})", pattern.raw),
        // Of a name such as `rustc`, new ones may start all the time.
        exact,
    })
}

/// The end for a `grep` that finds a line in a file, or in what `input` has.
fn line(command: &Command, input: Option<&Word>) -> Option<End> {
    let (name, arguments) = program(command)?;
    let mut syntax = match name {
        "grep" => Syntax::Basic,
        "egrep" => Syntax::Extended,
        "fgrep" => Syntax::Fixed,
        "rg" => Syntax::Own,
        _ => return None,
    };
    if command.redirected || (input.is_some() && command.negated) {
        return None;
    }
    let (options, operands): (Vec<&Word>, Vec<&Word>) = arguments
        .iter()
        .partition(|word| word.text.starts_with('-'));
    let mut ignore_case = false;
    for option in options {
        let text = option.text.as_str();
        ignore_case |= is_short_flag(text, 'i');
        if name == "grep" && is_short_flag(text, 'E') {
            syntax = Syntax::Extended;
        }
        if is_short_flag(text, 'F') {
            syntax = Syntax::Fixed;
        }
        let known = if name == "rg" { "qiFN" } else { "qsiEFahn" };
        let letters = text.strip_prefix('-')?;
        if letters.is_empty() || !letters.chars().all(|c| known.contains(c)) {
            return None;
        }
    }
    let (pattern, input) = match (operands.as_slice(), input) {
        ([pattern, file], None) => (pattern, *file),
        ([pattern], Some(file)) => (pattern, file),
        _ => return None,
    };
    if !pattern.expansions.is_empty() || !pattern.nested.is_empty() {
        return None;
    }
    let mut regex = to_regex(&pattern.text, syntax)?;
    if ignore_case {
        regex.insert_str(0, "(?i)");
    }
    let quoted = regex.replace('\'', r"'\''");
    Some(End::Line(format!(
        "--file {} --until '{quoted}'",
        file(input)?
    )))
}

/// A file as written, if it is only one.
fn file(word: &Word) -> Option<String> {
    let quoted = word.raw.starts_with(['"', '\'']);
    let many = word.text.contains(['*', '?', '[', '{']) && !quoted && word.expansions.is_empty();
    let is_file = !word.text.is_empty() && !word.text.starts_with('-');
    (is_file && !many && word.nested.is_empty()).then(|| word.raw.clone())
}

/// How a pattern is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Syntax {
    /// `grep`
    Basic,
    /// `grep -E`
    Extended,
    /// `grep -F`
    Fixed,
    /// The one that `ow` uses.
    Own,
}

/// The same pattern for `ow`; `None` if that isn't certain.
fn to_regex(pattern: &str, syntax: Syntax) -> Option<String> {
    let regex = match syntax {
        Syntax::Fixed => regex::escape(pattern),
        Syntax::Own => pattern.to_owned(),
        Syntax::Basic | Syntax::Extended => from_grep(pattern, syntax == Syntax::Basic)?,
    };
    let usable = !regex.is_empty() && !regex.starts_with('-') && !regex.contains('\n');
    (usable && Regex::new(&regex).is_ok()).then_some(regex)
}

fn from_grep(pattern: &str, basic: bool) -> Option<String> {
    let mut regex = String::new();
    let mut rest = pattern;
    // Whether an alternative starts here.
    let mut start = true;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        let ends = |rest: &str| {
            let after = if basic { [r"\|", r"\)"] } else { ["|", ")"] };
            rest.is_empty() || after.iter().any(|end| rest.starts_with(end))
        };
        let mut starts_next = false;
        match c {
            '\\' => {
                let escaped = rest.chars().next()?;
                rest = &rest[escaped.len_utf8()..];
                match escaped {
                    '|' | '(' if basic => {
                        regex.push(escaped);
                        starts_next = true;
                    }
                    ')' | '+' | '?' if basic => regex.push(escaped),
                    // Counts and back-references.
                    '{' | '}' if basic => return None,
                    'b' | 'B' | 'w' | 'W' | 's' | 'S' => regex.extend(['\\', escaped]),
                    _ if escaped.is_ascii_punctuation() && !"<>`'".contains(escaped) => {
                        regex.push_str(&regex::escape(escaped.encode_utf8(&mut [0; 4])));
                    }
                    _ => return None,
                }
            }
            '[' => {
                // A `]` that comes first belongs to the set.
                let first = usize::from(rest.starts_with('^'));
                let first = first + usize::from(rest[first..].starts_with(']'));
                let end = first + rest[first..].find(']')?;
                let set = &rest[..end];
                if ["\\", "[", "&&", "--", "~~"]
                    .iter()
                    .any(|s| set.contains(s))
                    || first > 1
                {
                    return None;
                }
                regex.extend(["[", set, "]"]);
                rest = &rest[end + 1..];
            }
            // `grep` may take them literally elsewhere.
            '^' if start => {
                regex.push(c);
                starts_next = true;
            }
            '$' if ends(rest) => regex.push(c),
            '+' | '?' | '|' | '(' | ')' | '{' | '}' if basic => regex.extend(['\\', c]),
            '^' | '$' | '{' | '}' => return None,
            '*' | '+' | '?' if start => return None,
            '|' | '(' => {
                regex.push(c);
                starts_next = true;
            }
            _ => regex.push(c),
        }
        start = starts_next;
    }
    Some(regex)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::parse;

    fn wait(line: &str) -> Option<Wait> {
        let items = parse(line).expect("a line that can be read");
        let start = items
            .iter()
            .position(|item| matches!(item, Item::Loop(..)))?;
        let end = items.iter().rposition(|item| *item == Item::LoopEnd)?;
        translate(&items[start..end])
    }

    #[test]
    fn translates_loops() {
        for (line, options) in [
            (
                "until grep -q 'test result' /tmp/x.log; do sleep 9; done",
                "--file /tmp/x.log --until 'test result'",
            ),
            (
                r#"while ! grep -qE "^(ok|FAIL)" "$LOG" 2>/dev/null; do sleep 1; done"#,
                r#"--file "$LOG" --until '^(ok|FAIL)'"#,
            ),
            (
                r"until grep -qi 'done (1)\|EXIT=' x; do echo .; sleep 1; done",
                r"--file x --until '(?i)done \(1\)|EXIT='",
            ),
            (
                "for i in $(seq 60); do grep -qF 'a.b' x && echo ok && break; sleep 5; done",
                r"--file x --until 'a\.b'",
            ),
            (
                "while true; do if cat x | grep -q ok; then echo y; break; fi; sleep 3; done",
                "--file x --until 'ok'",
            ),
            (
                "until grep -q ok x || [ $i -gt 60 ]; do i=$((i+1)); sleep 1; done",
                "--file x --until 'ok'",
            ),
            (
                "until grep -q ok x || ! pgrep -f 'make a'; do sleep 1; done",
                "--file x --until 'ok' --pid $(pgrep -f 'make a')",
            ),
            (
                "while kill -0 $PID 2>/dev/null && ! grep -q ok x; do sleep 1; done",
                "--file x --until 'ok' --pid $PID",
            ),
            ("while kill -0 12 13; do sleep 1; done", "--pid 12 13"),
            ("while ps -p $P >/dev/null; do sleep 1; done", "--pid $P"),
            (
                "for i in 1 2; do kill -0 $P || break; tail -1 x; sleep 5; done",
                "--pid $P",
            ),
            (
                "until ! pgrep -af 'make a' >/dev/null; do sleep 1; done",
                "--pid $(pgrep -f 'make a')",
            ),
            (
                r#"while [ -n "$(pgrep -f a)" ]; do sleep 2; done"#,
                "--pid $(pgrep -f a)",
            ),
            ("until [ -s out.json ]; do sleep 1; done", "--file out.json"),
            ("while [[ ! -s out ]]; do sleep 1; done", "--file out"),
        ] {
            let wait = wait(line);
            let expected = Wait {
                options: options.to_owned(),
                exact: true,
            };
            assert_eq!(wait, Some(expected), "{line}");
        }
        for line in [
            "while [ ! -f done ]; do sleep 2; done",
            "while pgrep rustc; do sleep 2; done",
        ] {
            assert!(!wait(line).expect(line).exact, "{line}");
        }
    }

    #[test]
    fn finds_loops_that_cannot_end() {
        let endless = |line: &str| {
            let items = parse(line).expect("a line that can be read");
            let end = items.iter().rposition(|item| *item == Item::LoopEnd);
            endless(&items[..end.expect("a loop")])
        };
        for line in [
            "while pgrep -f 'make a' >/dev/null || ! ls /x/*/a >/dev/null; do sleep 9; done",
            "while ! test -s x || pgrep -f 'make a'; do sleep 9; done",
            "until [ -s x ] && ! pgrep -f 'make a'; do echo .; sleep 9; done",
            "until ! pgrep -f 'make a' && [ -s x ] && [ -s y ]; do sleep 9; done",
            "until ! pgrep -af 'make a'; do sleep 9; done",
        ] {
            let pids = endless(line);
            assert_eq!(
                pids.as_deref(),
                Some("--pid $(pgrep -f 'make a')"),
                "{line}"
            );
        }
        for line in [
            // Something else can end them.
            "while pgrep -f 'make a' && ! test -s x; do sleep 9; done",
            "until [ -s x ] || ! pgrep -f 'make a'; do sleep 9; done",
            "while pgrep -f a || ! test -s x; do [ $i -gt 9 ] && break; sleep 9; done",
            "for i in 1 2; do pgrep -f a || ls x || break; sleep 9; done",
            // Not certain to find the shell.
            "while pgrep -f 'make [a]' || ! test -s x; do sleep 9; done",
            "while pgrep -f '^make a' || ! test -s x; do sleep 9; done",
            "while pgrep -f 'make a$' || ! test -s x; do sleep 9; done",
            "while pgrep -f \"$JOB\" || ! test -s x; do sleep 9; done",
            "while pgrep -fx 'make a' || ! test -s x; do sleep 9; done",
            "while pgrep -f a | grep -qv $$ || ! test -s x; do sleep 9; done",
            "while pgrep make || ! test -s x; do sleep 9; done",
            // Waits for it to start.
            "until pgrep -f a && test -s x; do sleep 9; done",
        ] {
            assert_eq!(endless(line), None, "{line}");
        }
    }

    #[test]
    fn leaves_other_loops() {
        for line in [
            // The other way around.
            "while grep -q busy x; do sleep 1; done",
            "until pgrep -f a; do sleep 1; done",
            "until kill -0 1; do sleep 1; done",
            "while [ -s x ]; do sleep 1; done",
            "until ! grep -q ok x; do sleep 1; done",
            "for i in 1 2; do grep -q ok x || break; sleep 1; done",
            "for i in 1 2; do if pgrep -f a; then echo; else break; fi; sleep 1; done",
            // All must be so.
            "until grep -q ok x && ! pgrep -f a; do sleep 1; done",
            "while ! grep -q ok x || pgrep -f a; do sleep 1; done",
            "until grep -q a x || grep -q b y; do sleep 1; done",
            "for i in 1 2; do grep -q a x && grep -q b y && break; sleep 1; done",
            // Not the same.
            "until grep -qv ok x; do sleep 1; done",
            "until grep -q ok *.log; do sleep 1; done",
            r#"until grep -q "$X" x; do sleep 1; done"#,
            r"until grep -q 'a\{2\}' x; do sleep 1; done",
            r"until grep -q '\<a' x; do sleep 1; done",
            "until tail -1 x | grep -q ok; do sleep 1; done",
            "until [ -s x ] || ! pgrep -f a; do sleep 1; done",
            "while pgrep -c a; do sleep 1; done",
            "while pgrep -u me a; do sleep 1; done",
            "while true; do n=$(wc -l x); [ $n -gt 5 ] && break; grep -q a x && break; sleep 1; done",
            "while true; do sleep 1; break; done",
        ] {
            assert_eq!(wait(line), None, "{line}");
        }
    }
}
