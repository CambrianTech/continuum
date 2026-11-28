//! Stride: the lane's fairness by weight, one algorithm behind the lane's one decider (moved here from the
//! simulator's own `Slicer`, which decided apart from serving; ONE-FRAME-ONE-MEMORY.md, "Centralized and
//! distributed").
//!
//! - **Priority is how often she is chosen** (Joel, 2026-11-22: "a doubly more priority persona would be chosen more
//!   often or for longer"): twice the weight, twice the steps.
//! - **Her weight is her published need, live**: each urgency level doubles it, and each input waiting in her intake
//!   adds it once more.
//! - **Fair by stride**: each mind carries a pass, advanced by the engine time she used over her weight; the lowest
//!   pass among the offered actions leads. Nobody starves. A mind that was away starts at the floor of those
//!   present, banking no credit.
//! - The envelope keeps every wait inside its bound and forces finish-first; stride only chooses among what it
//!   offers, and prefers a batch with the same lead, which steps more minds for the same lead.

use std::fmt::Debug;


use crate::component::Urgency;

use super::super::policy::{Choice, Policy, PolicyId};
use super::super::record::{Record, Verdict};
use super::lane::{Action, Lane, Mind, Situation, SLOTS};

/// The registered name.
pub const NAME: &str = "stride";

/// Her share now: each urgency level doubles it, and each input waiting adds her weight once more (an unmeasured
/// intake adds nothing).
fn weight<K>(mind: &Mind<K>) -> f64 {
    let level = match mind.urgency {
        Urgency::Content => 1.0,
        Urgency::Want => 2.0,
        Urgency::Urgent => 4.0,
    };
    level * (1 + mind.waiting.value().unwrap_or(0)) as f64 // unwrap_or: an intake not published adds no share
}

/// Each mind's pass: engine seconds used over her weight. At most a node's minds, so a scan, never a map.
#[derive(Debug)]
pub struct Stride<K> {
    passes: Vec<(K, f64)>,
    /// The minds the last decision saw: one absent from it that appears again was away.
    present: Vec<K>,
}

impl<K> Stride<K> {
    pub fn new() -> Self {
        Self { passes: Vec::new(), present: Vec::new() }
    }
}

impl<K: Copy + PartialEq> Stride<K> {
    fn pass(&self, mind: &K) -> Option<f64> {
        self.passes.iter().find(|(key, _)| key == mind).map(|&(_, pass)| pass)
    }

    fn set(&mut self, mind: K, pass: f64) {
        match self.passes.iter_mut().find(|(key, _)| *key == mind) {
            Some(entry) => entry.1 = pass,
            None => self.passes.push((mind, pass)),
        }
    }

    /// A mind that was away (or is new) starts at the floor of those present: she banks no credit.
    fn arrive(&mut self, situation: &Situation<K>) {
        let minds = || situation.running.iter().chain(situation.ready.iter().take(SLOTS));
        let floor = minds().filter(|mind| self.present.contains(&mind.mind)).filter_map(|mind| self.pass(&mind.mind)).fold(None, |least: Option<f64>, pass| Some(least.map_or(pass, |least| least.min(pass)))); // map_or: the first pass is the floor so far
        for mind in minds() {
            if self.present.contains(&mind.mind) {
                continue;
            }
            let pass = match (self.pass(&mind.mind), floor) {
                (Some(own), Some(floor)) => own.max(floor),
                (None, Some(floor)) => floor,
                (Some(own), None) => own,
                (None, None) => 0.0,
            };
            self.set(mind.mind, pass);
        }
        self.present.clear();
        self.present.extend(minds().map(|mind| mind.mind));
    }
}

impl<K: Copy + Debug + PartialEq + Send + 'static> Policy<Lane<K>> for Stride<K> {
    fn id(&self) -> PolicyId {
        PolicyId { name: NAME, parameters: 0 }
    }

    fn choose(&mut self, situation: &Situation<K>, admissible: &[Action]) -> Choice {
        self.arrive(situation);
        let lead = |action: &Action| match action {
            Action::Continue | Action::Batch(_) => situation.running.as_ref(),
            Action::Switch(slot) => situation.ready.get(usize::from(*slot)),
            Action::Idle => None,
        };
        // the lowest pass leads; with the same lead, a batch (it steps more), then continuing (it switches nothing)
        let rank = |action: &Action| match action {
            Action::Batch(_) => 0u8,
            Action::Continue => 1,
            Action::Switch(_) => 2,
            Action::Idle => 3,
        };
        let pass = |action: &Action| lead(action).and_then(|mind| self.pass(&mind.mind)).unwrap_or(f64::INFINITY); // unwrap_or: an action that steps no one comes last
        let best = admissible.iter().enumerate().min_by(|(_, a), (_, b)| pass(a).total_cmp(&pass(b)).then(rank(a).cmp(&rank(b))));
        match best {
            Some((index, _)) => Choice { index, expected: None },
            None => Choice { index: 0, expected: None },
        }
    }

    /// The step's engine time, over each stepped mind's weight, advances her pass.
    fn learn(&mut self, record: &Record<Lane<K>>) {
        let (Some(outcome), Verdict::Chosen { action, .. } | Verdict::Forced(action)) = (record.outcome, record.verdict) else { return };
        let situation = &record.situation;
        let beside = match action {
            Action::Batch(mask) => mask,
            Action::Continue | Action::Switch(_) | Action::Idle => 0,
        };
        let lead = match action {
            Action::Continue | Action::Batch(_) => situation.running.as_ref(),
            Action::Switch(slot) => situation.ready.get(usize::from(slot)),
            Action::Idle => None,
        };
        let stepped = lead.into_iter().chain(situation.ready.iter().take(SLOTS).enumerate().filter(|&(slot, _)| beside >> slot & 1 == 1).map(|(_, mind)| mind));
        let used = outcome.engine.saturating_sub(outcome.switching);
        for mind in stepped {
            let pass = self.pass(&mind.mind).unwrap_or(0.0) + used.as_secs_f64() / weight(mind); // unwrap_or: a mind first seen in a record starts at 0
            self.set(mind.mind, pass);
        }
    }
}
