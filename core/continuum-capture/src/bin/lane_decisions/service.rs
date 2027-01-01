//! What each request was served, read from the members of every physical step (`--service`).
//!
//! A lane outcome names every stream the step moved ([`Member`]): one decision can step several, so its summed tokens
//! are no one stream's (the M5, 2026-12-31: 64% of decode outcomes moved more than one token, all of it charged to the
//! picked lead by the reader before this one). Here a request's work is the sum of its own members and nothing else:
//! an outcome with no member credits nobody, and is counted.
//!
//! Read as the producer writes it, nothing repaired:
//! - a position is checked only across two consecutive members of one request when the first ended `Continues`; a
//!   failed, withdrawn or retried step says nothing about the rows it left, and neither does another request;
//! - `bound` marks an entry onto the Core, never a proven copy;
//! - a step's engine and switching time are the group's, counted once a decision, never per member.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::cases::lane::{Member, Outcome, Request, StepEnd, StepPhase};

/// One request's service, summed over its members.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Served {
    pub stream: PersonaId,
    /// Where its first prefill step began: what it reused.
    pub began_at: Option<u64>,
    /// Rows its prefill steps landed.
    pub prefilled: u64,
    /// Tokens it emitted.
    pub decoded: u64,
    /// Physical steps it was a member of, zero-progress ones included.
    pub steps: u64,
    /// Steps it entered the Core on.
    pub entries: u64,
    /// How its latest step ended.
    pub end: StepEnd,
}

/// Two consecutive members of one request whose positions do not meet: the first continued at `expected`, the
/// next began at `next`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Break {
    pub stream: PersonaId,
    pub from: u64,
    pub applied: u64,
    pub expected: u64,
    pub next: u64,
}

/// Every request's service over a record.
#[derive(Debug, Default)]
pub struct Service {
    served: HashMap<[u8; 16], Served>,
    /// Requests in the order their first member appears.
    order: Vec<Request>,
    /// Each request's latest member, while it continues.
    continuing: HashMap<[u8; 16], Member<PersonaId>>,
    pub breaks: Vec<Break>,
    /// Steps by how many streams they moved.
    pub widths: BTreeMap<usize, u64>,
    /// Steps whose members were not all in one phase.
    pub mixed: u64,
    /// Outcomes that moved tokens and name no member: service nobody is credited with.
    pub unaccounted: u64,
    /// Engine time of every step with a member, each counted once.
    pub engine: Duration,
}

impl Service {
    pub fn observe(&mut self, outcome: &Outcome<PersonaId>) {
        let members = outcome.members();
        if members.is_empty() {
            self.unaccounted += u64::from(matches!(outcome.tokens, continuum_sage::decide::Measured::Value(moved) if moved > 0));
            return;
        }
        *self.widths.entry(members.len()).or_default() += 1;
        self.mixed += u64::from(members.iter().any(|member| member.phase != members[0].phase));
        self.engine += outcome.engine;
        for member in members {
            self.credit(member);
        }
    }

    fn credit(&mut self, member: &Member<PersonaId>) {
        let key = member.request.0;
        if let Some(before) = self.continuing.get(&key) {
            if before.expected != member.at {
                self.breaks.push(Break { stream: member.stream, from: before.at, applied: before.applied, expected: before.expected, next: member.at });
            }
        }
        match member.end {
            StepEnd::Continues => self.continuing.insert(key, *member),
            StepEnd::Done | StepEnd::Withdrawn | StepEnd::Failed | StepEnd::Retry => self.continuing.remove(&key),
        };
        let served = self.served.entry(key).or_insert_with(|| {
            self.order.push(member.request);
            Served { stream: member.stream, began_at: None, prefilled: 0, decoded: 0, steps: 0, entries: 0, end: member.end }
        });
        if member.phase == StepPhase::Prefill {
            served.began_at.get_or_insert(member.at);
            served.prefilled += member.applied;
        }
        served.decoded += member.emitted;
        served.steps += 1;
        served.entries += u64::from(member.bound);
        served.end = member.end;
    }

    /// What `request` was served, when any step named it.
    #[cfg(test)]
    pub fn of(&self, request: Request) -> Option<&Served> {
        self.served.get(&request.0)
    }

    /// Every request, in the order each was first served.
    pub fn requests(&self) -> impl Iterator<Item = (Request, &Served)> + '_ {
        self.order.iter().filter_map(|request| self.served.get(&request.0).map(|served| (*request, served)))
    }

    /// Under `heading`, counts and positions only: a request and a stream by their ids.
    pub fn print(&self, heading: &str) {
        let steps: u64 = self.widths.values().sum();
        let mut ends: BTreeMap<&'static str, u64> = BTreeMap::new();
        for (_, served) in self.requests() {
            *ends.entry(name(served.end)).or_default() += 1;
        }
        let mut lines = vec![
            heading.to_owned(),
            format!("  service: {} requests over {steps} physical steps, {:.0} s of engine time; steps by width {:?}; mixed-phase steps {}; outcomes moving tokens with no member {}", self.order.len(), self.engine.as_secs_f64(), self.widths, self.mixed, self.unaccounted),
            format!("  requests by how their latest step ended: {ends:?}"),
        ];
        for (request, served) in self.requests() {
            lines.push(format!("    request {} stream {}: prefill from {:?} +{} rows, {} emitted, {} steps, {} entries, {}", uuid::Uuid::from_bytes(request.0), served.stream.0, served.began_at, served.prefilled, served.decoded, served.steps, served.entries, name(served.end)));
        }
        lines.push(format!("  position breaks between consecutive continuing steps of one request: {}", self.breaks.len()));
        for found in self.breaks.iter().take(SHOWN) {
            lines.push(format!("    stream {}: at {} wrote {} expected {} then {}", found.stream.0, found.from, found.applied, found.expected, found.next));
        }
        println!("{}", lines.join("\n"));
    }
}

/// Breaks listed before the count alone stands: enough to see whether they share a shape.
const SHOWN: usize = 12;

fn name(end: StepEnd) -> &'static str {
    match end {
        StepEnd::Continues => "continues",
        StepEnd::Done => "done",
        StepEnd::Withdrawn => "withdrawn",
        StepEnd::Failed => "failed",
        StepEnd::Retry => "retry",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_sage::decide::cases::lane::Waited;
    use continuum_sage::decide::Measured;

    fn stream(n: u128) -> PersonaId {
        PersonaId(uuid::Uuid::from_u128(n))
    }

    /// A member of request `of.1` on stream `of.0` at `at`, moving `(applied, emitted)`.
    fn member(of: (u128, u8), at: u64, moved: (u64, u64), end: StepEnd) -> Member<PersonaId> {
        let phase = if moved.1 > 0 || moved == (0, 0) { StepPhase::Decode } else { StepPhase::Prefill };
        Member { stream: stream(of.0), request: Request([of.1; 16]), bound: false, at, phase, applied: moved.0, expected: at + moved.0, emitted: moved.1, end }
    }

    fn step(members: &[Member<PersonaId>], tokens: u64) -> Outcome<PersonaId> {
        Outcome { members: members.to_vec(), tokens: Measured::Value(tokens), engine: Duration::from_millis(40), waited: Waited::Nobody, switching: Duration::ZERO, served: Measured::Unmeasured }
    }

    // what this catches: a step that moved two streams charged to one (the lead read 2 tokens where each stream made
    // 1), a zero-progress member dropped from a request's steps, or an outcome with no member crediting somebody.
    #[test]
    fn a_request_is_served_what_its_own_members_moved() {
        let mut service = Service::default();
        service.observe(&step(&[member((1, 1), 100, (64, 0), StepEnd::Continues)], 64));
        service.observe(&step(&[member((1, 1), 164, (1, 1), StepEnd::Continues), member((2, 2), 900, (1, 1), StepEnd::Continues)], 2));
        service.observe(&step(&[member((1, 1), 165, (0, 0), StepEnd::Continues), member((2, 2), 901, (1, 1), StepEnd::Done)], 1));
        service.observe(&step(&[], 5));
        let first = service.of(Request([1; 16])).expect("served");
        assert_eq!((first.began_at, first.prefilled, first.decoded, first.steps, first.end), (Some(100), 64, 1, 3, StepEnd::Continues));
        let second = service.of(Request([2; 16])).expect("served");
        assert_eq!((second.began_at, second.prefilled, second.decoded, second.steps, second.end), (None, 0, 2, 2, StepEnd::Done));
        assert_eq!((service.unaccounted, service.widths.get(&2).copied(), service.mixed, service.engine), (1, Some(2), 0, Duration::from_millis(120)));
        assert!(service.breaks.is_empty(), "every continuing step met the next: {:?}", service.breaks);
    }

    // what this catches: a real visual transition being confused with a one-position error.
    #[test]
    fn visual_rows_keep_physical_credit_across_a_logical_position_change() {
        for at in [23413, 23414] {
            let mut service = Service::default();
            let mut last = member((1, 1), 23559, (8, 0), StepEnd::Continues);
            last.expected = 23413;
            service.observe(&step(&[last], 8));
            service.observe(&step(&[member((1, 1), at, (1, 1), StepEnd::Done)], 1));
            assert_eq!(service.of(last.request).map(|r| r.prefilled), Some(8));
            assert_eq!(service.breaks.len(), usize::from(at != 23413));
        }
    }

    // what this catches: switching to logical positions at the image boundary when text still follows.
    #[test]
    fn trailing_text_stays_physical_until_the_whole_walk_completes() {
        for text_at in [23559, 23405] {
            let mut service = Service::default();
            let image = member((1, 1), 23359, (200, 0), StepEnd::Continues);
            let mut text = member((1, 1), text_at, (8, 0), StepEnd::Continues);
            text.expected = 23413;
            service.observe(&step(&[image], 200));
            service.observe(&step(&[text], 8));
            service.observe(&step(&[member((1, 1), 23413, (1, 1), StepEnd::Done)], 1));
            assert_eq!(service.of(text.request).map(|r| r.prefilled), Some(208));
            assert_eq!(service.breaks.len(), usize::from(text_at != 23559));
        }
    }

    // what this catches: a position gap between two continuing steps going unseen, or one invented after a step that
    // failed, was withdrawn or is retried (those say nothing about the rows they left) or across two requests.
    #[test]
    fn positions_are_checked_only_between_continuing_steps_of_one_request() {
        let mut service = Service::default();
        service.observe(&step(&[member((1, 1), 0, (64, 0), StepEnd::Continues)], 64));
        service.observe(&step(&[member((1, 1), 70, (64, 0), StepEnd::Failed)], 0));
        service.observe(&step(&[member((1, 1), 0, (64, 0), StepEnd::Retry)], 0));
        service.observe(&step(&[member((1, 1), 64, (64, 0), StepEnd::Done)], 64));
        service.observe(&step(&[member((1, 3), 500, (8, 0), StepEnd::Continues)], 8));
        assert_eq!(service.breaks, [Break { stream: stream(1), from: 0, applied: 64, expected: 64, next: 70 }], "the one gap after a continuing step");
    }
}
