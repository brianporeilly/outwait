//! Searching a job's output for lines that match a regular expression, with the lines around
//! them (`read --grep`).

use std::collections::VecDeque;
use std::path::Path;

use regex::Regex;

use crate::log::LogError;
use crate::normalize::{Options, normalize};
use crate::view::{Line, Range, Step, Streams, walk};

/// What to look for.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Query {
    /// Lines match in their [normalized](crate::normalize) form, without color and uncut.
    pub pattern: Regex,
    /// How many lines before each match to include.
    pub before: usize,
    /// How many lines after each match to include.
    pub after: usize,
    /// Which matches: all, or the first or last so many.
    pub range: Range,
    /// Which output to search; context comes from it too.
    pub streams: Streams,
    /// Stop after about this many bytes of returned lines (0: no limit).
    pub max_bytes: usize,
}

impl Query {
    /// Every line of both streams that matches `pattern`, without context or limit.
    #[must_use]
    pub fn new(pattern: Regex) -> Self {
        Self {
            pattern,
            before: 0,
            after: 0,
            range: Range::All,
            streams: Streams::Both,
            max_bytes: 0,
        }
    }
}

/// A line that [`search`] returns.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Hit {
    /// The line.
    pub line: Line,
    /// It matches, rather than being context.
    pub matched: bool,
    /// The line's position among the lines searched, from 0. A jump between two hits means
    /// that lines were left out.
    pub number: u64,
}

/// What [`search`] returns.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Found {
    /// The matches and their context, oldest first; no line is there twice.
    pub hits: Vec<Hit>,
    /// Cursor to pass as `since` to search on after what was returned.
    pub next: u64,
    /// The byte limit left out matches: later ones, or earlier ones with [`Range::Tail`].
    pub truncated: bool,
    /// Bytes of output in the range searched that the size cap deleted.
    pub omitted_bytes: u64,
}

/// Searches the log in `log_dir` from cursor `since`.
///
/// When the byte limit cuts a search short, going on from [`Found::next`] finds the remaining
/// matches. The next search can start in the middle of a line that was already returned, and
/// context isn't carried over the cut. One line can be cut in two and missed: one that a stream
/// leaves unfinished while the other stream alone reaches the limit. At least one match is
/// returned, whatever the limit, and more if they share a log record.
///
/// # Errors
///
/// Errors from [`LogReader::read`](crate::log::LogReader::read).
pub fn search(log_dir: &Path, since: u64, query: &Query) -> Result<Found, LogError> {
    let mut hits = Hits {
        query,
        kept: VecDeque::new(),
        matches: 0,
        bytes: 0,
        recent: VecDeque::new(),
        after_left: 0,
        number: 0,
        cut: None,
    };
    if matches!(query.range, Range::Head(0) | Range::Tail(0)) {
        return Ok(Found {
            next: since,
            ..Found::default()
        });
    }
    let walked = walk(log_dir, since, query.streams, |line, unfinished| {
        hits.push(line, unfinished)
    })?;
    let mut found = Found {
        next: walked.next,
        omitted_bytes: walked.omitted_bytes,
        ..Found::default()
    };
    if let Some(cut) = hits.cut {
        // Lines that start at or after the cut are read again from there.
        hits.kept.retain(|hit| hit.line.start < cut);
        found.next = cut;
        found.truncated = true;
    } else if matches!(query.range, Range::Tail(_)) {
        found.truncated = hits.drop_oldest();
    }
    found.hits = hits.kept.into();
    Ok(found)
}

/// Collects hits line by line.
struct Hits<'a> {
    query: &'a Query,
    kept: VecDeque<Hit>,
    /// How many of `kept` matched.
    matches: usize,
    /// Bytes of text in `kept`.
    bytes: usize,
    /// The last lines that weren't kept, in case the next one matches.
    recent: VecDeque<Hit>,
    /// How many more lines to keep as context.
    after_left: usize,
    number: u64,
    /// Where the byte limit cut the search.
    cut: Option<u64>,
}

impl Hits<'_> {
    /// Takes the next line. `unfinished` is where the earliest line of another stream starts
    /// that is still to come.
    fn push(&mut self, line: Line, unfinished: Option<u64>) -> Step {
        let text = normalize(
            &line.text,
            &Options {
                color: false,
                max_chars: 0,
            },
        );
        let hit = Hit {
            matched: self.query.pattern.is_match(&text),
            line,
            number: self.number,
        };
        self.number += 1;
        let full = matches!(self.query.range, Range::Head(n) if self.matches >= n);
        if hit.matched && !full {
            self.after_left = self.query.after;
            self.recent.push_back(hit);
            let group = std::mem::take(&mut self.recent);
            return self.keep(group, unfinished);
        }
        if self.after_left > 0 {
            self.after_left -= 1;
            // Beyond `--head`'s last match, a matching line is only context.
            let hit = Hit {
                matched: false,
                ..hit
            };
            let step = self.keep([hit].into(), unfinished);
            return if full && self.after_left == 0 {
                Step::Stop
            } else {
                step
            };
        }
        if full {
            return Step::Stop;
        }
        self.recent.push_back(hit);
        if self.recent.len() > self.query.before {
            self.recent.pop_front();
        }
        Step::Continue
    }

    /// Keeps `group`, unless it goes over the byte limit and the search can be continued from
    /// where the group starts.
    fn keep(&mut self, group: VecDeque<Hit>, unfinished: Option<u64>) -> Step {
        let size: usize = group.iter().map(|hit| hit.line.text.len()).sum();
        let tail = match self.query.range {
            Range::Tail(n) => Some(n),
            _ => None,
        };
        let limit = self.query.max_bytes;
        if tail.is_none() && limit > 0 && self.bytes.saturating_add(size) > limit {
            // Go on from here next time, or from a line that is still unfinished, if that leaves
            // something to return now.
            let start = group.iter().map(|hit| hit.line.start).min();
            let first = self.kept.front().map(|hit| hit.line.start);
            let cut = [start.min(unfinished.or(start)), start]
                .into_iter()
                .flatten()
                .find(|&cut| first.is_some_and(|first| first < cut));
            if cut.is_some() {
                self.cut = cut;
                return Step::Stop;
            }
        }
        self.bytes += size;
        self.matches += group.iter().filter(|hit| hit.matched).count();
        self.kept.extend(group);
        if let Some(n) = tail {
            while self.matches > n {
                self.drop_first_match();
            }
        }
        match self.query.range {
            Range::Head(n) if self.matches >= n && self.after_left == 0 => Step::Stop,
            _ => Step::Continue,
        }
    }

    /// Drops the oldest match and the context that belongs only to it. There must be a later
    /// match.
    fn drop_first_match(&mut self) {
        let mut dropped = false;
        while let Some(first) = self.kept.front() {
            if first.matched && dropped {
                break;
            }
            if dropped {
                let next = self.kept.iter().find(|hit| hit.matched);
                let before = u64::try_from(self.query.before).unwrap_or(u64::MAX);
                if next.is_none_or(|next| next.number - first.number <= before) {
                    break;
                }
            }
            if let Some(gone) = self.kept.pop_front() {
                self.bytes -= gone.line.text.len();
                if gone.matched {
                    self.matches -= 1;
                    dropped = true;
                }
            }
        }
    }

    /// Applies the byte limit to the last matches: drops the oldest, but keeps one. Returns
    /// whether it dropped any.
    fn drop_oldest(&mut self) -> bool {
        let mut dropped = false;
        while self.query.max_bytes > 0 && self.bytes > self.query.max_bytes && self.matches > 1 {
            self.drop_first_match();
            dropped = true;
        }
        dropped
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::log::{LogWriter, Stream, WriterOptions};

    fn log(chunks: &[(Stream, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = LogWriter::create(dir.path(), WriterOptions::default()).unwrap();
        for (i, (stream, text)) in chunks.iter().enumerate() {
            writer
                .append(*stream, u64::try_from(i).unwrap(), text.as_bytes())
                .unwrap();
        }
        dir
    }

    fn query(before: usize, after: usize, range: Range, max_bytes: usize) -> Query {
        Query {
            before,
            after,
            range,
            max_bytes,
            ..Query::new(Regex::new("^M").unwrap())
        }
    }

    /// The hits as `number:text`, with `*` after a match.
    fn show(found: &Found) -> Vec<String> {
        found
            .hits
            .iter()
            .map(|hit| {
                let mark = if hit.matched { "*" } else { "" };
                let text = String::from_utf8_lossy(&hit.line.text);
                format!("{}:{text}{mark}", hit.number)
            })
            .collect()
    }

    const TEXT: &str = "a\nb\nM1\nc\nM2\nd\ne\nf\nM3\ng\n";

    #[test]
    fn finds_matches_with_context_and_no_repeats() {
        let dir = log(&[(Stream::Stdout, TEXT)]);
        let find = |q: &Query| show(&search(dir.path(), 0, q).unwrap());
        assert_eq!(
            find(&query(0, 0, Range::All, 0)),
            ["2:M1*", "4:M2*", "8:M3*"]
        );
        assert_eq!(
            find(&query(1, 1, Range::All, 0)),
            ["1:b", "2:M1*", "3:c", "4:M2*", "5:d", "7:f", "8:M3*", "9:g"]
        );
    }

    #[test]
    fn head_and_tail_count_matches() {
        let dir = log(&[(Stream::Stdout, TEXT)]);
        let find = |q: &Query| show(&search(dir.path(), 0, q).unwrap());
        assert_eq!(
            find(&query(1, 1, Range::Head(1), 0)),
            ["1:b", "2:M1*", "3:c"]
        );
        assert_eq!(
            find(&query(0, 2, Range::Head(1), 0)),
            ["2:M1*", "3:c", "4:M2"]
        );
        assert_eq!(
            find(&query(1, 1, Range::Tail(1), 0)),
            ["7:f", "8:M3*", "9:g"]
        );
        // The line between them stays, as context of the second.
        assert_eq!(
            find(&query(1, 1, Range::Tail(2), 0)),
            ["3:c", "4:M2*", "5:d", "7:f", "8:M3*", "9:g"]
        );
        assert_eq!(find(&query(1, 1, Range::Tail(0), 0)), [""; 0]);
        assert_eq!(find(&query(1, 1, Range::Head(0), 0)), [""; 0]);
        // The limit drops the oldest matches, but never the last.
        let found = search(dir.path(), 0, &query(0, 0, Range::Tail(3), 1)).unwrap();
        assert_eq!(show(&found), ["8:M3*"]);
        assert!(found.truncated);
    }

    #[test]
    fn matches_what_is_shown_and_unfinished_lines() {
        let dir = log(&[
            (Stream::Stdout, "10%\r\x1b[32mM\x1b[0m done\n"),
            (Stream::Stderr, "Mprompt? "),
        ]);
        let found = search(dir.path(), 0, &query(0, 0, Range::All, 0)).unwrap();
        assert_eq!(found.hits.len(), 2);
        assert!(found.hits[1].line.partial);
        let only_err = Query {
            streams: Streams::Err,
            ..query(5, 5, Range::All, 0)
        };
        assert_eq!(
            show(&search(dir.path(), 0, &only_err).unwrap()),
            ["0:Mprompt? *"]
        );
    }

    proptest! {
        // Each case writes and reads a log on disk many times.
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// Paging through one stream finds each match once, however lines and records fall.
        #[test]
        fn paging_misses_nothing(
            cuts in prop::collection::vec(1usize..12, 1..60),
            lines in prop::collection::vec("[Mab]{1,6}", 1..40),
            max_bytes in 1usize..40,
        ) {
            // Number the lines, so that each is unique, and end them in `;` to spot fragments.
            let text: String = lines
                .iter()
                .enumerate()
                .map(|(i, line)| [line, "-", &i.to_string(), ";\n"].concat())
                .collect();
            let mut chunks = Vec::new();
            let mut rest = text.as_str();
            for &cut in cuts.iter().cycle() {
                if rest.is_empty() {
                    break;
                }
                let (chunk, tail) = rest.split_at(cut.min(rest.len()));
                chunks.push((Stream::Stdout, chunk));
                rest = tail;
            }
            let dir = log(&chunks);
            let q = |max_bytes| Query {
                pattern: Regex::new("M.*;$").unwrap(),
                max_bytes,
                ..query(0, 0, Range::All, 0)
            };
            let texts = |found: &Found| -> Vec<String> {
                found
                    .hits
                    .iter()
                    .map(|hit| String::from_utf8(hit.line.text.clone()).unwrap())
                    .collect()
            };
            let all = texts(&search(dir.path(), 0, &q(0)).unwrap());
            let mut paged = Vec::new();
            let mut since = 0;
            loop {
                let found = search(dir.path(), since, &q(max_bytes)).unwrap();
                prop_assert!(!found.truncated || (found.next > since && !found.hits.is_empty()));
                for text in texts(&found) {
                    // The end of a line that the page before returned whole.
                    let fragment = paged.last().is_some_and(|last: &String| last.ends_with(&text));
                    if !fragment {
                        paged.push(text);
                    }
                }
                if !found.truncated {
                    break;
                }
                since = found.next;
            }
            prop_assert_eq!(paged, all);
        }

        /// The same with two streams whose lines interleave whole.
        #[test]
        fn paging_two_streams_misses_nothing(
            lines in prop::collection::vec((any::<bool>(), "[Mab]{1,6}"), 1..40),
            max_bytes in 1usize..40,
        ) {
            let chunks: Vec<(Stream, String)> = lines
                .iter()
                .map(|(err, text)| {
                    let stream = if *err { Stream::Stderr } else { Stream::Stdout };
                    (stream, format!("{text}\n"))
                })
                .collect();
            let chunks: Vec<(Stream, &str)> =
                chunks.iter().map(|(stream, text)| (*stream, text.as_str())).collect();
            let dir = log(&chunks);
            let all = search(dir.path(), 0, &query(0, 0, Range::All, 0)).unwrap();
            let mut paged = Vec::new();
            let mut since = 0;
            loop {
                let found = search(dir.path(), since, &query(0, 0, Range::All, max_bytes)).unwrap();
                paged.extend(found.hits.into_iter().map(|hit| hit.line));
                if !found.truncated {
                    break;
                }
                since = found.next;
            }
            let all: Vec<Line> = all.hits.into_iter().map(|hit| hit.line).collect();
            prop_assert_eq!(paged, all);
        }
    }

    #[test]
    fn a_cut_goes_back_to_a_line_the_other_stream_left_unfinished() {
        let dir = log(&[
            (Stream::Stdout, "M1\n"),
            (Stream::Stderr, "Mhalf"),
            (Stream::Stdout, "M2\n"),
            (Stream::Stdout, "M3\n"),
            (Stream::Stderr, " done\n"),
        ]);
        let q = query(0, 0, Range::All, 4);
        let first = search(dir.path(), 0, &q).unwrap();
        assert_eq!(show(&first), ["0:M1*"]);
        assert!(first.truncated);
        let mut texts = Vec::new();
        let mut since = first.next;
        loop {
            let found = search(dir.path(), since, &q).unwrap();
            texts.extend(
                found
                    .hits
                    .iter()
                    .map(|hit| String::from_utf8(hit.line.text.clone()).unwrap()),
            );
            if !found.truncated {
                break;
            }
            since = found.next;
        }
        assert!(texts.contains(&"M2".to_owned()), "{texts:?}");
        assert!(texts.contains(&"M3".to_owned()), "{texts:?}");
        assert!(
            texts.iter().any(|text| text.starts_with("Mhalf")),
            "{texts:?}"
        );
    }
}
