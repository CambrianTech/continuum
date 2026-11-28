//! Who a contestant is, and one trial: a piece of work assigned to one contestant (SELECTION.md, "The classes").

/// A contestant: its algorithm or artifact name and the immutable revision of its genome, which stays in its owner's
/// catalog and is referred to by this revision, never copied here (Codex, 2026-11-28).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ContestantId {
    pub name: &'static str,
    pub revision: u64,
}

/// A trial's id: unique within its contest, issued by the assigner, the key every late outcome is attributed by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TrialId(pub u64);

/// Which kind of work a trial ran in, as its contest's regimes are numbered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Regime(pub u32);

/// One assignment of work to a contestant: what a restart must restore exactly (Codex: the same trial id, contestant
/// revision, regime and propensity).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trial {
    pub id: TrialId,
    pub contestant: ContestantId,
    /// The revision of the situation it was decided on.
    pub situation: u64,
    pub regime: Regime,
    /// The probability the contestant gave the action it took (one for a deterministic choice): what an off-policy
    /// estimate of an untried action's worth is weighed by.
    pub propensity: f64,
}
