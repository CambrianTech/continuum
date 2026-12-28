//! What her required input may spend beside her view: the act's grants first, and the SERVED window
//! for required input those grants leave short. The act is planned with her tail judged against the
//! view she held; a turnover starts a view that holds none of it, so the tail is judged again and
//! arrives whole, required input the plan never funded. The window the time price held is a
//! preference; it never refuses required input the served window holds (Benchy and Aris, the M5,
//! 2026-12-01 15:22Z/15:25Z: required tails 1,151/531 -> 0 on a 262,144 window, refused and parked on
//! a window that never changes; 19:38Z on 7f93fe5752: 4,897 required against 934 granted after a
//! turnover, her view under its grant, funded and sent).

/// Her tail's two budgets, in estimate tokens, once her view's size is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RequiredTail {
    /// What the act's grants leave beside her view.
    pub(super) granted: usize,
    /// What the served window leaves beside her view.
    pub(super) served: usize,
}

/// The two budgets a tail is measured against, in estimate tokens, before her view's size is taken off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TailBudgets {
    /// What the act's grants allow for view and tail together.
    pub(super) granted: usize,
    /// What the served window allows for view and tail together.
    pub(super) served: usize,
}

impl RequiredTail {
    pub(super) fn beside(view: usize, budgets: TailBudgets) -> Self {
        Self { granted: budgets.granted.saturating_sub(view), served: budgets.served.saturating_sub(view) }
    }

    /// The tail for `required` tokens of required input: the granted tail, raised to the required
    /// input as far as the served window holds it. Optional input never gains from the raise: it is
    /// exactly the required input's shortfall. Past the served window the fit refuses at this budget.
    pub(super) fn funding(self, required: usize) -> usize {
        self.granted.max(required.min(self.served))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (Aris on the M5, 2026-12-01 15:25Z: 531 required, 0 granted beside a view over
    // its grant, 250,076 served): the act's grants deciding a refusal the served window does not. Short
    // required input is funded exactly to its size from the served window, never past it into optional
    // room; a grant that already holds it is unchanged; past the served window the budget is what the
    // served window holds, so the refusal names the real shortfall.
    #[test]
    fn required_input_is_funded_from_the_served_window_and_nothing_more() {
        let aris = RequiredTail::beside(38_080, TailBudgets { granted: 37_434 + 37, served: 250_076 });
        assert_eq!(aris.granted, 0);
        assert_eq!(aris.funding(531), 531, "her required input, exactly");
        let roomy = RequiredTail::beside(20_000, TailBudgets { granted: 30_000, served: 250_000 });
        assert_eq!(roomy.funding(531), 10_000, "a grant that holds it is the budget as before");
        let full = RequiredTail::beside(249_800, TailBudgets { granted: 1_000, served: 250_000 });
        assert_eq!(full.funding(531), 200, "past the served window: what it holds, and the fit refuses there");
    }

    // what this catches (Codex on af3ff89300): the raise sized from her newest result whole, before it
    // is cut to its page, so the room the page freed went to optional history past the grant. Funded at
    // the required input after paging, the budget is that smaller size.
    #[test]
    fn the_raise_follows_the_required_input_after_its_page_is_cut() {
        let tail = RequiredTail::beside(21_758, TailBudgets { granted: 21_175, served: 250_990 });
        let whole = 9_000;
        let paged = 1_151;
        assert!(tail.funding(paged) < tail.funding(whole));
        assert_eq!(tail.funding(paged), paged, "no room past the paged required input");
    }
}
