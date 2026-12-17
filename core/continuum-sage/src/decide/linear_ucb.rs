//! A stock policy: a linear upper-confidence bandit with constraints, over any use case that states
//! its features and what its outcomes measured ([`Featured`]). Nothing in it knows a lane.
//! hot-path: the lane decides at every Core step.
//!
//! One [`Ridge`] predicts, for each admissible action, every physical target the use case measures:
//! target 0 is the value to maximize (the lane's tokens per second), the rest are loads to keep at or
//! under one (the lane's worst wait against its bound). An action is feasible when every load's
//! pessimistic prediction (mean plus one standard error) is at most one; among feasible actions the
//! one with the highest optimistic value (mean plus one standard error) is chosen, so what has been
//! tried least is tried until its standard error falls (optimism in the face of uncertainty). With no
//! feasible action the one with the lowest pessimistic load is chosen. No weight trades a load against
//! the value (Codex's alternative on #6280: predict physical outcomes, never a fixed penalty), and the
//! use case's envelope still forces whatever its bound requires.
//!
//! The confidence width is one standard error in the target's own measured units, so there is no
//! exploration constant: a target that varies little explores little.

use std::marker::PhantomData;
use std::num::NonZeroUsize;

use super::measured::Measured;
use super::open::Open;
use super::policy::{Choice, Param, Policy, PolicyId, Refused};
use super::record::Record;
use super::ridge::Ridge;
use super::use_case::UseCase;

/// A use case a linear learner can read: `D` features of a candidate action in a situation, each
/// scaled to about one, and `M` physical targets of an outcome.
pub trait Featured<const D: usize, const M: usize>: UseCase {
    fn features(situation: &Self::Situation, action: Self::Action) -> [f64; D];

    /// What the value (target 0) is learned against, where the use case can state it from what it measured.
    fn anchor(_situation: &Self::Situation, _action: Self::Action) -> Anchor {
        Anchor::Origin
    }

    /// What the outcome measured: target 0 maximized, the rest loads kept at or under one. `None`
    /// when it measured nothing to learn from.
    fn measured(outcome: &Self::Outcome) -> Option<[f64; M]>;
}

/// What an action's value is learned against. A value that spans orders of magnitude (the lane's finishing rate, one
/// over the work left) fitted as itself follows its few largest outcomes and prices the rest at anything, below zero
/// included; fitted as the factor off a stated rate, every outcome weighs alike, no price reaches zero and an unlearned
/// action is priced at the rate itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Anchor {
    /// Nothing is stated: the value is learned as it is measured.
    Origin,
    /// The value the use case's own measurements state for this action: what is learned is the logarithm of
    /// the factor off it, so twice and half are one distance and the factor is always above zero.
    Rate(f64),
}

impl Anchor {
    /// The learner's output as a value in the use case's unit.
    fn value(self, learned: f64) -> f64 {
        match self {
            Anchor::Origin => learned,
            Anchor::Rate(rate) => rate * learned.exp(),
        }
    }

    /// What the learner is taught for a measured value; `None` when either is nothing, which no
    /// factor describes.
    fn taught(self, value: f64) -> Option<f64> {
        match self {
            Anchor::Origin => Some(value),
            Anchor::Rate(rate) => (rate > 0.0 && value > 0.0).then(|| (value / rate).ln()),
        }
    }
}

/// The linear UCB over a [`Featured`] use case.
pub struct LinearUcb<U, const D: usize, const M: usize> {
    model: Ridge<D, M>,
    revision: u64,
    exploration: Exploration<M>,
    /// The taken action's feature row and anchor per open decision, taken from the situation at issue.
    open: Open<([f64; D], Anchor)>,
    use_case: PhantomData<fn() -> U>,
}

/// How its value's optimism is scaled. The incumbent's is the residual alone; the candidate also explores in the
/// value's declared unit, so a deterministic world (residual zero) still tries what it has not tried (Joel,
/// 2026-11-28: the grantor learns to make fewer first-guess mistakes). Loads stay priced by the residual alone in
/// both, so raising the value's optimism never makes an unseen action look infeasible (Codex).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Exploration<const M: usize> {
    Residual,
    /// Each target's unit, in its own measured units, declared by the use case: the value's is the least width it
    /// explores at, and every one is the scale of what its forgetting counts as ignorance rather than change.
    Units([f64; M]),
}

/// The name it registers under.
pub const NAME: &str = "linear-ucb";
/// The candidate's name: the same learner exploring at least in its value's declared unit.
pub const EXPLORING: &str = "linear-ucb-explore";

/// One admissible action as the learner priced it: what `choose` picks from, and what a trace records (Codex: means,
/// widths and admissibility per action).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Estimate<const M: usize> {
    pub mean: [f64; M],
    pub width: f64,
    /// Optimistic value, pessimistic load, and the load's mean.
    pub value: f64,
    pub load: f64,
    pub mean_load: f64,
    /// Every load's pessimistic prediction at or under one.
    pub feasible: bool,
}

impl<U, const D: usize, const M: usize> LinearUcb<U, D, M> {
    /// The incumbent. It remembers about `memory` outcomes (each older one weighs `1/e` less per `memory`).
    pub fn new(memory: NonZeroUsize) -> Self {
        Self { model: Ridge::new(memory), revision: 0, exploration: Exploration::Residual, open: Open::new(), use_case: PhantomData }
    }

    /// The candidate: as [`Self::new`], its value's optimism at least `unit` (the value target's declared unit), and
    /// forgetting at the rate its own surprise measures, `memory` its ceiling ([`Ridge::adapting`]).
    pub fn exploring(memory: NonZeroUsize, units: [f64; M]) -> Self {
        Self { model: Ridge::adapting(memory, units), revision: 0, exploration: Exploration::Units(units), open: Open::new(), use_case: PhantomData }
    }

    fn name(&self) -> &'static str {
        match self.exploration {
            Exploration::Residual => NAME,
            Exploration::Units(_) => EXPLORING,
        }
    }

    fn scale(&self, target: usize) -> f64 {
        match self.model.scale(target) {
            Measured::Value(scale) => scale,
            // no error seen yet: no width to add, so the first choices are the envelope's order
            Measured::Unmeasured => 0.0,
        }
    }

    /// What the fallback ranks by when no action is known to keep its loads: the incumbent, the pessimistic load; the
    /// candidate, the load's mean, so an action is never ruled out only for being untried (its width is ignorance,
    /// not load), which is how a refuted first guess is escaped (the fit lock-in trace, 2026-11-28: booking's mean load
    /// 0.87, pessimistic 3.36 from its untried width, against the tried guess's 2.26).
    fn fallback(&self, estimate: &Estimate<M>) -> f64 {
        match self.exploration {
            Exploration::Residual => estimate.load,
            Exploration::Units(_) => estimate.mean_load,
        }
    }

    /// The value's optimism scale: the residual, or for the candidate at least its declared unit.
    fn value_scale(&self) -> f64 {
        match self.exploration {
            Exploration::Residual => self.scale(0),
            Exploration::Units(units) => self.scale(0).max(units[0]),
        }
    }
}

impl<U: Featured<D, M>, const D: usize, const M: usize> LinearUcb<U, D, M> {
    /// One action priced: the one computation both `choose` and a trace read.
    fn estimate(&self, situation: &U::Situation, action: U::Action) -> Estimate<M> {
        let mut predicted = self.model.predict(&U::features(situation, action));
        let anchor = U::anchor(situation, action);
        let load = (1..M).map(|m| predicted.mean[m] + self.scale(m) * predicted.width).fold(f64::NEG_INFINITY, f64::max);
        let mean_load = (1..M).map(|m| predicted.mean[m]).fold(f64::NEG_INFINITY, f64::max);
        let value = anchor.value(predicted.mean[0] + self.value_scale() * predicted.width);
        predicted.mean[0] = anchor.value(predicted.mean[0]);
        Estimate { mean: predicted.mean, width: predicted.width, value, load, mean_load, feasible: load <= 1.0 }
    }

    /// Every admissible action priced, in order, into `into` (cleared): what a trace records.
    pub fn estimates(&self, situation: &U::Situation, admissible: &[U::Action], into: &mut Vec<Estimate<M>>) {
        into.clear();
        into.extend(admissible.iter().map(|action| self.estimate(situation, *action)));
    }
}

impl<U: Featured<D, M>, const D: usize, const M: usize> Policy<U> for LinearUcb<U, D, M> {
    fn id(&self) -> PolicyId {
        PolicyId { name: self.name(), parameters: self.revision }
    }

    /// The feasible action of highest optimistic value; with none feasible, the one of lowest pessimistic load.
    fn choose(&mut self, situation: &U::Situation, admissible: &[U::Action]) -> Choice {
        // (index, the estimate) of the best feasible, and of the safest
        let mut best: Option<(usize, Estimate<M>)> = None;
        let mut safest: Option<(usize, Estimate<M>)> = None;
        for (index, action) in admissible.iter().enumerate() {
            let estimate = self.estimate(situation, *action);
            if estimate.feasible && best.is_none_or(|(_, top)| estimate.value > top.value) {
                best = Some((index, estimate));
            }
            if safest.is_none_or(|(_, low)| self.fallback(&estimate) < self.fallback(&low)) {
                safest = Some((index, estimate));
            }
        }
        match best.or(safest) {
            Some((index, estimate)) => Choice { index, expected: Some(estimate.mean[0]) },
            None => Choice { index: 0, expected: None },
        }
    }

    fn issued(&mut self, record: &Record<U>, situation: &U::Situation) {
        if let Some(action) = record.action() {
            self.open.hold(record.id, (U::features(situation, action), U::anchor(situation, action)));
        }
    }

    fn learn(&mut self, record: &Record<U>) {
        let Some((features, anchor)) = self.open.take(record.id) else { return };
        let Some(mut measured) = record.outcome.as_ref().and_then(U::measured) else { return };
        let Some(taught) = anchor.taught(measured[0]) else { return };
        measured[0] = taught;
        match self.model.observe(&features, &measured) {
            Ok(()) => self.revision += 1,
            Err(refused) => continuum_base::probe!(class = "sage.decide.unlearned", use_case = U::NAME, refused = ?refused, "an outcome the linear learner could not take"),
        }
    }

    fn params(&self) -> &'static [&'static str] {
        &["memory"]
    }

    fn param(&self, name: &str) -> Option<Param> {
        (name == "memory").then(|| Param::Real(self.model.memory()))
    }

    /// The incumbent's bytes are its model's alone (unchanged, so a lane state saved before this restores). The
    /// candidate's begin with its identity: its name, each target's unit and its forgetting span, so a checkpoint of
    /// the incumbent, or of the candidate under other units, is refused whole rather than loaded as its own (Codex on
    /// 3bd37d50e3).
    fn save(&self, into: &mut Vec<u8>) {
        if let Exploration::Units(units) = self.exploration {
            into.extend_from_slice(EXPLORING.as_bytes());
            for unit in units {
                into.extend_from_slice(&unit.to_le_bytes());
            }
            let span = match self.model.forgetting() {
                super::ridge::Forgetting::Measured { span, .. } => span,
                super::ridge::Forgetting::Fixed => self.model.memory(),
            };
            into.extend_from_slice(&span.to_le_bytes());
        }
        self.model.save(into);
    }

    /// Empty bytes leave it unlearned; anything else is its own shape and identity or refused whole, its state
    /// untouched.
    fn load(&mut self, from: &[u8]) -> Result<(), Refused> {
        if from.is_empty() {
            return Ok(());
        }
        let refused = Refused::State { algorithm: self.name(), bytes: from.len() };
        let (model, span) = match self.exploration {
            Exploration::Residual => (from, None),
            Exploration::Units(units) => {
                let name = EXPLORING.as_bytes();
                let header = name.len() + 8 * (M + 1);
                if from.len() < header || &from[..name.len()] != name {
                    return Err(refused);
                }
                let real = |at: usize| from.get(at..at + 8).and_then(|bytes| bytes.try_into().ok()).map(f64::from_le_bytes);
                for (m, unit) in units.iter().enumerate() {
                    if real(name.len() + 8 * m) != Some(*unit) {
                        return Err(refused);
                    }
                }
                // a span outside its contract (not finite, under the floor, past the ceiling) is a corrupted checkpoint:
                // refused before the model is touched
                let span = real(name.len() + 8 * M).filter(|span| span.is_finite() && (D as f64..=self.model.memory()).contains(span)).ok_or(refused)?;
                (&from[header..], Some(span))
            }
        };
        self.model.load(model, self.name())?;
        if let Some(span) = span {
            self.model.restore_span(span);
        }
        self.revision += 1;
        Ok(())
    }
}
