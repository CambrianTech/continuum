//! What a policy keeps from a decision's situation while its outcome is pending: only the part it learns from (a
//! feature row, a flag), taken at issue from the decider's borrow. The decider never copies the situation itself.

use super::record::DecisionId;

/// A policy's facts per open decision. Its length is bounded by the decider's: a decision whose slot is still open
/// blocks the next one (`Decided::Full`), so nothing here outlives the ring.
#[derive(Debug)]
pub struct Open<T> {
    held: Vec<(DecisionId, T)>,
}

impl<T> Open<T> {
    pub fn new() -> Self {
        Self { held: Vec::new() }
    }

    /// Keep `facts` for `id` until its outcome arrives.
    pub fn hold(&mut self, id: DecisionId, facts: T) {
        self.held.push((id, facts));
    }

    /// The facts kept for `id`, released: `None` when `id` was never held (a decision the policy had no part in).
    pub fn take(&mut self, id: DecisionId) -> Option<T> {
        let at = self.held.iter().position(|(held, _)| *held == id)?;
        Some(self.held.swap_remove(at).1)
    }
}

impl<T> Default for Open<T> {
    fn default() -> Self {
        Self::new()
    }
}
