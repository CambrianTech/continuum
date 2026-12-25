//! Where a request's fresh prefill came from, said by the mind that built it: her activity, which attempt of her
//! act this is, and the cache decision its prompt carries. The engine intersects the decision's message ranges with
//! the tokens it actually prefills (the placement that maps messages to token runs owns that), so one turn's fresh
//! tokens divide into history the decision laid down again, what arrived since, and a residual it cannot place.
//!
//! It also names the feedback the prompt shows, by identity and placed at its messages (`attributed`), so a lesson
//! trained from the turn can say which reviewed correction it learned from. Separate from `TextGenerationRequest::shown`
//! and from training labels: this grants no credit and labels nothing; the learner decides from it.
//! A retry is never a token category: `Attempt` says which try a turn served, and its tokens divide the same way.

use continuum_context::view::{Attributed, Decided};
use continuum_persona_engine::protocol::ActivityId;

use super::types::RequestId;

/// Which try of one act a request is. Every try is its own generation with its own `RequestId`; `first` is the id
/// of the act's first try, so its tries join.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attempt {
    pub first: RequestId,
    /// 1 for the first try.
    pub ordinal: u32,
}

impl Attempt {
    /// The try `request` is, after `prior` (the act's last try, `None` before its first).
    pub fn after(prior: Option<Self>, request: RequestId) -> Self {
        match prior {
            None => Self { first: request, ordinal: 1 },
            Some(prior) => Self { first: prior.first, ordinal: prior.ordinal.saturating_add(1) },
        }
    }
}

/// What a mind says of the prompt she sends, for attributing its fresh prefill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreshProvenance {
    pub activity: ActivityId,
    pub attempt: Attempt,
    /// The cache decision this prompt carries; `None` when no decision started her epoch, or a prompt carrying it
    /// was already served.
    pub decided: Option<Decided>,
    /// The feedback the prompt shows, placed (`View::attributed`); `None` before her view starts.
    pub attributed: Option<Attributed>,
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a refit counted as a new act (its re-prefill then reads as a second decision's cost), or
    // every try sharing one id so a turn cannot say which try it served.
    #[test]
    fn tries_of_one_act_join_by_its_first_request_and_count_up() {
        let (a, b, c) = (RequestId::mint(), RequestId::mint(), RequestId::mint());
        let first = Attempt::after(None, a);
        let second = Attempt::after(Some(first), b);
        let third = Attempt::after(Some(second), c);
        assert_eq!((first.first, first.ordinal), (a, 1));
        assert_eq!((second.first, second.ordinal), (a, 2));
        assert_eq!((third.first, third.ordinal), (a, 3));
    }
}
