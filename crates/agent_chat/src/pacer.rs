//! Streamed text, given out at an even pace: an agent sends text in bursts, and the transcript
//! takes it about 30 times a second, a few whole words at a time, so a reply reads as written
//! rather than dropped in. The pace has a floor (90 characters a second) and catches up with
//! what is waiting (a 220 ms time constant), so a long burst is never far behind. A word still
//! being written is held until it ends, or until the agent has been quiet for a moment.
//!
//! Ported from hardbeat920/monocode `crates/monocode-gpui/src/reveal.rs` `PacedText::step` @
//! 09d0443 (MIT): the floor, the catch-up and the hold.

use std::time::{Duration, Instant};

/// The slowest pace, in characters a second.
const FLOOR: f32 = 90.;
/// How quickly the pace catches up with what waits, in seconds.
const CATCH_UP: f32 = 0.22;
/// How long a word still being written is held before it is shown as it is.
const HOLD: Duration = Duration::from_millis(150);

#[derive(Debug, Default)]
pub struct Pacer {
    waiting: String,
    last_chunk: Option<Instant>,
    ended: bool,
    carry: f32,
}

impl Pacer {
    pub fn push(&mut self, text: &str, now: Instant) {
        self.waiting.push_str(text);
        self.last_chunk = Some(now);
    }

    /// No more text will come: what waits is given out to its end.
    pub fn end(&mut self) {
        self.ended = true;
    }

    /// Nothing waits and nothing more will come.
    pub fn is_done(&self) -> bool {
        self.ended && self.waiting.is_empty()
    }

    /// What waits, without taking it.
    pub fn peek(&self) -> &str {
        &self.waiting
    }

    /// What waits becomes `text`: what comes after the shown text changed other than at its end.
    pub fn replace(&mut self, text: String, now: Instant) {
        self.waiting = text;
        self.last_chunk = Some(now);
        self.carry = 0.;
    }

    /// Everything at once (the person stopped the turn, or motion is reduced).
    pub fn flush(&mut self) -> String {
        std::mem::take(&mut self.waiting)
    }

    /// The text to show after `elapsed` more time, if any.
    pub fn take(&mut self, elapsed: Duration, now: Instant) -> Option<String> {
        if self.waiting.is_empty() {
            return None;
        }
        let waiting = self.waiting.chars().count() as f32;
        let seconds = elapsed.as_secs_f32();
        let pace = (FLOOR * seconds).max(waiting * (1. - (-seconds / CATCH_UP).exp()));
        let amount = pace + self.carry;
        let count = amount.floor() as usize;
        self.carry = amount - count as f32;
        if count == 0 {
            return None;
        }
        let quiet = self
            .last_chunk
            .is_none_or(|last| now.saturating_duration_since(last) >= HOLD);
        let cut = word_end(&self.waiting, count, self.ended || quiet)?;
        let rest = self.waiting.split_off(cut);
        Some(std::mem::replace(&mut self.waiting, rest))
    }
}

/// Where to cut `text` to give out at least `count` characters in whole words: after the first
/// whitespace at or past the `count`th character; with none there, the whole text when
/// `may_end_mid_word`, else up to the last whitespace, if any.
fn word_end(text: &str, count: usize, may_end_mid_word: bool) -> Option<usize> {
    let next_space = text
        .char_indices()
        .skip(count.saturating_sub(1))
        .find(|(_, c)| c.is_whitespace())
        .map(|(at, c)| at + c.len_utf8());
    match next_space {
        Some(cut) => Some(cut),
        None if may_end_mid_word => Some(text.len()),
        None => text
            .char_indices()
            .rfind(|(_, c)| c.is_whitespace())
            .map(|(at, c)| at + c.len_utf8()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_given_out_in_whole_words_at_an_even_pace() {
        let start = Instant::now();
        let mut pacer = Pacer::default();
        pacer.push(
            "The quick brown fox jumps over the lazy dog and keeps on running",
            start,
        );
        let tick = Duration::from_millis(33);
        let first = pacer.take(tick, start + tick).unwrap();
        assert!(first.ends_with(' '), "{first:?}");
        assert!(first.len() < 30, "a burst is spread out: {first:?}");
        let mut shown = first;
        let mut now = start + tick;
        for _ in 0..40 {
            now += tick;
            if let Some(more) = pacer.take(tick, now) {
                shown.push_str(&more);
            }
        }
        // The last word is held until the agent is quiet; by now it is.
        assert_eq!(
            shown,
            "The quick brown fox jumps over the lazy dog and keeps on running"
        );
    }

    #[test]
    fn a_word_still_being_written_waits() {
        let start = Instant::now();
        let mut pacer = Pacer::default();
        pacer.push("Hello wor", start);
        let tick = Duration::from_millis(33);
        assert_eq!(
            pacer.take(tick * 10, start + tick).as_deref(),
            Some("Hello ")
        );
        assert_eq!(pacer.take(tick, start + tick * 2), None);
        pacer.push("ld", start + tick * 2);
        pacer.end();
        assert_eq!(pacer.take(tick, start + tick * 3).as_deref(), Some("world"));
        assert!(pacer.is_done());
    }
}
