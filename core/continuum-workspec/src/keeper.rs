//! **The keeper's pass: the record admits exactly who holds the run's seats** (ACTIVITY-RECONCILER.md, rule 11).
//!
//! A run's keeper vouches a worker's key for the work card she holds and the one claim she holds it by
//! ([`Holding`]). Who holds each seat's card is the board's to say and changes without the record hearing of it:
//! a card is released, its claim lapses, another worker takes it, a worker's key changes. [`Admission::pass`] is
//! the whole of what the keeper then does, as a difference: what the record admits now (the keeper's standing
//! vouches that name work) against what the board says now ([`Seat`]), giving the vouches to take back and the
//! ones to give. It reads nothing and writes nothing. Run again after its entries are written it gives an empty
//! difference, so a repeated event, a late one and a restart part way through are one case.
//!
//! A vouch stands only for the whole of what it was given for: the seat, the card, the claim and the key. One
//! that differs in any of them is taken back, and the holder is vouched again as she stands now. Taking back
//! comes first in what the keeper writes, so a pass cut short admits fewer writers than it should, never more.
//!
//! What is not decided here: a vouch that names no work (given by hand, for a seat no card carries), and a
//! vouch a deciding seat gave. Neither is the pass's to take back.

use uuid::Uuid;

use crate::admission::{Admission, Holding, Key};
use crate::id::Id;
use crate::time::Time;

/// One seat of a run, as its keeper's record of the run names it and the board says it stands now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seat<'a> {
    pub seat: &'a str,
    /// The work card that carries the seat.
    pub card: Uuid,
    pub held: Held,
}

/// Who holds a seat's card now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// No live claim is on the card.
    Vacant,
    By(Holder),
}

/// The live claim on a seat's card, and the key its holder proved is hers for this run, card and claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Holder {
    /// Her identity, as the board authenticated the claim.
    pub who: Uuid,
    pub claim: Uuid,
    /// `None`: she holds the card and has offered no key with proof she holds its private half.
    pub key: Option<Key>,
}

/// A vouch for the keeper to give.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub identity: Uuid,
    pub seat: String,
    pub key: Key,
    pub work: Holding,
}

/// Why a seat's holder is not vouched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unseated {
    /// She has proved no key: she holds the card and cannot write to the record yet.
    NoProvenKey,
    /// The card is held by the key that keeps the run. A keeper holds no seat.
    KeeperHolds,
}

/// What the keeper writes for the record to admit exactly the seats' holders: every `withdraw`, then every
/// `grant`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pass {
    pub withdraw: Vec<Id>,
    pub grant: Vec<Grant>,
    /// The seats held and not vouched, with why, by seat name.
    pub unseated: Vec<(String, Unseated)>,
}

impl Pass {
    /// Nothing to write: the record already admits exactly who holds the seats and can be vouched.
    pub fn settled(&self) -> bool {
        self.withdraw.is_empty() && self.grant.is_empty()
    }
}

/// A seat name or a work card is in the run's seats more than once: one seat is one card, and which holder it
/// admits would depend on the order they were listed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a seat or its work card is listed more than once among the run's seats")]
pub struct ListedTwice;

impl Admission {
    /// The difference between the keeper's standing work vouches at `at` and `seats` as the board says they
    /// stand. `at` is the time the pass's entries will carry, never before the record's last entry: a vouch
    /// that lapsed since that entry no longer stands. A vouch for a card that is none of `seats` is taken
    /// back: the run has no such seat.
    pub fn pass(&self, seats: &[Seat<'_>], at: Time) -> Result<Pass, ListedTwice> {
        if seats.iter().enumerate().any(|(nth, seat)| seats.iter().take(nth).any(|earlier| earlier.seat == seat.seat || earlier.card == seat.card)) {
            return Err(ListedTwice);
        }
        let at = at.max(self.at());
        let mut pass = Pass::default();
        let mut seated = vec![false; seats.len()];
        for vouch in self.keepers_work(at) {
            let stands = seats.iter().position(|seat| {
                let Held::By(holder) = seat.held else { return false };
                vouch.seat == Some(seat.seat) && vouch.work == Holding { card: seat.card, claim: holder.claim } && holder.key == Some(*vouch.key)
            });
            // two vouches for the same standing: the first stands, the second is taken back
            match stands.and_then(|which| seated.get_mut(which)).filter(|taken| !**taken) {
                Some(taken) => *taken = true,
                None => pass.withdraw.push(vouch.id),
            }
        }
        for (seat, _) in seats.iter().zip(&seated).filter(|(_, seated)| !**seated) {
            let Held::By(holder) = seat.held else { continue };
            match holder.key {
                None => pass.unseated.push((seat.seat.to_owned(), Unseated::NoProvenKey)), // cold: one pass, a few seats
                Some(key) if key == *self.keeper() => pass.unseated.push((seat.seat.to_owned(), Unseated::KeeperHolds)), // cold: one pass, a few seats
                Some(key) => pass.grant.push(Grant { identity: holder.who, seat: seat.seat.to_owned(), key, work: Holding { card: seat.card, claim: holder.claim } }), // cold: one pass, a few seats
            }
        }
        Ok(pass)
    }
}
