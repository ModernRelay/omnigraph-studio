//! A program's output as lines, each at most a given size (review of PR #232, finding 9). An
//! agent's program writes JSON a line at a time, and a line has no length of its own: read as
//! it comes, one without an end would grow until Studio ran out of memory. A line longer than
//! the limit is read past, not kept, and said to be ([`Line::TooLong`]), so what reads it can
//! tell the person something was skipped. Bytes that are not UTF-8 are read as the replacement
//! character, never as the end of the output.

use std::io::{BufRead, BufReader, ErrorKind, Read};

/// The longest line of an agent's output Studio reads: far above any message either agent
/// writes (Claude Code cuts a tool's result at 30,000 characters), far below what would strain
/// Studio's memory.
pub(crate) const MAX_LINE: usize = 8 * 1024 * 1024;

/// A line of a program's output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Line {
    Text(String),
    /// A line of this many bytes, more than the limit, read past.
    TooLong(usize),
}

/// The lines of `read`, each at most `max` bytes, without their ends (`\n`, `\r\n`).
pub(crate) fn lines<R: Read>(read: R, max: usize) -> Lines<R> {
    Lines {
        reader: BufReader::new(read),
        max,
    }
}

pub(crate) struct Lines<R> {
    reader: BufReader<R>,
    max: usize,
}

impl<R: Read> Iterator for Lines<R> {
    type Item = Line;

    fn next(&mut self) -> Option<Line> {
        let mut kept = Vec::new();
        let mut length = 0usize;
        let mut read_any = false;
        loop {
            let available = match self.reader.fill_buf() {
                Ok(available) => available,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(_) => &[],
            };
            if available.is_empty() {
                if !read_any {
                    return None;
                }
                break;
            }
            read_any = true;
            let (piece, used, ended) = match available.iter().position(|byte| *byte == b'\n') {
                Some(at) => (&available[..at], at + 1, true),
                None => (available, available.len(), false),
            };
            length += piece.len();
            if length <= self.max {
                kept.extend_from_slice(piece);
            } else {
                // Past the limit: nothing more of this line is kept.
                kept = Vec::new();
            }
            self.reader.consume(used);
            if ended {
                break;
            }
        }
        if length > self.max {
            return Some(Line::TooLong(length));
        }
        if kept.last() == Some(&b'\r') {
            kept.pop();
        }
        Some(Line::Text(String::from_utf8_lossy(&kept).into_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_past_the_limit_is_read_past_and_said_to_be() {
        let mut output = b"{\"a\":1}\r\n".to_vec();
        output.extend(std::iter::repeat_n(b'x', 100));
        output.extend(b"\n\xff ok\nlast");
        let read: Vec<Line> = lines(output.as_slice(), 10).collect();
        assert_eq!(
            read,
            [
                Line::Text("{\"a\":1}".to_owned()),
                Line::TooLong(100),
                Line::Text("\u{fffd} ok".to_owned()),
                Line::Text("last".to_owned()),
            ]
        );
    }

    /// A line with no end, written forever, is never held whole: what is kept stays at most the
    /// limit while it is read.
    #[test]
    fn a_line_without_an_end_is_never_held_whole() {
        let endless = std::io::repeat(b'x').take(64 * 1024 * 1024);
        let mut read = lines(endless, 1024);
        assert_eq!(read.next(), Some(Line::TooLong(64 * 1024 * 1024)));
        assert_eq!(read.next(), None);
    }
}
