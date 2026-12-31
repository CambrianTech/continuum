//! Each stream's turns as a lane record shows them. A turn is one request (`Mind::request`): it opens when a
//! decision first shows the stream under that request and closes when the stream is shown under another. What it moved
//! is what the members of each physical step say it moved (`Outcome::members`): a member's rows and tokens go to its
//! stream's open turn only when that turn is the member's request. Nothing is inferred from a prompt that grew or from
//! an outcome's summed tokens; what cannot be placed is counted.

use std::collections::HashMap;
use std::time::Duration;

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::component::Urgency;
use continuum_sage::decide::cases::lane::{Member, Phase, Request, StepPhase};

/// One recorded turn of one mind.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Turn {
    pub prompt: u64,
    /// Where her prefill starts: what she reused.
    pub at: u64,
    pub decode: u64,
    pub urgency: Urgency,
    /// When she was ready in the record, since its origin.
    pub ready_at: Duration,
    /// The prefill she asked for when first seen (remaining, at): her demand even if the record never served it.
    pub asked: Option<(u64, u64)>,
    /// No step of hers moved anything in the record: her demand is `asked`, her decode length is unknown.
    pub unstarted: bool,
}

impl Turn {
    /// A turn the record never served replays at the demand it asked for (the M5, 2026-12-18: a 23-token one-off offered
    /// in 29,863 decisions moved nothing, so its work read as zero and the world dropped it: a starved turn vanished from
    /// the replay that was meant to show it). Her decode is not invented: it stays zero and she is reported apart.
    pub fn as_asked(self) -> Self {
        match self.asked {
            Some((remaining, at)) if self.prompt == 0 && self.decode == 0 && remaining > 0 => Self { prompt: remaining, at, unstarted: true, ..self },
            Some(_) | None => self,
        }
    }
}

/// One decision's sight of one stream, in seconds on the record's clock.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sight {
    pub stream: PersonaId,
    pub request: Option<Request>,
    pub urgency: Urgency,
    pub phase: Phase,
    /// When the decision was issued.
    pub seen: f64,
    /// When she became ready: `seen` less how long she had waited.
    pub ready: f64,
    /// The record's first decision.
    pub origin: f64,
}

#[derive(Default)]
struct Open {
    turn: Option<(Turn, f64)>,
    /// The request her open turn is.
    request: Option<Request>,
    last_seen: f64,
}

/// The turns of a record, read in time order.
#[derive(Default)]
pub(crate) struct Turns {
    open: HashMap<PersonaId, Open>,
    done: HashMap<PersonaId, Vec<Turn>>,
    latencies: Vec<f64>,
    strays: u64,
    unnamed: u64,
}

/// A record's turns once it ends.
pub(crate) struct Ended {
    pub turns: HashMap<PersonaId, Vec<Turn>>,
    /// Each turn's seconds from ready to last seen, sorted.
    pub latencies: Vec<f64>,
    /// Turns still open at the record's last decision, counted at their age then.
    pub censored: usize,
    /// Members that belonged to no open turn of their stream.
    pub strays: u64,
    /// Sightings that named no request: such a stream's turns cannot be told apart.
    pub unnamed: u64,
}

impl Turns {
    /// A decision showed this stream: under a new request her previous turn ends and a new one opens.
    pub fn sight(&mut self, sight: Sight) {
        let entry = self.open.entry(sight.stream).or_default();
        self.unnamed += u64::from(sight.request.is_none());
        if entry.turn.is_none() || sight.request != entry.request {
            entry.request = sight.request;
            if let Some((done, began)) = entry.turn.take() {
                self.done.entry(sight.stream).or_default().push(done);
                self.latencies.push(entry.last_seen - began);
            }
            // her work is what her steps move (her prompt past what she reused, known only once she resumes)
            let asked = match sight.phase {
                Phase::Prefill { remaining, at } => Some((remaining, at)),
                Phase::Decode => None,
            };
            let ready_at = Duration::from_secs_f64((sight.ready - sight.origin).max(0.0));
            entry.turn = Some((Turn { asked, unstarted: false, prompt: 0, at: 0, decode: 0, urgency: sight.urgency, ready_at }, sight.ready));
        }
        entry.last_seen = sight.seen;
    }

    /// A physical step moved this for one request.
    pub fn credit(&mut self, member: &Member<PersonaId>) {
        let hers = self.open.get_mut(&member.stream).filter(|entry| entry.request == Some(member.request)).and_then(|entry| entry.turn.as_mut());
        let Some((turn, _)) = hers else {
            self.strays += 1;
            return;
        };
        match member.phase {
            StepPhase::Prefill => {
                if turn.prompt == 0 {
                    turn.at = member.at;
                }
                turn.prompt += member.applied;
            }
            StepPhase::Decode => turn.decode += member.emitted,
        }
    }

    /// The record ended with its last decision at `last_issue`. A turn still open is censored at its age then, never
    /// dropped: the longest turns are the ones most likely open, so dropping them biases the tail low. Her last turn
    /// ended when she was last seen, unless she was still in the record's last decision.
    pub fn end(self, last_issue: f64) -> Ended {
        let Self { open, done: mut turns, mut latencies, strays, unnamed } = self;
        let mut censored = 0usize;
        for (stream, entry) in open {
            if let Some((done, began)) = entry.turn {
                turns.entry(stream).or_default().push(done);
                latencies.push(entry.last_seen - began);
                censored += usize::from(entry.last_seen >= last_issue);
            }
        }
        latencies.sort_by(f64::total_cmp);
        Ended { turns, latencies, censored, strays, unnamed }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_sage::decide::cases::lane::StepEnd;

    fn stream(n: u128) -> PersonaId {
        PersonaId(uuid::Uuid::from_u128(n))
    }

    /// Stream `of.0` shown at `seen` seconds under request `of.1`, prefilling `left` rows from row 100.
    fn sight(of: (u128, u8), seen: f64, left: u64) -> Sight {
        let phase = if left > 0 { Phase::Prefill { remaining: left, at: 100 } } else { Phase::Decode };
        Sight { stream: stream(of.0), request: Some(Request([of.1; 16])), urgency: Urgency::Content, phase, seen, ready: seen, origin: 0.0 }
    }

    /// A member of request `of.1` on stream `of.0` at `at`, moving `(applied, emitted)`.
    fn member(of: (u128, u8), at: u64, moved: (u64, u64)) -> Member<PersonaId> {
        let phase = if moved.1 > 0 { StepPhase::Decode } else { StepPhase::Prefill };
        Member { stream: stream(of.0), request: Request([of.1; 16]), bound: false, at, phase, applied: moved.0, expected: at + moved.0, emitted: moved.1, end: StepEnd::Continues }
    }

    // what this catches: a turn the record offered and never served (the M5, 2026-12-18: a 23-token Content one-off,
    // 29,863 decisions) read as zero work and dropped from the world, so the replay could not show the starvation it
    // was run to measure; and the opposite error, inventing work for a turn that asked for nothing.
    #[test]
    fn a_turn_the_record_never_served_replays_at_the_prefill_it_asked_for() {
        let unserved = Turn { prompt: 0, at: 0, decode: 0, urgency: Urgency::Content, ready_at: Duration::ZERO, asked: Some((23, 23)), unstarted: false };
        let replayed = unserved.as_asked();
        assert_eq!((replayed.prompt, replayed.at, replayed.decode, replayed.unstarted), (23, 23, 0, true), "her demand, no invented decode");
        let nothing = Turn { asked: None, ..unserved }.as_asked();
        assert!(nothing.prompt == 0 && nothing.decode == 0 && !nothing.unstarted, "asked for nothing: still the skipped turn");
        let reused = Turn { asked: Some((0, 4096)), ..unserved }.as_asked();
        assert!(reused.prompt == 0 && !reused.unstarted, "nothing left to prefill is not a demand");
        let served = Turn { prompt: 400, at: 1000, decode: 12, ..unserved }.as_asked();
        assert_eq!((served.prompt, served.at, served.decode, served.unstarted), (400, 1000, 12, false), "what her steps moved stands");
    }

    // what this catches: one outcome's summed tokens charged to the picked lead (the M5, 2026-12-31: 64% of decode
    // outcomes moved more than one token), and two requests of one stream read as one turn because her prompt never
    // grew between them.
    #[test]
    fn each_request_is_a_turn_credited_only_what_its_own_members_moved() {
        let mut turns = Turns::default();
        turns.sight(sight((1, 1), 0.0, 64));
        turns.sight(sight((2, 7), 0.0, 0));
        turns.credit(&member((1, 1), 100, (64, 0)));
        // one physical step decodes for both streams: each is credited its own token
        for of in [(1, 1), (2, 7)] {
            turns.credit(&member(of, 164, (1, 1)));
        }
        // her next request asks for less than the last one did: still a new turn
        turns.sight(sight((1, 2), 5.0, 8));
        turns.credit(&member((1, 2), 165, (8, 0)));
        let ended = turns.end(5.0);
        let moved = |n: u128| ended.turns.get(&stream(n)).map(|all| all.iter().map(|turn| (turn.prompt, turn.at, turn.decode)).collect::<Vec<_>>());
        assert_eq!(moved(1), Some(vec![(64, 100, 1), (8, 165, 0)]), "two requests, two turns, each its own rows and tokens");
        assert_eq!(moved(2), Some(vec![(0, 0, 1)]), "the co-stepped stream is credited its one token, not the step's two");
        assert_eq!((ended.strays, ended.unnamed, ended.censored), (0, 0, 1), "only the turn seen at the last decision is open");
    }

    // what this catches: a member of a request the lane never showed, or of a stream's earlier request, silently
    // added to whatever turn is open; and a stream shown without a request passing as accounted.
    #[test]
    fn what_cannot_be_placed_is_counted_and_credits_no_turn() {
        let mut turns = Turns::default();
        turns.sight(sight((1, 2), 0.0, 0));
        turns.credit(&member((1, 1), 50, (0, 1)));
        turns.credit(&member((9, 1), 50, (0, 1)));
        turns.sight(Sight { request: None, ..sight((3, 0), 1.0, 0) });
        let ended = turns.end(1.0);
        assert_eq!((ended.strays, ended.unnamed), (2, 1));
        assert_eq!(ended.turns.get(&stream(1)).map(|all| all.iter().map(|turn| turn.decode).sum::<u64>()), Some(0), "the stray moved nothing of hers");
    }
}
