//! What her checkpoint believed about the card she was working, and what the board has said of it
//! since: one owner for the belief, the `[claim]` notice it produces, and that notice's end.
//!
//! A wake restores a belief ("my hands were on this card"). The mind asks the board about it
//! ([`WorkingMemory::claim_to_ask`]) and brings the answer back ([`WorkingMemory::board_answered`]).
//! While a notice still stands in her window the question stays open, so a renewal or a takeover
//! the board shows on a later read replaces the notice instead of leaving her an old one
//! (Sahar, card 5bd642f7, 2026-12-23: 14 wakes told her of a loss the board had already undone).

use super::*;

/// The key every `[claim]` notice is pinned under: a later answer replaces the earlier one.
const PIN: &str = "claim";
/// A notice stands for the turn that hears it and the turn that decides what to pull.
const TURNS: u8 = 2;

/// Where the belief stands. A belief the board has not answered is carried across a checkpoint;
/// one it has answered lives only as long as its notice does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ClaimBelief {
    /// Nothing to compare: she woke rooted nowhere, or the board agreed, or the notice ended.
    #[default]
    Settled,
    /// Restored from the checkpoint; no board has been asked yet.
    Unanswered { card: uuid::Uuid },
    /// Asked, and no board she stands in showed the card: she was told that once, and the
    /// question stays open (and in the checkpoint) whether or not that notice still stands.
    Unseen { card: uuid::Uuid },
    /// The board answered and she was told; asked again while the notice stands.
    Told { card: uuid::Uuid, verdict: ClaimGone },
}

/// What one read of the board says about the card in question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardSays {
    /// She holds it under a live lease.
    Hers,
    /// She does not, and this is what the board shows instead.
    Gone(ClaimGone),
    /// No board she stands in shows the card.
    Unseen,
}

/// What an answer changed in her window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimSaid {
    /// Nothing: the board agrees with what she already knows.
    Nothing,
    /// A notice was pinned, replacing any earlier one.
    Told(ClaimGone),
    /// The standing notice was taken down: the board shows the card hers again.
    Withdrawn,
}

impl WorkingMemory {
    /// The restored checkpoint's card, held as a question until a board answers it.
    pub(super) fn believe_restored(&self, card: Option<uuid::Uuid>) {
        *self.claim_belief.lock() = card.map_or(ClaimBelief::Settled, |card| ClaimBelief::Unanswered { card });
    }

    /// The card the board should be asked about this turn, if any: a belief no board has answered,
    /// or an answered one whose notice still stands in her window. An answered notice that has
    /// ended ends the question.
    pub fn claim_to_ask(&self) -> Option<uuid::Uuid> {
        let mut belief = self.claim_belief.lock();
        match *belief {
            ClaimBelief::Settled => None,
            ClaimBelief::Unanswered { card } | ClaimBelief::Unseen { card } => Some(card),
            ClaimBelief::Told { card, .. } if self.claim_notice_stands() => Some(card),
            ClaimBelief::Told { .. } => {
                *belief = ClaimBelief::Settled;
                None
            }
        }
    }

    /// The belief a checkpoint must carry because nothing else can recover it: the card no board
    /// has answered for yet. An answered belief is on the board and is not written.
    pub fn unanswered_claim(&self) -> Option<uuid::Uuid> {
        match *self.claim_belief.lock() {
            ClaimBelief::Unanswered { card } | ClaimBelief::Unseen { card } => Some(card),
            ClaimBelief::Settled | ClaimBelief::Told { .. } => None,
        }
    }

    /// The board's answer about `card`. The verdict is the board's (see [`ClaimGone`]), never
    /// inferred from an owner field. An answer about a card that is no longer the question
    /// changes nothing. The belief stays locked until the notice matches it, so two answers
    /// arriving together cannot leave a notice the belief does not account for (nothing takes
    /// these locks in the other order).
    pub fn board_answered(&self, card: uuid::Uuid, says: BoardSays) -> ClaimSaid {
        let mut belief = self.claim_belief.lock();
        let asked = match *belief {
            ClaimBelief::Settled => return ClaimSaid::Nothing,
            ClaimBelief::Unanswered { card } | ClaimBelief::Unseen { card } | ClaimBelief::Told { card, .. } => card,
        };
        if asked != card {
            return ClaimSaid::Nothing;
        }
        match (says, *belief) {
            // She holds it: whatever was said of it comes down, and a wake the board agrees with says nothing.
            (BoardSays::Hers, _) => {
                *belief = ClaimBelief::Settled;
                if self.claim_notice_stands() {
                    self.unpin_fact(PIN);
                    ClaimSaid::Withdrawn
                } else {
                    ClaimSaid::Nothing
                }
            }
            // The same answer again is not news: it neither re-pins nor extends.
            (BoardSays::Gone(verdict), ClaimBelief::Told { verdict: standing, .. }) if verdict == standing => ClaimSaid::Nothing,
            (BoardSays::Gone(verdict), _) => {
                *belief = ClaimBelief::Told { card, verdict };
                self.pin_fact_for_turns(PIN, &notice(card, verdict), TURNS);
                ClaimSaid::Told(verdict)
            }
            // Unseen before any answer is said once, as unknown; the question outlives that notice.
            (BoardSays::Unseen, ClaimBelief::Unanswered { .. }) => {
                *belief = ClaimBelief::Unseen { card };
                self.pin_fact_for_turns(PIN, &notice(card, ClaimGone::Unknown), TURNS);
                ClaimSaid::Told(ClaimGone::Unknown)
            }
            // Unseen again, or after an answer: what she was last told stands as it is.
            (BoardSays::Unseen, _) => ClaimSaid::Nothing,
        }
    }

    fn claim_notice_stands(&self) -> bool {
        self.pinned.lock().iter().any(|fact| fact.key == PIN)
    }
}

/// The notice for one verdict. Each sentence is what the board SHOWED at that read, never a
/// story about how it got there (the wake did not watch a lease lapse or a transfer happen).
/// Ids whole, as the verbs that take them read them (`continuum_base::id_resolve`).
fn notice(card: uuid::Uuid, verdict: ClaimGone) -> String {
    let id = card.simple();
    let edge = |ms: Option<u64>| {
        ms.and_then(|ms| chrono::DateTime::from_timestamp_millis(ms as i64))
            .map(|t| format!(" (lease edge {}Z)", t.format("%H:%M")))
            .unwrap_or_default() // unwrap_or_default: a lease with no recorded edge names none
    };
    let untouched = "Your checkout and your patch are untouched.";
    match verdict {
        ClaimGone::HeldBy { peer, expires_at_ms } => format!(
            "[claim] card {id} is NO LONGER YOURS: your checkpoint had you working it, and \
             the board now shows {} holding it{}. {untouched} Do not resume as its holder — \
             work/get {card} shows its state; take it back with work/claim only when it \
             reads claimable.",
            peer.simple(),
            edge(expires_at_ms),
        ),
        ClaimGone::Lapsed { expired_at_ms } => format!(
            "[claim] card {id} is NO LONGER YOURS: your checkpoint had you working it, and \
             the board now shows it unheld — the last lease on it ran out{} and nobody holds \
             it. {untouched} work/claim {card} takes it back, then continue from your ledger.",
            edge(expired_at_ms),
        ),
        ClaimGone::LapsedHers { expired_at_ms, state } => format!(
            "[claim] your lease on card {id} ran out while you were away{}. At the last read \
             the board still showed your claim on it (card in {state}); if that is unchanged, \
             work/claim {card} renews it. {untouched} work/get {card} shows it as it stands now.",
            edge(expired_at_ms),
        ),
        ClaimGone::MovedOn { state } => format!(
            "[claim] card {id} is no longer in your hands: the board now shows it in {state} \
             — that is the card's life advancing, not a lapse. {untouched} Nothing to \
             re-claim; work/get {card} shows where it stands."
        ),
        ClaimGone::Unknown => format!(
            "[claim] your checkpoint had you working card {id}, but no board you stand in \
             shows it now, so nothing can be said about who holds it. {untouched} \
             work/get {card} before assuming it is yours or free."
        ),
    }
}
