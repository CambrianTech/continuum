//! What a mind says in a call, sentence by sentence (card 0878ec5d).
//!
//! PURE: no audio, and the time is told. A line she posted becomes sentences, and the next one is voiced when the one
//! before it begins to be heard: never later, so its synthesis has a whole sentence's length to finish in, and never
//! earlier, so nothing she has not begun to say is far down a queue when the call has moved on. What is heard comes from the
//! bridge (`Playout`), never from a duration, and only what it says of a sentence of hers changes anything here.

use continuum_bridge_protocol::{Playout, Utterance};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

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
    /// Where the newest sentence taken from it is. At most one is on its way at a time.
    newest: Newest,
    call: Call,
}

/// The way of one sentence from her to the call. Its send is answered by one party and the call's by another, and either
/// may be heard first (Fable on #6600: a bridge with nothing to play says it began before the send is back).
#[derive(Debug, Default)]
enum Newest {
    /// The call has answered it, or it was not sent, or there is none: the next is due.
    #[default]
    Behind,
    /// With the synthesizer, or its send not answered yet: its id is not known. What the call said meanwhile of
    /// utterances she does not know is kept with when, since it can be of this one.
    Voicing { said: Vec<(Playout, Instant)> },
    /// Sent, and not answered by the call yet.
    Sent(Utterance),
}

/// What the call hears of her.
#[derive(Debug, Default, Clone, Copy)]
enum Call {
    /// None of it yet.
    #[default]
    Nothing,
    /// This one, now.
    Hears(Utterance),
    /// It fell quiet after one of hers, then.
    QuietSince(Instant),
}

/// What came of one of her sentences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Moment {
    /// It began to be heard at `at`, `gap` after the one before it had ended; no gap when it was ready in time.
    Heard { at: Instant, gap: Option<Duration> },
    /// It, or the rest of it, is not heard.
    Unsaid { why: String },
}

fn utterance_of(playout: &Playout) -> Utterance {
    match playout {
        Playout::Began { utterance } | Playout::Failed { utterance, .. } | Playout::Quiet { after: utterance } => *utterance,
    }
}

impl Utterances {
    /// She posted `line`: said after everything she has already posted.
    pub fn post(&mut self, line: &str) {
        self.waiting.extend(sentences(line).into_iter().map(str::to_owned));
    }

    /// The sentence to voice now, if one is due. Its answer is [`Self::voiced`].
    pub fn next(&mut self) -> Option<String> {
        if !matches!(self.newest, Newest::Behind) {
            return None;
        }
        let sentence = self.waiting.pop_front()?;
        self.newest = Newest::Voicing { said: Vec::new() };
        Some(sentence)
    }

    /// The sentence [`Self::next`] gave was sent as `sent`, or was not sent and is skipped. What the call has said of it
    /// already is what came of it.
    pub fn voiced(&mut self, sent: Option<Utterance>) -> Vec<Moment> {
        let Newest::Voicing { said } = std::mem::take(&mut self.newest) else { return Vec::new() };
        let Some(sent) = sent else { return Vec::new() };
        self.newest = Newest::Sent(sent);
        said.iter().filter(|(playout, _)| utterance_of(playout) == sent).filter_map(|(playout, at)| self.of_hers(playout, *at)).collect()
    }

    /// The call said `playout` at `at`.
    pub fn said(&mut self, playout: &Playout, at: Instant) -> Option<Moment> {
        let of = utterance_of(playout);
        let is_heard = matches!(self.call, Call::Hears(hers) if hers == of);
        match &mut self.newest {
            Newest::Voicing { said } if !is_heard => {
                said.push((playout.clone(), at));
                None
            }
            Newest::Sent(sent) if *sent == of => self.of_hers(playout, at),
            _ if is_heard => self.of_hers(playout, at),
            _ => None, // of an utterance that is not hers, or that she is done with
        }
    }

    /// `playout` is of the sentence the call hears, or of the newest.
    fn of_hers(&mut self, playout: &Playout, at: Instant) -> Option<Moment> {
        let of = utterance_of(playout);
        if !matches!(playout, Playout::Quiet { .. }) && matches!(self.newest, Newest::Sent(sent) if sent == of) {
            self.newest = Newest::Behind;
        }
        match playout {
            Playout::Began { utterance } => {
                let gap = match std::mem::replace(&mut self.call, Call::Hears(*utterance)) {
                    Call::QuietSince(then) => Some(at.saturating_duration_since(then)),
                    Call::Nothing | Call::Hears(_) => None,
                };
                Some(Moment::Heard { at, gap })
            }
            Playout::Failed { why, .. } => Some(Moment::Unsaid { why: why.clone() }),
            Playout::Quiet { after } => {
                if matches!(self.call, Call::Hears(hers) if hers == *after) {
                    self.call = Call::QuietSince(at);
                }
                None
            }
        }
    }

    /// None of it is on its way, and the call has heard none of it.
    pub fn is_unbegun(&self) -> bool {
        matches!((&self.newest, self.call), (Newest::Behind, Call::Nothing))
    }

    /// Everything she posted is answered, and nothing of it is being heard.
    pub fn is_over(&self) -> bool {
        self.waiting.is_empty() && matches!(self.newest, Newest::Behind) && !matches!(self.call, Call::Hears(_))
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

    /// The call's words, with the ids and the time counted by the test.
    struct Heard {
        hers: Utterances,
        started: Instant,
    }

    fn began(id: u64) -> Playout {
        Playout::Began { utterance: Utterance(id) }
    }

    fn quiet(id: u64) -> Playout {
        Playout::Quiet { after: Utterance(id) }
    }

    fn failed(id: u64) -> Playout {
        Playout::Failed { utterance: Utterance(id), why: "refused".into() }
    }

    impl Heard {
        fn of(line: &str) -> Self {
            let mut hers = Utterances::default();
            hers.post(line);
            Self { hers, started: Instant::now() }
        }

        fn at(&self, ms: u64) -> Instant {
            self.started + Duration::from_millis(ms)
        }

        fn says(&mut self, playout: Playout, ms: u64) -> Option<Moment> {
            let at = self.at(ms);
            self.hers.said(&playout, at)
        }

        fn sent(&mut self, id: u64) -> Vec<Moment> {
            self.hers.voiced(Some(Utterance(id)))
        }

        fn heard(&self, ms: u64, gap: Option<u64>) -> Moment {
            Moment::Heard { at: self.at(ms), gap: gap.map(Duration::from_millis) }
        }
    }

    // what this catches: the whole line voiced at once (the listener waits for all of it), or the next sentence voiced
    // only once the one before it has ended (a gap as long as its synthesis).
    #[test]
    fn the_next_sentence_is_voiced_as_the_one_before_it_begins() {
        let mut call = Heard::of("One. Two.");
        assert!(call.hers.is_unbegun());
        assert_eq!(call.hers.next().as_deref(), Some("One."));
        assert!(!call.hers.is_unbegun(), "on its way: a reply this old is not dropped under it");
        assert_eq!(call.hers.next(), None, "one at a time with the synthesizer");
        assert!(call.sent(10).is_empty());
        assert_eq!(call.hers.next(), None, "sent, not heard yet");
        assert_eq!(call.says(began(10), 5), Some(call.heard(5, None)));
        assert_eq!(call.hers.next().as_deref(), Some("Two."), "the first is heard: the second has its length to be voiced in");
        call.sent(11);
        assert_eq!(call.says(began(11), 900), Some(call.heard(900, None)), "ready in time: no gap");
        assert!(!call.hers.is_over(), "still being heard");
        call.says(quiet(11), 1_800);
        assert!(call.hers.is_over());
    }

    // what this catches (Fable on #6600 e1d05596ee): the bridge says a sentence began before its send is answered, as it does
    // for the first of every reply. Counted as unheard after that, it was waited for until the call ended, and every mind
    // in the room was silent behind it. The same for one that failed, and for one that began and ended first.
    #[test]
    fn what_the_call_says_before_a_send_is_answered_is_taken_once_it_is() {
        let mut call = Heard::of("One. Two. Three.");
        call.hers.next();
        assert_eq!(call.says(began(10), 5), None, "not known to be hers yet");
        assert_eq!(call.hers.next(), None);
        assert_eq!(call.sent(10), [call.heard(5, None)]);
        call.hers.next();
        call.says(failed(11), 6);
        assert_eq!(call.sent(11), [Moment::Unsaid { why: "refused".into() }]);
        call.says(quiet(10), 100);
        call.hers.next();
        call.says(began(12), 350);
        call.says(quiet(12), 400);
        assert!(!call.hers.is_over(), "its send is not answered");
        assert_eq!(call.sent(12), [call.heard(350, Some(250))]);
        assert!(call.hers.is_over());
    }

    // what this catches (Codex on #6600 4f00495780): what an agent that left still says of its last utterance, taken for the
    // one its successor is saying: the reply ended early and the next mind spoke over her.
    #[test]
    fn what_is_said_of_an_utterance_that_is_not_hers_changes_nothing() {
        let mut call = Heard::of("One. Two.");
        for word in [began(3), failed(3), quiet(3)] {
            assert_eq!(call.says(word, 0), None);
        }
        assert!(call.hers.is_unbegun());
        call.hers.next();
        call.says(quiet(3), 1);
        assert!(call.sent(10).is_empty(), "an old quiet, before her send was answered");
        assert_eq!(call.says(began(3), 2), None);
        assert_eq!(call.hers.next(), None, "hers has not begun");
        call.says(began(10), 5);
        call.hers.next();
        call.sent(11);
        call.says(began(11), 6);
        for word in [quiet(3), quiet(10), began(10), failed(3)] {
            assert_eq!(call.says(word, 7), None);
        }
        assert!(!call.hers.is_over(), "the second is being heard, and no old word ends it");
        call.says(quiet(11), 8);
        assert!(call.hers.is_over());
    }

    // what this catches: one sentence the synthesizer refused, or the room did, holding back every sentence after it; and a
    // reply whose only sentence was never heard staying at the head of its room.
    #[test]
    fn a_sentence_that_is_not_heard_holds_nothing_back() {
        let mut call = Heard::of("One. Two.");
        call.hers.next();
        assert!(call.hers.voiced(None).is_empty());
        assert_eq!(call.hers.next().as_deref(), Some("Two."));
        call.sent(10);
        assert_eq!(call.says(failed(10), 5), Some(Moment::Unsaid { why: "refused".into() }));
        assert!(call.hers.is_over());
    }

    // what this catches: a sentence that fails after it began counted as over while its agent is still playing what is left
    // in the source, or never.
    #[test]
    fn a_sentence_that_fails_part_way_is_over_when_the_call_is_quiet() {
        let mut call = Heard::of("One.");
        call.hers.next();
        call.sent(10);
        call.says(began(10), 1);
        assert_eq!(call.says(failed(10), 2), Some(Moment::Unsaid { why: "refused".into() }));
        assert!(!call.hers.is_over());
        call.says(quiet(10), 3);
        assert!(call.hers.is_over());
    }
}
