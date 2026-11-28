//! Selection: the fittest survives (ONE-FRAME-ONE-MEMORY.md, "The fittest survives"; Joel, 2026-11-28: "the stock
//! learner can keep the equilibrium while the complex ml finds better solutions. It's a bit like an evolutionary
//! algorithm"). A policy over policies, so the decider and every use case are unchanged: the incumbent serves; a
//! challenger takes every other decision, so both are scored on the same stream of situations; every closed record
//! teaches both; each chosen decision is scored for the policy that chose it (named in its record, so a challenger
//! carries its own name). After `warmup` scored decisions each, a significant difference decides, loads first: the
//! one that breaks its loads less often wins; with loads alike, the one of higher value. A challenger that wins is
//! promoted and the incumbent retired; one that loses, or shows no difference within `window`, is retired. The
//! envelope's hard bounds are never relaxed: either policy chooses only among what the envelope offered.

use std::num::NonZeroUsize;

use super::linear_ucb::Featured;
use super::policy::{Choice, Param, Policy, PolicyId};
use super::record::{Record, Verdict};
use super::use_case::UseCase;

/// A running mean and its spread (Welford), for a significance test without keeping the samples.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Running {
    n: u64,
    mean: f64,
    squares: f64,
}

impl Running {
    fn add(&mut self, sample: f64) {
        self.n += 1;
        let delta = sample - self.mean;
        self.mean += delta / self.n as f64;
        self.squares += delta * (sample - self.mean);
    }

    /// The variance of the mean: the spread over the count.
    fn variance_of_mean(&self) -> f64 {
        match self.n {
            0 | 1 => 0.0,
            n => self.squares / (n - 1) as f64 / n as f64,
        }
    }
}

/// One policy's scored decisions: how often an outcome broke a load, and its value.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Score {
    broke: Running,
    value: Running,
}

/// Which of two is better, when the difference is clear: beyond two standard errors of the difference.
fn clearly(ours: &Running, theirs: &Running) -> Option<bool> {
    let difference = theirs.mean - ours.mean;
    let error = (ours.variance_of_mean() + theirs.variance_of_mean()).sqrt();
    (difference.abs() > 2.0 * error && difference != 0.0).then_some(difference > 0.0)
}

/// What selection decided, in order: a trace of the population's history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selected {
    /// The challenger was better and serves now; the incumbent is retired.
    Promoted { winner: &'static str, retired: &'static str },
    /// The challenger was worse, or showed no difference within the window, and is retired.
    Retired { challenger: &'static str, serving: &'static str, worse: bool },
}

/// The incumbent serving, a challenger beside it, and the history of what was selected.
pub struct Selection<U: UseCase, const D: usize, const M: usize> {
    serving: Box<dyn Policy<U>>,
    challenger: Option<Box<dyn Policy<U>>>,
    scores: (Score, Score),
    warmup: NonZeroUsize,
    window: NonZeroUsize,
    challengers_turn: bool,
    history: Vec<Selected>,
}

/// The name it registers under.
pub const NAME: &str = "selection";

impl<U: Featured<D, M>, const D: usize, const M: usize> Selection<U, D, M> {
    /// `serving` holds the equilibrium; `challenger` (its own name) competes beside it, decided after `warmup`
    /// scored decisions each, retired at `window` with no clear difference.
    pub fn new(serving: Box<dyn Policy<U>>, challenger: Box<dyn Policy<U>>, warmup: NonZeroUsize, window: NonZeroUsize) -> Self {
        Self { serving, challenger: Some(challenger), scores: (Score::default(), Score::default()), warmup, window, challengers_turn: false, history: Vec::new() }
    }

    /// What has been selected so far, in order.
    pub fn history(&self) -> &[Selected] {
        &self.history
    }

    /// The name of the policy serving now.
    pub fn serving(&self) -> &'static str {
        self.serving.id().name
    }

    fn score(score: &mut Score, measured: &[f64; M]) {
        score.broke.add(f64::from(u8::from(measured[1..].iter().any(|load| *load > 1.0))));
        score.value.add(measured[0]);
    }

    /// After both have `warmup` scored decisions: loads first, then value; retired at `window` with neither clear.
    fn judge(&mut self) {
        let Some(challenger) = &self.challenger else { return };
        let (ours, theirs) = &self.scores;
        let least = ours.value.n.min(theirs.value.n);
        if least < self.warmup.get() as u64 {
            return;
        }
        let verdict = clearly(&theirs.broke, &ours.broke).or_else(|| clearly(&ours.value, &theirs.value));
        let (winner, loser) = (challenger.id().name, self.serving.id().name);
        match verdict {
            Some(true) => {
                if let Some(challenger) = self.challenger.take() {
                    self.serving = challenger;
                }
                self.history.push(Selected::Promoted { winner, retired: loser });
            }
            Some(false) => {
                self.challenger = None;
                self.history.push(Selected::Retired { challenger: winner, serving: loser, worse: true });
            }
            None if least >= self.window.get() as u64 => {
                self.challenger = None;
                self.history.push(Selected::Retired { challenger: winner, serving: loser, worse: false });
            }
            None => return,
        }
        continuum_base::probe!(class = "sage.decide.selected", use_case = U::NAME, selected = ?self.history.last(), "selection decided between the incumbent and its challenger");
    }
}

impl<U: Featured<D, M>, const D: usize, const M: usize> Policy<U> for Selection<U, D, M> {
    /// Whoever chooses next: the decider reads it before it asks, so each record names its chooser.
    fn id(&self) -> PolicyId {
        match (&self.challenger, self.challengers_turn) {
            (Some(challenger), true) => challenger.id(),
            _ => self.serving.id(),
        }
    }

    fn choose(&mut self, situation: &U::Situation, admissible: &[U::Action]) -> Choice {
        let chooser = match (&mut self.challenger, self.challengers_turn) {
            (Some(challenger), true) => challenger,
            _ => &mut self.serving,
        };
        let choice = chooser.choose(situation, admissible);
        self.challengers_turn = !self.challengers_turn;
        choice
    }

    /// Every closed record teaches both; a decision a policy chose is scored for it, then selection judges.
    fn learn(&mut self, record: &Record<U>) {
        self.serving.learn(record);
        if let Some(challenger) = &mut self.challenger {
            challenger.learn(record);
        }
        let (Verdict::Chosen { .. }, Some(outcome)) = (record.verdict, &record.outcome) else { return };
        let Some(measured) = U::measured(outcome) else { return };
        let challenger = self.challenger.as_ref().map(|challenger| challenger.id().name);
        if record.policy.name == self.serving.id().name {
            Self::score(&mut self.scores.0, &measured);
        } else if Some(record.policy.name) == challenger {
            Self::score(&mut self.scores.1, &measured);
        }
        self.judge();
    }

    fn params(&self) -> &'static [&'static str] {
        &["warmup", "window"]
    }

    fn param(&self, name: &str) -> Option<Param> {
        match name {
            "warmup" => Some(Param::Count(self.warmup.get() as u64)),
            "window" => Some(Param::Count(self.window.get() as u64)),
            _ => None,
        }
    }
}
