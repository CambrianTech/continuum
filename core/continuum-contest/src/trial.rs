//! Who a contestant is, and one trial: a piece of work assigned to one contestant (SELECTION.md, "The classes").

/// A contestant: its algorithm or artifact name and the immutable revision of its genome, which stays in its owner's
/// catalog and is referred to by this revision, never copied here (Codex, 2026-11-28).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ContestantId {
    pub name: &'static str,
    pub revision: u64,
}

/// The node that assigned a trial: an island of the grid (SELECTION.md, "The grid"). Ids are unique across the grid, so a
/// champion's trials imported back home count once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Island(pub u64);

/// A trial's id: its island and its sequence there, the key every late outcome and every imported record is matched by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TrialId {
    pub island: Island,
    pub seq: u64,
}

/// One execution of a trial (Codex, 2026-11-28: a lease expires mid-replay, the case is retried on another node, the
/// first result arrives late): one logical trial, every attempt kept, each with the node and hardware it ran on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Attempt {
    pub trial: TrialId,
    /// Its sequence among the trial's attempts.
    pub seq: u32,
    pub node: Island,
    pub hardware: Regime,
}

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
