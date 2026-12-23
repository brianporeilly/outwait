//! Reads a shell line well enough to see which commands it runs, for [`crate::suggest`].
//!
//! This is not a shell: it finds commands, pipelines and loops in common POSIX and Bash syntax.
//! What it can't make sense of gives `None`, and callers then have nothing to say.

/// A word of a command.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Word {
    /// As written, with its quotes.
    pub(crate) raw: String,
    /// Without quotes. Variables and substitutions stay as written.
    pub(crate) text: String,
    /// The scripts in its command substitutions.
    pub(crate) nested: Vec<Vec<Item>>,
    /// Its variables and substitutions, as written: what starts with `$` or a backquote.
    pub(crate) expansions: Vec<String>,
}

/// One command of a pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Command {
    /// Without redirections.
    pub(crate) words: Vec<Word>,
    /// Whether `!` is before it.
    pub(crate) negated: bool,
    /// Whether it reads its input from somewhere or writes to a file, or starts a group, loop or
    /// `if` in a pipe, which does more than this command. Joining outputs (`2>&1`) and
    /// `/dev/null` don't count.
    pub(crate) redirected: bool,
    /// Whether its output goes to `/dev/null`.
    pub(crate) discards: bool,
    /// `> file` or `>> file` as written, if that is all that redirects it.
    pub(crate) output: Option<String>,
}

/// How a loop starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Loop {
    While,
    Until,
    For,
}

/// A script as a flat list, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Item {
    /// Commands joined by `|`. One that belongs to a compound command, as in `done | tail`
    /// or `done > file`, has no words.
    Pipeline(Vec<Command>),
    /// `while`, `until` or `for`; what follows is its condition, then its body.
    Loop(Loop),
    /// `do`: the loop's condition ends and its body starts.
    LoopBody,
    /// `done`.
    LoopEnd,
    /// `if` or `elif`; what follows is its condition.
    If,
    /// `then`.
    Then,
    /// `else`.
    Else,
    /// `fi`.
    Fi,
    /// `&&` between the pipelines before and after it.
    And,
    /// `||`.
    Or,
    /// `&` after what comes before it.
    Background,
    /// `(`: a subshell starts.
    SubshellStart,
    /// `)`, with the script of the subshell as written. One that belongs to a `case` pattern has no script.
    SubshellEnd(String),
}

/// How deep substitutions may nest.
const MAX_DEPTH: usize = 8;

/// Reads a script.
pub(crate) fn parse(script: &str) -> Option<Vec<Item>> {
    parse_nested(script, 0)
}

fn parse_nested(script: &str, depth: usize) -> Option<Vec<Item>> {
    if depth > MAX_DEPTH {
        return None;
    }
    let mut parser = Parser {
        rest: script,
        depth,
        items: Vec::new(),
        pipeline: Vec::new(),
        command: Command::default(),
        heredocs: Vec::new(),
        fd: None,
        subshells: Vec::new(),
    };
    parser.run()?;
    Some(parser.items)
}

struct Parser<'a> {
    rest: &'a str,
    depth: usize,
    items: Vec<Item>,
    pipeline: Vec<Command>,
    command: Command,
    /// Delimiters of here-documents that start on the next line, and whether their lines may be
    /// indented with tabs.
    heredocs: Vec<(String, bool)>,
    /// The number just before a redirection, as in `2>file`.
    fd: Option<String>,
    /// What follows each open `(`.
    subshells: Vec<&'a str>,
}

impl<'a> Parser<'a> {
    fn eat(&mut self, prefix: &str) -> bool {
        match self.rest.strip_prefix(prefix) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn next(&mut self) -> Option<char> {
        let c = self.rest.chars().next()?;
        self.rest = &self.rest[c.len_utf8()..];
        Some(c)
    }

    fn run(&mut self) -> Option<()> {
        loop {
            self.skip_blanks();
            if self.rest.is_empty() {
                self.end_pipeline();
                // A here-document without its text is cut off.
                return self.heredocs.is_empty().then_some(());
            }
            if self.eat("\n") {
                // After a `|` the pipeline goes on in the next line.
                let goes_on = !self.pipeline.is_empty() && self.command.words.is_empty();
                if !goes_on {
                    self.end_pipeline();
                }
                self.skip_heredocs()?;
            } else if self.rest.starts_with('#') {
                self.rest = &self.rest[self.rest.find('\n').unwrap_or(self.rest.len())..];
            } else if self.rest.starts_with(['<', '>']) || self.rest.starts_with("&>") {
                self.redirection()?;
            } else if self.eat("&&") {
                self.end_pipeline();
                self.items.push(Item::And);
            } else if self.eat("||") {
                self.end_pipeline();
                self.items.push(Item::Or);
            } else if self.eat("|&") || self.eat("|") {
                self.end_command();
            } else if self.eat(";") {
                self.end_pipeline();
            } else if self.eat("&") {
                self.end_pipeline();
                self.items.push(Item::Background);
            } else if self.eat("(") {
                self.end_pipeline();
                self.items.push(Item::SubshellStart);
                self.subshells.push(self.rest);
            } else if self.eat(")") {
                self.end_pipeline();
                let start = self.subshells.pop().unwrap_or(self.rest);
                let script = start[..start.len() - self.rest.len()].trim_end_matches(')');
                self.items.push(Item::SubshellEnd(script.trim().to_owned()));
            } else {
                let word = self.word()?;
                // `2>file`: the number belongs to the redirection.
                let is_fd = !word.raw.is_empty() && word.raw.bytes().all(|b| b.is_ascii_digit());
                if is_fd && self.rest.starts_with(['<', '>']) {
                    self.fd = Some(word.raw);
                } else {
                    self.push(word);
                }
            }
        }
    }

    fn skip_blanks(&mut self) {
        loop {
            self.rest = self.rest.trim_start_matches([' ', '\t', '\r']);
            if !self.eat("\\\n") {
                return;
            }
        }
    }

    /// Adds a word, unless it is a keyword where a command may start.
    fn push(&mut self, word: Word) {
        if self.command.words.is_empty() {
            if !self.pipeline.is_empty()
                && matches!(&*word.raw, "{" | "if" | "while" | "until" | "for")
            {
                self.command.redirected = true;
            }
            match word.raw.as_str() {
                "while" | "until" | "for" => {
                    self.items.push(Item::Loop(match word.raw.as_str() {
                        "while" => Loop::While,
                        "until" => Loop::Until,
                        _ => Loop::For,
                    }));
                    // `for x in ...` runs no command of its own; `for` stays as its name.
                    if word.raw != "for" {
                        return;
                    }
                }
                "do" => return self.items.push(Item::LoopBody),
                "done" => return self.items.push(Item::LoopEnd),
                "if" | "elif" => return self.items.push(Item::If),
                "then" => return self.items.push(Item::Then),
                "fi" => return self.items.push(Item::Fi),
                "else" => return self.items.push(Item::Else),
                "!" => {
                    self.command.negated = !self.command.negated;
                    return;
                }
                "{" | "}" | "time" => return,
                _ => {}
            }
        }
        self.command.words.push(word);
    }

    fn end_command(&mut self) {
        self.pipeline.push(std::mem::take(&mut self.command));
    }

    fn end_pipeline(&mut self) {
        self.end_command();
        let pipeline = std::mem::take(&mut self.pipeline);
        if pipeline
            .iter()
            .any(|command| !command.words.is_empty() || command.redirected)
        {
            self.items.push(Item::Pipeline(pipeline));
        }
    }

    fn redirection(&mut self) -> Option<()> {
        let fd = self.fd.take();
        if self.eat("<<<") {
            self.command.redirected = true;
            self.skip_blanks();
            return self.word().map(drop);
        }
        if self.eat("<<") {
            self.command.redirected = true;
            let tabs = self.eat("-");
            self.skip_blanks();
            let delimiter = self.word()?.text;
            self.heredocs.push((delimiter, tabs));
            return Some(());
        }
        if self.eat("<(") || self.eat(">(") {
            self.command.redirected = true;
            return self.until_paren().map(drop);
        }
        // The longest first.
        for operator in ["&>>", "&>", ">>", ">&", ">|", "<&", "<>", ">", "<"] {
            if self.eat(operator) {
                self.skip_blanks();
                let Word {
                    text: target, raw, ..
                } = self.word()?;
                let is_fd = operator.ends_with('&')
                    && target.bytes().all(|b| b.is_ascii_digit() || b == b'-');
                let is_null = target == "/dev/null";
                let writes =
                    matches!(operator, ">" | ">>") && fd.as_ref().is_none_or(|fd| fd == "1");
                if !is_fd && !is_null {
                    self.command.output =
                        (writes && !self.command.redirected).then(|| format!("{operator} {raw}"));
                    self.command.redirected = true;
                }
                let is_stdout = !operator.starts_with('<') && fd.is_none_or(|fd| fd == "1");
                self.command.discards |= is_null && is_stdout;
                return Some(());
            }
        }
        None
    }

    fn skip_heredocs(&mut self) -> Option<()> {
        for (delimiter, tabs) in std::mem::take(&mut self.heredocs) {
            loop {
                if self.rest.is_empty() {
                    return None;
                }
                let (line, rest) = self.rest.split_once('\n').unwrap_or((self.rest, ""));
                self.rest = rest;
                let line = if tabs {
                    line.trim_start_matches('\t')
                } else {
                    line
                };
                if line == delimiter {
                    break;
                }
            }
        }
        Some(())
    }

    /// Reads a word; `None` if there is none, or a quote or bracket isn't closed.
    fn word(&mut self) -> Option<Word> {
        let start = self.rest;
        let mut word = Word::default();
        while let Some(c) = self.rest.chars().next() {
            match c {
                ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | '<' | '>' | '(' | ')' => break,
                '\'' => {
                    self.next();
                    let end = self.rest.find('\'')?;
                    word.text.push_str(&self.rest[..end]);
                    self.rest = &self.rest[end + 1..];
                }
                '"' => {
                    self.next();
                    loop {
                        match self.rest.chars().next()? {
                            '"' => {
                                self.next();
                                break;
                            }
                            '\\' => {
                                self.next();
                                let escaped = self.next()?;
                                if !matches!(escaped, '"' | '\\' | '$' | '`' | '\n') {
                                    word.text.push('\\');
                                }
                                if escaped != '\n' {
                                    word.text.push(escaped);
                                }
                            }
                            '$' | '`' => self.expansion(&mut word)?,
                            _ => word.text.extend(self.next()),
                        }
                    }
                }
                '\\' => {
                    self.next();
                    match self.next()? {
                        '\n' => {}
                        escaped => word.text.push(escaped),
                    }
                }
                '$' | '`' => self.expansion(&mut word)?,
                _ => word.text.extend(self.next()),
            }
        }
        start[..start.len() - self.rest.len()].clone_into(&mut word.raw);
        (!word.raw.is_empty()).then_some(word)
    }

    /// Reads what starts with `$` or a backquote into `word`, as written.
    fn expansion(&mut self, word: &mut Word) -> Option<()> {
        let start = self.rest;
        if self.eat("$((") {
            // Arithmetic: up to the parenthesis that closes the outer one.
            self.until_paren()?;
            self.eat(")").then_some(())?;
        } else if self.eat("$(") {
            let script = self.until_paren()?;
            word.nested.push(parse_nested(script, self.depth + 1)?);
        } else if self.eat("${") {
            let end = self.rest.find('}')?;
            self.rest = &self.rest[end + 1..];
        } else if self.eat("`") {
            let end = self.rest.find('`')?;
            word.nested
                .push(parse_nested(&self.rest[..end], self.depth + 1)?);
            self.rest = &self.rest[end + 1..];
        } else {
            self.next();
            let name = |c: char| c.is_ascii_alphanumeric() || c == '_';
            self.rest = self.rest.trim_start_matches(name);
        }
        let written = &start[..start.len() - self.rest.len()];
        word.text.push_str(written);
        word.expansions.push(written.to_owned());
        Some(())
    }

    /// Reads up to the `)` that closes one already read, and returns what is before it.
    fn until_paren(&mut self) -> Option<&'a str> {
        let start = self.rest;
        let mut open = 1;
        while open > 0 {
            match self.next()? {
                '(' => open += 1,
                ')' => open -= 1,
                '\\' => drop(self.next()?),
                '\'' => self.rest = &self.rest[self.rest.find('\'')? + 1..],
                '"' => loop {
                    match self.next()? {
                        '"' => break,
                        '\\' => drop(self.next()?),
                        _ => {}
                    }
                },
                _ => {}
            }
        }
        Some(&start[..start.len() - self.rest.len() - 1])
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// Items as text: commands with `,` between words, pipes as `|`, loops as `[` and `]`.
    fn show(script: &str) -> Option<String> {
        let items = parse(script)?;
        let items: Vec<String> = items
            .iter()
            .map(|item| match item {
                Item::Loop(_) => "[".to_owned(),
                Item::LoopBody => "do".to_owned(),
                Item::LoopEnd => "]".to_owned(),
                Item::If => "if".to_owned(),
                Item::Then => "then".to_owned(),
                Item::Else => "else".to_owned(),
                Item::Fi => "fi".to_owned(),
                Item::And => "&&".to_owned(),
                Item::Or => "||".to_owned(),
                Item::Background => "&".to_owned(),
                Item::SubshellStart => "(".to_owned(),
                Item::SubshellEnd(_) => ")".to_owned(),
                Item::Pipeline(commands) => {
                    let commands: Vec<String> = commands
                        .iter()
                        .map(|command| {
                            let words: Vec<&str> = command
                                .words
                                .iter()
                                .map(|word| word.text.as_str())
                                .collect();
                            words.join(",")
                        })
                        .collect();
                    commands.join("|")
                }
            })
            .collect();
        Some(items.join(" ; "))
    }

    #[test]
    fn finds_commands_and_pipelines() {
        for (script, expected) in [
            ("cd a && b -c 2>&1 | tail -5", "cd,a ; && ; b,-c|tail,-5"),
            ("a 2>/dev/null >>x &>y <z | b", "a|b"),
            ("a |& b; c & d", "a|b ; c ; & ; d"),
            ("a 'x | y' \"z; $V\" e\\ f", "a,x | y,z; $V,e f"),
            ("a \\\n  b # c | d\ne", "a,b ; e"),
            ("(a; b) | c", "( ; a ; b ; ) ; |c"),
            ("a <<'E' | b\nx | y\nE\nc", "a|b ; c"),
            ("a <<-E\n\tx\n\tE\nc", "a ; c"),
            ("a <<< 'x' | b", "a|b"),
            ("diff <(a | b) c", "diff,c"),
            ("echo 5 2 >x", "echo,5,2"),
            ("a $((1 + (2))) ${B:-c d}", "a,$((1 + (2))),${B:-c d}"),
            ("until a; do b; done | c", "[ ; a ; do ; b ; ] ; |c"),
            ("for i in 1 2; do a; done", "[ ; for,i,in,1,2 ; do ; a ; ]"),
            ("if ! a; then b; fi", "if ; a ; then ; b ; fi"),
            ("a |\n\n # c\n b\nc", "a|b ; c"),
            ("a <<E |\nx\nE\nb", "a|b"),
        ] {
            assert_eq!(show(script).as_deref(), Some(expected), "{script}");
        }
    }

    #[test]
    fn keeps_raw_words_and_nested_scripts() {
        let items = parse("x=\"$(a | b)\" c 'd e'").unwrap();
        let Item::Pipeline(commands) = &items[0] else {
            panic!("{items:?}")
        };
        let words = &commands[0].words;
        assert_eq!(words[0].nested, [parse("a | b").unwrap()]);
        assert_eq!(words[2].raw, "'d e'");
    }

    #[test]
    fn tells_which_commands_are_redirected() {
        for (script, expected) in [
            ("a 2>&1", false),
            ("a >&2 2>/dev/null </dev/null", false),
            ("a < x", true),
            ("a 2>x", true),
            ("a &>x", true),
            ("a <<E\nE", true),
            ("a <<< x", true),
            ("a <(b)", true),
        ] {
            let items = parse(script).unwrap();
            let Item::Pipeline(commands) = &items[0] else {
                panic!("{items:?}")
            };
            assert_eq!(commands[0].redirected, expected, "{script}");
        }
        for (script, expected) in [
            ("a >/dev/null", true),
            ("a 1>/dev/null", true),
            ("a &>/dev/null", true),
            ("a 2>/dev/null", false),
            ("a </dev/null", false),
        ] {
            let items = parse(script).unwrap();
            let Item::Pipeline(commands) = &items[0] else {
                panic!("{items:?}")
            };
            assert_eq!(commands[0].discards, expected, "{script}");
        }
    }

    #[test]
    fn gives_up_on_what_is_cut_off() {
        for script in [
            "a 'b", "a \"b", "a $(b", "a `b", "a ${b", "a <<E\nx", "a >", "a \\",
        ] {
            assert_eq!(show(script), None, "{script}");
        }
    }

    proptest! {
        #[test]
        fn never_panics(script in "[a-z '\"\\\\$`(){}<>|&;#\né=0-9]{0,60}") {
            let _ = parse(&script);
        }
    }
}
