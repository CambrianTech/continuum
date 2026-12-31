//! When a thing sent to a stream reaches her attention (`--long-turn`): at her turn's end, as the node runs today, or
//! at the next eligible step of the turn she is in (Joel, 2026-12-31, after a viewer answered 257 s late about a scene
//! that had changed twice while she generated: the turn must stop being the unit of perception).
//!
//! At the next step, a thing sent inside her running turn is appended to her stream after what she has generated so
//! far: its rows are prefilled at her current depth and her decode continues with it in view. What this prices, each
//! part explicit and none assumed:
//! - PREP: the time from sent to ready to append (capture, resize, projection), as the node measured it for that
//!   thing (`stimuli::Sent`);
//! - APPEND: the thing's own rows, prefilled as a step of hers at her depth by her own measured chunk curve; the lane
//!   decides that step like any other, so peers may be served first;
//! - TOOL SYNTAX IN PROGRESS: spans of a turn's decoded tokens in which nothing may be appended (`Blocked`), read from
//!   her captured output; a step inside one holds the thing to the first step past it;
//! - COALESCING: scenes pending together are one append of the current one (the camera's current opening), lines are
//!   each appended;
//! - A TRAILING PARTIAL TURN: a thing appended whose turn ends, or whose run ends, before she decodes again has no
//!   first token after it: unknown, never zero.
//!
//! What it does not change: every recorded turn still replays with its own prompt and decode length. Whether seeing a
//! thing sooner shortens or redirects what she generates is hers and is not modelled; the number here is how soon she
//! COULD have seen it and what the append cost the node.

use std::collections::HashMap;
use std::time::Duration;

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::Measured;

use super::stimuli::{Sent, Stimulus, Watched};

/// When a thing sent inside a running turn reaches her.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// As the node runs: her next turn's prompt.
    TurnEnd,
    /// Appended at the next eligible step of the turn she is in.
    NextStep,
}

/// Costs supplied for things whose own were not kept (`--append`): labelled as supplied wherever they are used.
#[derive(Debug, Clone, Copy)]
pub struct Append {
    pub scene_rows: u64,
    pub line_rows: u64,
    pub prep: Duration,
}

impl Append {
    /// `sent` with each cost the node did not keep taken from these.
    pub fn supply(self, sent: Sent) -> Sent {
        let rows = match sent.kind {
            Stimulus::Scene => self.scene_rows,
            Stimulus::Line => self.line_rows,
        };
        Sent {
            rows: match sent.rows {
                Measured::Unmeasured => Measured::Value(rows),
                kept => kept,
            },
            prep: match sent.prep {
                Measured::Unmeasured => Measured::Value(self.prep),
                kept => kept,
            },
            ..sent
        }
    }
}

/// Decoded tokens `from..until` of a stream's turn (by its order in the record) in which nothing may be appended: she
/// is inside a tool call's syntax.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Blocked {
    pub turn: usize,
    pub from: u64,
    pub until: u64,
}

/// Where a stream's running turn stands when a decision is about to offer her.
#[derive(Debug, Clone, Copy)]
pub struct Standing {
    /// Her turn's order in the record.
    pub turn: usize,
    /// Her turn's first step.
    pub began: Duration,
    pub now: Duration,
    /// Tokens her turn has decoded so far.
    pub decoded: u64,
}

/// One append: the things it carried and what became of it. Each time absent is unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Landed {
    pub stream: PersonaId,
    /// When each thing it carried was sent.
    pub sent: Vec<Duration>,
    pub rows: u64,
    /// When it joined her prompt: the first eligible decision.
    pub joined: Duration,
    /// When its last row was applied.
    pub landed: Option<Duration>,
    /// Her first decoded token with it in view.
    pub token: Option<Duration>,
}

/// One run's appends.
#[derive(Debug, Default)]
pub struct Deliveries {
    /// Per stream, how many of its things sent are settled (appended, in a prompt, or unpriced).
    taken: HashMap<PersonaId, usize>,
    /// Per stream, the append not yet seen, by its place in `landed`.
    open: HashMap<PersonaId, usize>,
    pub landed: Vec<Landed>,
    /// Things left to her turn's end because the node did not measure a cost they need.
    pub unpriced: u64,
    /// Decisions at which a thing was ready and she was inside tool syntax.
    pub held: u64,
}

impl Deliveries {
    /// The rows to append to `watched`'s running turn now: zero when nothing is ready, one append is still unseen, or
    /// she is inside tool syntax.
    pub fn due(&mut self, watched: &Watched, standing: Standing) -> u64 {
        let taken = self.taken.entry(watched.stream).or_default();
        // what was sent before her turn began is her prompt's, or an earlier turn's
        while watched.sent.get(*taken).is_some_and(|sent| sent.at <= standing.began) {
            *taken += 1;
        }
        if self.open.contains_key(&watched.stream) {
            return 0;
        }
        // the things ready to append now, in the order sent; one whose prep was not measured is left to her turn's end
        let mut things: Vec<Sent> = Vec::new();
        let mut passed = 0usize;
        for sent in watched.sent[*taken..].iter().take_while(|sent| sent.at <= standing.now) {
            match sent.prep {
                Measured::Value(prep) if sent.at + prep <= standing.now => things.push(*sent),
                Measured::Value(_) => break,
                Measured::Unmeasured => self.unpriced += 1,
            }
            passed += 1;
        }
        if things.is_empty() {
            *taken += passed;
            return 0;
        }
        if watched.blocked.iter().any(|span| span.turn == standing.turn && (span.from..span.until).contains(&standing.decoded)) {
            self.unpriced -= (passed - things.len()) as u64; // counted again at the step that takes them
            self.held += 1;
            return 0;
        }
        *taken += passed;
        // scenes pending together are one append of the current one; each line is its own rows
        let scene = things.iter().rev().find(|sent| sent.kind == Stimulus::Scene).map(|sent| sent.rows);
        let lines = things.iter().filter(|sent| sent.kind == Stimulus::Line).map(|sent| sent.rows);
        let mut rows = 0u64;
        for part in scene.into_iter().chain(lines) {
            let Measured::Value(part) = part else {
                self.unpriced += things.len() as u64;
                return 0;
            };
            rows += part;
        }
        self.open.insert(watched.stream, self.landed.len());
        self.landed.push(Landed { stream: watched.stream, sent: things.iter().map(|sent| sent.at).collect(), rows, joined: standing.now, landed: None, token: None });
        rows
    }

    /// A step of `stream` ended at `at`: a prefill step that left `left` rows of her prompt, or a decode step.
    pub fn stepped(&mut self, stream: PersonaId, at: Duration, left: Option<u64>) {
        let Some(&index) = self.open.get(&stream) else { return };
        let Some(open) = self.landed.get_mut(index) else { return };
        match (left, open.landed) {
            (Some(0), None) => open.landed = Some(at),
            (None, Some(_)) => {
                open.token = Some(at);
                self.open.remove(&stream);
            }
            _ => {}
        }
    }

    /// `stream`'s turn ended: an append she has not decoded past stays without its first token.
    pub fn turn_ended(&mut self, stream: PersonaId) {
        self.open.remove(&stream);
    }

    /// One run's account of its appends: a line each, then what could not be priced or was held.
    pub fn report(&self) {
        let after = |from: Duration, to: Option<Duration>| match to {
            Some(to) => format!("{:.1}", to.saturating_sub(from).as_secs_f64()),
            None => "unknown".to_owned(),
        };
        let mut lines: Vec<String> = Vec::with_capacity(self.landed.len() + 1);
        for landed in &self.landed {
            let Some(first) = landed.sent.first().copied() else { continue };
            lines.push(format!(
                "      appended to stream {}: {} things sent from {:.0} s as {} rows; joined her prompt +{:.1} s, last row applied +{} s, her first token after +{} s",
                landed.stream.0,
                landed.sent.len(),
                first.as_secs_f64(),
                landed.rows,
                landed.joined.saturating_sub(first).as_secs_f64(),
                after(first, landed.landed),
                after(first, landed.token),
            ));
        }
        lines.push(format!("      appends {}; things unpriced (a cost the node did not measure) {}; decisions held inside tool syntax {}", self.landed.len(), self.unpriced, self.held));
        println!("{}", lines.join("\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(n: u128) -> PersonaId {
        PersonaId(uuid::Uuid::from_u128(n))
    }

    fn s(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    /// Things sent at these seconds, a scene 200 rows and a line 12, each ready 2 s after it was sent.
    fn watched(sent: &[(u64, Stimulus)], blocked: &[Blocked]) -> Watched {
        let costs = Append { scene_rows: 200, line_rows: 12, prep: s(2) };
        Watched { stream: stream(1), sent: sent.iter().map(|(at, kind)| costs.supply(Sent::unpriced(s(*at), *kind))).collect(), native: Vec::new(), decoded: Vec::new(), blocked: blocked.to_vec() }
    }

    fn standing(now: u64, decoded: u64) -> Standing {
        Standing { turn: 0, began: s(10), now: s(now), decoded }
    }

    // what this catches: a thing appended before its prep is done or one sent before her turn began appended twice
    // (it is her prompt's); two scenes pending appended as two frames; a second append joining while the first is
    // unseen; and a first token claimed before the append's last row landed.
    #[test]
    fn a_thing_sent_inside_her_turn_is_one_append_at_the_first_ready_step_and_seen_at_her_next_token() {
        let her = watched(&[(5, Stimulus::Scene), (20, Stimulus::Scene), (21, Stimulus::Line), (22, Stimulus::Scene), (40, Stimulus::Scene)], &[]);
        let mut run = Deliveries::default();
        assert_eq!(run.due(&her, standing(21, 30)), 0, "the scene sent at 20 is not prepared until 22");
        assert_eq!(run.due(&her, standing(24, 60)), 212, "two scenes are the current one, the line its own rows");
        assert_eq!(run.due(&her, standing(43, 90)), 0, "one append at a time");
        run.stepped(stream(1), s(25), None);
        run.stepped(stream(1), s(26), Some(100));
        run.stepped(stream(1), s(27), Some(0));
        run.stepped(stream(1), s(28), None);
        assert_eq!(run.landed, [Landed { stream: stream(1), sent: vec![s(20), s(21), s(22)], rows: 212, joined: s(24), landed: Some(s(27)), token: Some(s(28)) }]);
        assert_eq!(run.due(&her, standing(43, 91)), 200, "the next thing joins once the first is seen");
    }

    // what this catches: an append landing inside a tool call's syntax; a thing priced with a cost the node never
    // measured; and a turn that ends before she decodes again reported with a first token.
    #[test]
    fn tool_syntax_holds_an_append_an_unmeasured_cost_prices_none_and_a_trailing_turn_has_no_token() {
        let her = watched(&[(20, Stimulus::Scene)], &[Blocked { turn: 0, from: 50, until: 70 }]);
        let mut run = Deliveries::default();
        assert_eq!(run.due(&her, standing(30, 60)), 0);
        assert_eq!(run.held, 1);
        assert_eq!(run.due(&her, standing(31, 70)), 200, "the first step past the call");
        run.stepped(stream(1), s(32), Some(0));
        run.turn_ended(stream(1));
        assert_eq!(run.landed.first().map(|landed| (landed.landed, landed.token)), Some((Some(s(32)), None)));
        let mut unmeasured = Deliveries::default();
        let unkept = Watched { sent: vec![Sent::unpriced(s(20), Stimulus::Scene), Sent { rows: Measured::Unmeasured, ..her.sent[0] }], blocked: Vec::new(), ..her };
        assert_eq!(unmeasured.due(&unkept, standing(31, 70)), 0);
        assert_eq!(unmeasured.due(&unkept, standing(32, 71)), 0);
        assert_eq!((unmeasured.unpriced, unmeasured.landed.len()), (2, 0), "each counted once, left to her turn's end");
    }
}
