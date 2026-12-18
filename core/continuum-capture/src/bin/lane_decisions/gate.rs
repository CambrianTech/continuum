//! The lane's gate over a node's own record (`--gate`): every recorded situation is given to the envelope this
//! binary was built with, and what it forces is counted beside what the record did. Static: each situation is the
//! one the live lane saw, so a different pick's effect on later situations is NOT in these numbers (that is
//! `--world`). Build it from two trees to compare two gates over the same record (card f6b59590: a Content turn
//! offered in 29,863 decisions and never chosen, the M5, 2026-12-18 19:25-19:55Z).

use std::time::Duration;

use continuum_capture::decision_frames::{RecordedEvent, RecordedVerdict};
use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::cases::lane::{Action, Lane, Mind, Phase, Situation};
use continuum_sage::decide::{Gate, UseCase};

use super::Window;

/// What the gate does with a situation that holds a waiting dream (a ready mind with no wait bound).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Dream {
    /// Forced onto the Core alone: a switch to her.
    Switched,
    /// Forced into the running mind's batch step.
    Batched,
    /// Forced elsewhere (continue, another mind, idle): she waits.
    ForcedPast,
    /// Left to the policy with a switch to her admissible.
    Offered,
    /// Left to the policy with no action that serves her.
    Excluded,
}

fn dream(mind: &Mind<PersonaId>) -> bool {
    mind.deadline.is_none()
}

fn serves(action: Action, dreams: u64) -> Option<Dream> {
    match action {
        Action::Switch(slot) if dreams & (1 << slot) != 0 => Some(Dream::Switched),
        Action::Batch(mask) if mask & dreams != 0 => Some(Dream::Batched),
        Action::Switch(_) | Action::Batch(_) | Action::Continue | Action::Idle => None,
    }
}

fn classify(situation: &Situation<PersonaId>, admissible: &mut Vec<Action>) -> Option<(Dream, Duration, bool)> {
    let dreams = situation.ready.iter().enumerate().filter(|(_, mind)| dream(mind)).fold(0u64, |mask, (slot, _)| mask | (1 << slot));
    let oldest = situation.ready.iter().filter(|mind| dream(mind)).max_by_key(|mind| mind.waited)?;
    admissible.clear();
    let what = match Lane::<PersonaId>::envelope(situation, admissible) {
        Gate::Forced(action) => match serves(action, dreams) {
            Some(served) => served,
            None => Dream::ForcedPast,
        },
        Gate::Choose if admissible.iter().any(|action| serves(*action, dreams).is_some()) => Dream::Offered,
        Gate::Choose => Dream::Excluded,
        Gate::Defer(_) => Dream::ForcedPast,
    };
    Some((what, oldest.waited, matches!(oldest.phase, Phase::Prefill { .. })))
}

#[derive(Default)]
struct Tally {
    decisions: u64,
    with_dream: u64,
    by: std::collections::BTreeMap<(Dream, bool), u64>,
    recorded_served: u64,
    oldest: Duration,
    running_bounded: u64,
}

/// What the envelope costs on this machine as the ready set widens (`--gate` prints it last): each recorded situation
/// timed once through the built envelope, grouped by how many minds were ready. The policy's choice among the
/// admissible actions and the capture of the decision are not in it: this is the gate's own cost only.
fn cost_by_width(windows: &[&Window]) {
    let mut by: std::collections::BTreeMap<usize, Vec<u64>> = std::collections::BTreeMap::new();
    let mut admissible = Vec::new();
    for window in windows {
        for (_, event) in &window.events {
            let RecordedEvent::Issued(issue) = event else { continue };
            admissible.clear();
            let began = std::time::Instant::now();
            let gate = Lane::<PersonaId>::envelope(&issue.situation, &mut admissible);
            let nanos = began.elapsed().as_nanos() as u64; // u128 to u64: a gate call is far under 584 years
            std::hint::black_box(gate);
            let width = issue.situation.ready.len();
            by.entry(width.next_power_of_two()).or_default().push(nanos);
        }
    }
    println!("gate cost by ready width (upper bound of each range; one timed call per recorded situation, this machine):");
    for (width, mut nanos) in by {
        nanos.sort_unstable();
        let at = |p: f64| nanos[((nanos.len() - 1) as f64 * p) as usize];
        println!("    ready <= {width:>3}: {:>7} decisions, p50 {} ns, p90 {} ns, p99 {} ns", nanos.len(), at(0.5), at(0.9), at(0.99));
    }
}

pub fn run(windows: &[&Window]) {
    let mut admissible = Vec::new();
    for window in windows {
        let mut tally = Tally::default();
        for (_, event) in &window.events {
            let RecordedEvent::Issued(issue) = event else { continue };
            tally.decisions += 1;
            let Some((what, waited, prefilling)) = classify(&issue.situation, &mut admissible) else { continue };
            tally.with_dream += 1;
            *tally.by.entry((what, prefilling)).or_default() += 1;
            tally.oldest = tally.oldest.max(waited);
            tally.running_bounded += u64::from(issue.situation.running.as_ref().is_some_and(|running| running.deadline.is_some()));
            let dreams = issue.situation.ready.iter().enumerate().filter(|(_, mind)| dream(mind)).fold(0u64, |mask, (slot, _)| mask | (1 << slot));
            let did = match &issue.verdict {
                RecordedVerdict::Forced(action) | RecordedVerdict::Chosen { action, .. } => serves(*action, dreams),
                RecordedVerdict::Vacant | RecordedVerdict::Refused { .. } | RecordedVerdict::Deferred(_) => None,
            };
            tally.recorded_served += u64::from(did.is_some());
        }
        println!(
            "gate window {} [{}s, {}s): {} decisions, {} with a dream waiting (running bounded in {}), oldest dream {:.0} s; the record served a dream in {}",
            window.head.index,
            window.head.from.as_secs(),
            window.head.to.as_secs(),
            tally.decisions,
            tally.with_dream,
            tally.running_bounded,
            tally.oldest.as_secs_f64(),
            tally.recorded_served
        );
        for ((what, prefilling), count) in &tally.by {
            println!("    this gate: {what:?} ({}) {count}", if *prefilling { "oldest dream prefilling" } else { "oldest dream decoding" });
        }
    }
    cost_by_width(windows);
}
