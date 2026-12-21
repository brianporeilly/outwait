//! The normalized view of one line of output: what a terminal would show for it.
//!
//! Output is recorded raw. For display, each line is replayed on a one-line terminal:
//!
//! - `\r` returns to the start of the line and later text overwrites what was there, so a
//!   progress bar redrawn a hundred times shows its final state. Backspace moves back one column.
//! - Cursor movement within the line (`CSI C`, `D`, `G`), erasing (`CSI K`, `X`) and deleting
//!   (`CSI P`) are applied.
//! - SGR sequences (colors and styles, `CSI … m`) are kept when color is wanted and removed
//!   otherwise.
//! - Every other escape sequence (cursor movement between lines, screen clears, window titles,
//!   hyperlinks, device queries) and other control characters are removed. Tabs are kept.
//! - Invalid UTF-8 becomes U+FFFD.
//! - Lines longer than a limit are cut, with a marker that says how much was left out.
//!
//! Each character counts as one column; wide characters are not measured.
//!
//! ```
//! use outwait_core::normalize::{Options, normalize};
//!
//! let options = Options { color: false, max_chars: 0 };
//! assert_eq!(normalize(b"  10%\r  50%\r 100%", &options), " 100%");
//! assert_eq!(normalize(b"\x1b[1;31merror\x1b[0m: bad", &options), "error: bad");
//! ```

use std::fmt::Write as _;
use std::mem;

/// How to normalize.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// Keep SGR (color and style) sequences.
    pub color: bool,
    /// Cut lines longer than this many characters, adding a marker. 0: no limit.
    pub max_chars: usize,
}

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;

/// The furthest a cursor movement can go, so `CSI 999999999 C` can't allocate a huge line.
const MAX_COLUMN: usize = 1 << 16;

/// One column of the line: a character and the SGR sequences written just before it.
#[derive(Debug, Clone, Default)]
struct Cell {
    sgr: String,
    ch: char,
}

impl Cell {
    fn blank() -> Self {
        Self {
            sgr: String::new(),
            ch: ' ',
        }
    }
}

/// A one-line terminal.
#[derive(Debug, Default)]
struct Screen {
    cells: Vec<Cell>,
    col: usize,
    /// SGR sequences not yet attached to a character.
    pending: String,
}

impl Screen {
    fn put(&mut self, ch: char) {
        if self.col >= self.cells.len() {
            self.cells.resize_with(self.col, Cell::blank);
            self.cells.push(Cell::default());
        }
        self.cells[self.col] = Cell {
            sgr: mem::take(&mut self.pending),
            ch,
        };
        self.col += 1;
    }

    fn put_text(&mut self, bytes: &[u8]) {
        // C1 controls (U+0080 to U+009F) are dropped like C0 ones.
        for ch in String::from_utf8_lossy(bytes).chars() {
            if !ch.is_control() {
                self.put(ch);
            }
        }
    }

    /// Applies a CSI sequence: `params` are the bytes between `CSI` and `final_byte`.
    fn csi(&mut self, params: &[u8], final_byte: u8, raw: &[u8], options: &Options) {
        let first = |default: usize| -> usize {
            let text = params.split(|&b| b == b';').next().unwrap_or_default();
            std::str::from_utf8(text)
                .ok()
                .and_then(|text| text.parse().ok())
                .filter(|&n| n != 0)
                .unwrap_or(default)
        };
        // Private sequences (`CSI ? …`, `CSI > …`) only change modes.
        if params
            .first()
            .is_some_and(|b| matches!(b, b'?' | b'>' | b'<' | b'='))
        {
            return;
        }
        match final_byte {
            b'm' if options.color => self.pending.push_str(&String::from_utf8_lossy(raw)),
            b'C' => self.col = self.col.saturating_add(first(1)).min(MAX_COLUMN),
            b'D' => self.col = self.col.saturating_sub(first(1)),
            b'G' => self.col = (first(1) - 1).min(MAX_COLUMN),
            b'K' => match first(0) {
                0 => self.cells.truncate(self.col),
                1 => {
                    let end = self.col.saturating_add(1).min(self.cells.len());
                    self.cells[..end].fill_with(Cell::blank);
                }
                _ => self.cells.clear(),
            },
            b'X' => {
                let end = self.col.saturating_add(first(1)).min(self.cells.len());
                if self.col < end {
                    self.cells[self.col..end].fill_with(Cell::blank);
                }
            }
            b'P' => {
                let end = self.col.saturating_add(first(1)).min(self.cells.len());
                if self.col < end {
                    self.cells.drain(self.col..end);
                }
            }
            _ => {}
        }
    }

    fn finish(self, options: &Options) -> String {
        let total = self.cells.len();
        let shown = if options.max_chars > 0 && total > options.max_chars {
            options.max_chars
        } else {
            total
        };
        let mut text = String::with_capacity(shown + 16);
        for cell in &self.cells[..shown] {
            text.push_str(&cell.sgr);
            text.push(cell.ch);
        }
        if shown == total {
            text.push_str(&self.pending);
        }
        if options.color && text.contains('\x1b') && !ends_with_reset(&text) {
            text.push_str("\x1b[0m");
        }
        if shown < total {
            let _ = write!(text, " […{} more chars]", total - shown);
        }
        text
    }
}

fn ends_with_reset(text: &str) -> bool {
    text.ends_with("\x1b[0m") || text.ends_with("\x1b[m")
}

/// Where the escape sequence starting at `bytes[0] == ESC` ends (exclusive), and, for a CSI
/// sequence, the index of its final byte.
fn escape_end(bytes: &[u8]) -> (usize, Option<usize>) {
    let Some(&kind) = bytes.get(1) else {
        return (bytes.len(), None);
    };
    match kind {
        b'[' => {
            // Parameters and intermediates, then one final byte in 0x40..=0x7e.
            let mut i = 2;
            while let Some(&b) = bytes.get(i) {
                if (0x40..=0x7e).contains(&b) {
                    return (i + 1, Some(i));
                }
                if !(0x20..=0x3f).contains(&b) {
                    // Malformed: drop what was read so far.
                    return (i, None);
                }
                i += 1;
            }
            (bytes.len(), None)
        }
        // OSC, DCS, SOS, PM, APC: a string ended by ST (`ESC \`), or BEL for OSC.
        b']' | b'P' | b'X' | b'^' | b'_' => {
            let mut i = 2;
            while i < bytes.len() {
                if kind == b']' && bytes[i] == BEL {
                    return (i + 1, None);
                }
                if bytes[i] == ESC && bytes.get(i + 1) == Some(&b'\\') {
                    return (i + 2, None);
                }
                i += 1;
            }
            (bytes.len(), None)
        }
        // `ESC ( B` and the like: intermediates, then a final byte.
        0x20..=0x2f => {
            let mut i = 2;
            while bytes.get(i).is_some_and(|b| (0x20..=0x2f).contains(b)) {
                i += 1;
            }
            ((i + 1).min(bytes.len()), None)
        }
        _ => (2, None),
    }
}

/// Normalizes one line of output (without its newline).
#[must_use]
pub fn normalize(line: &[u8], options: &Options) -> String {
    let mut screen = Screen::default();
    let mut i = 0;
    while i < line.len() {
        let run_end = line[i..]
            .iter()
            .position(|&b| b < 0x20 || b == 0x7f)
            .map_or(line.len(), |n| i + n);
        if run_end > i {
            screen.put_text(&line[i..run_end]);
            i = run_end;
            continue;
        }
        match line[i] {
            ESC => {
                let (len, final_at) = escape_end(&line[i..]);
                if let Some(final_at) = final_at {
                    let seq = &line[i..i + len];
                    screen.csi(&seq[2..final_at], seq[final_at], seq, options);
                }
                i += len;
            }
            b'\r' => {
                screen.col = 0;
                i += 1;
            }
            0x08 => {
                screen.col = screen.col.saturating_sub(1);
                i += 1;
            }
            b'\t' => {
                screen.put('\t');
                i += 1;
            }
            _ => i += 1,
        }
    }
    screen.finish(options)
}

/// Normalizes `line` for display, or, when `raw` is set, only replaces invalid UTF-8.
#[must_use]
pub fn display(line: &[u8], raw: bool, options: &Options) -> String {
    if raw {
        String::from_utf8_lossy(line).into_owned()
    } else {
        normalize(line, options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Options = Options {
        color: false,
        max_chars: 0,
    };
    const COLOR: Options = Options {
        color: true,
        max_chars: 0,
    };

    fn plain(line: &[u8]) -> String {
        normalize(line, &PLAIN)
    }

    #[test]
    fn plain_text_is_unchanged() {
        assert_eq!(plain(b"hello, world"), "hello, world");
        assert_eq!(plain("héllo ✓".as_bytes()), "héllo ✓");
        assert_eq!(plain(b""), "");
        assert_eq!(plain(b"a\tb"), "a\tb");
    }

    #[test]
    fn carriage_return_overwrites() {
        assert_eq!(plain(b"10%\r50%\r100%"), "100%");
        // A terminal keeps what isn't overwritten.
        assert_eq!(plain(b"abcdef\rxy"), "xycdef");
        // CRLF line endings.
        assert_eq!(plain(b"done\r"), "done");
    }

    #[test]
    fn erase_and_move() {
        assert_eq!(plain(b"abcdef\r\x1b[Kxy"), "xy");
        assert_eq!(plain(b"abcdef\r\x1b[2Kxy"), "xy");
        assert_eq!(plain(b"abcdef\x1b[3D\x1b[1K"), "    ef");
        assert_eq!(plain(b"abcdef\x1b[3G\x1b[0K"), "ab");
        assert_eq!(plain(b"ab\x1b[3Cc"), "ab   c");
        assert_eq!(plain(b"abcdef\x1b[4D\x1b[2X"), "ab  ef");
        assert_eq!(plain(b"abcdef\x1b[4D\x1b[2P"), "abef");
        assert_eq!(plain(b"abc\x08\x08x"), "axc");
        assert_eq!(plain(b"\x1b[999999999Cx").len(), MAX_COLUMN + 1);
    }

    #[test]
    fn colors_are_stripped_or_kept() {
        let line = b"\x1b[1;31merror\x1b[0m: bad";
        assert_eq!(plain(line), "error: bad");
        assert_eq!(
            normalize(line, &COLOR),
            "\x1b[1;31merror\x1b[0m: bad\x1b[0m"
        );
        // A line that resets at its end needs no extra reset.
        assert_eq!(normalize(b"\x1b[32mok\x1b[0m", &COLOR), "\x1b[32mok\x1b[0m");
    }

    #[test]
    fn other_escapes_are_removed_even_with_color() {
        let line = b"\x1b]0;title\x07\x1b[?25l\x1b[2J\x1b[1A\x1b(Bx\x1b7\x1b8\x1bPdata\x1b\\y";
        assert_eq!(plain(line), "xy");
        assert_eq!(normalize(line, &COLOR), "xy");
        // An OSC 8 hyperlink keeps its text.
        assert_eq!(
            plain(b"\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\"),
            "link"
        );
    }

    #[test]
    fn controls_are_removed_and_bad_utf8_replaced() {
        assert_eq!(plain(b"a\x07b\x00c\x7fd"), "abcd");
        assert_eq!(plain("a\u{9b}31mb".as_bytes()), "a31mb");
        assert_eq!(plain(b"\xff ok"), "\u{fffd} ok");
    }

    #[test]
    fn unfinished_escapes_are_dropped() {
        assert_eq!(plain(b"ok\x1b"), "ok");
        assert_eq!(plain(b"ok\x1b[31"), "ok");
        assert_eq!(plain(b"ok\x1b]0;title"), "ok");
        assert_eq!(plain(b"ok\x1b[3\x01x"), "okx");
    }

    #[test]
    fn long_lines_are_cut() {
        let options = Options {
            color: false,
            max_chars: 5,
        };
        assert_eq!(normalize(b"abcdefgh", &options), "abcde […3 more chars]");
        assert_eq!(normalize(b"abcde", &options), "abcde");
        let options = Options {
            color: true,
            max_chars: 2,
        };
        assert_eq!(
            normalize(b"\x1b[31mabc\x1b[0m", &options),
            "\x1b[31mab\x1b[0m […1 more chars]"
        );
    }

    #[test]
    fn raw_display_only_fixes_utf8() {
        assert_eq!(
            display(b"a\rb\x1b[1m\xff", true, &PLAIN),
            "a\rb\x1b[1m\u{fffd}"
        );
        assert_eq!(display(b"a\rb", false, &PLAIN), "b");
    }

    proptest::proptest! {
        #[test]
        fn plain_output_has_no_controls(line in proptest::collection::vec(proptest::num::u8::ANY, 0..200)) {
            let text = plain(&line);
            proptest::prop_assert!(!text.chars().any(|c| c.is_control() && c != '\t'), "{text:?}");
        }

        #[test]
        fn color_output_has_only_sgr_escapes(line in proptest::collection::vec(proptest::num::u8::ANY, 0..200)) {
            let text = normalize(&line, &COLOR);
            for (i, _) in text.match_indices('\x1b') {
                proptest::prop_assert_eq!(text.as_bytes().get(i + 1), Some(&b'['), "{:?}", text);
            }
        }

        #[test]
        fn cut_lines_stay_short(line in proptest::collection::vec(proptest::num::u8::ANY, 0..400)) {
            let options = Options { color: false, max_chars: 50 };
            let text = normalize(&line, &options);
            proptest::prop_assert!(text.chars().count() <= 50 + " […400 more chars]".len());
        }
    }
}
