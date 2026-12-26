//! What a mind says in a call, sentence by sentence (card 0878ec5d).
//!
//! PURE: no audio, no clock. A line she posted becomes sentences, and the next one is voiced when the one before it
//! begins to be heard: never later, so its synthesis has a whole sentence's length to finish in, and never earlier, so
//! nothing she has not begun to say is far down a queue when the call has moved on. What is heard comes from the
//! bridge (`Playout`), never from a duration.

use std::collections::VecDeque;

/// `text` as the sentences a voice says, in order, none empty: each ends where a reader would breathe, at a `.`, `!`,
/// `?` or `…` with its closing quotes or brackets, before a space that does not lead into a lower-case word. "3.5" and
/// "e.g. this" stay whole.
pub fn sentences(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut from = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if !matches!(c, '.' | '!' | '?' | '…') {
            continue;
        }
        let mut end = at + c.len_utf8();
        while let Some((next, closing)) = chars.next_if(|(_, c)| matches!(c, '.' | '!' | '?' | '…' | '"' | '\'' | '”' | '’' | ')' | ']')) {
            end = next + closing.len_utf8();
        }
        let rest = &text[end..];
        let ends = rest.starts_with(char::is_whitespace) && !rest.trim_start().starts_with(char::is_lowercase);
        if ends || rest.trim().is_empty() {
            found.push(text[from..end].trim());
            from = end;
        }
    }
    found.push(text[from..].trim());
    found.retain(|sentence| !sentence.is_empty());
    found
}

/// One mind's speech in one call.
#[derive(Debug, Default)]
pub struct Utterances {
    /// Sentences not voiced yet, in order.
    waiting: VecDeque<String>,
    /// One is with the synthesizer.
    voicing: bool,
    /// Sent to the bridge and not begun yet.
    unheard: u32,
}

impl Utterances {
    /// She posted `line`: said after everything she has already posted.
    pub fn post(&mut self, line: &str) {
        self.waiting.extend(sentences(line).into_iter().map(str::to_owned));
    }

    /// The sentence to voice now, if one is due. Its answer is [`Self::voiced`].
    pub fn next(&mut self) -> Option<String> {
        if self.voicing || self.unheard > 0 {
            return None;
        }
        let sentence = self.waiting.pop_front()?;
        self.voicing = true;
        Some(sentence)
    }

    /// The sentence [`Self::next`] gave was voiced, and sent to the bridge or not: one that was not is skipped.
    pub fn voiced(&mut self, sent: bool) {
        self.voicing = false;
        self.unheard += u32::from(sent);
    }

    /// The bridge says one of hers began to be heard.
    pub fn began(&mut self) {
        self.unheard = self.unheard.saturating_sub(1);
    }

    /// What she has not begun to voice is not said: it stays on screen as text. How many sentences that was.
    pub fn hush(&mut self) -> usize {
        self.waiting.drain(..).count()
    }

    /// Nothing of hers waits to be voiced or heard.
    pub fn is_done(&self) -> bool {
        self.waiting.is_empty() && !self.voicing && self.unheard == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a voice that stops inside a number or an abbreviation, drops the last sentence when it has no
    // full stop, loses its closing quote, or says an empty breath.
    #[test]
    fn a_line_is_cut_where_a_reader_breathes() {
        assert_eq!(sentences("It is up. I tested it! Shall I merge?"), ["It is up.", "I tested it!", "Shall I merge?"]);
        assert_eq!(sentences("It took 3.5 seconds, e.g. on the M5. Good"), ["It took 3.5 seconds, e.g. on the M5.", "Good"]);
        assert_eq!(sentences("She said \"wait.\" Then nothing... And then: \"go!\""), ["She said \"wait.\"", "Then nothing...", "And then: \"go!\""]);
        assert_eq!(sentences("  one line with no stop  "), ["one line with no stop"]);
        assert_eq!(sentences("Voilà… Ça marche."), ["Voilà…", "Ça marche."]);
        assert!(sentences(" \n ").is_empty());
        let long = "Read core/lib.rs first. Then run it.";
        assert_eq!(sentences(long).join(" "), long, "nothing is lost");
    }

    // what this catches: the whole line voiced at once (the listener waits for all of it), or the next sentence voiced
    // only once the one before it has ended (a gap as long as its synthesis).
    #[test]
    fn the_next_sentence_is_voiced_as_the_one_before_it_begins() {
        let mut hers = Utterances::default();
        hers.post("One. Two. Three.");
        assert_eq!(hers.next().as_deref(), Some("One."));
        assert_eq!(hers.next(), None, "one at a time with the synthesizer");
        hers.voiced(true);
        assert_eq!(hers.next(), None, "sent, not heard yet");
        hers.began();
        assert_eq!(hers.next().as_deref(), Some("Two."), "the first is heard: the second has its length to be voiced in");
        hers.voiced(true);
        hers.began();
        assert_eq!(hers.next().as_deref(), Some("Three."));
        hers.voiced(true);
        assert!(!hers.is_done());
        hers.began();
        assert!(hers.is_done());
    }

    // what this catches: one sentence the synthesizer refused holding back every sentence after it, for good.
    #[test]
    fn a_sentence_that_was_not_sent_holds_nothing_back() {
        let mut hers = Utterances::default();
        hers.post("One. Two.");
        hers.next();
        hers.voiced(false);
        assert_eq!(hers.next().as_deref(), Some("Two."));
    }

    // what this catches: a hush that cuts the sentence being heard, or leaves one to be said later.
    #[test]
    fn a_hush_lets_the_sentence_being_said_end_and_says_no_more() {
        let mut hers = Utterances::default();
        hers.post("One. Two. Three.");
        hers.next();
        hers.voiced(true);
        hers.began();
        assert_eq!(hers.hush(), 2);
        assert_eq!(hers.next(), None);
        hers.post("Four.");
        assert_eq!(hers.next().as_deref(), Some("Four."), "she can speak again");
    }
}
