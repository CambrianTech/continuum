//! **Who may write to a record** (spec, `formats.md`, "Who may write to a record").
//!
//! The record itself says who may write to it; nothing outside it is asked. The key that signed `opened` keeps
//! the run. Every other key is admitted by a `vouched` entry in the same chain, to a seat if the vouch names
//! one. A claim counts only under a vouch that still holds; what is done from a seat rests on its claim. A vouch
//! stops holding when it is withdrawn, or for entries timed after its `until`.
//!
//! [`Admission`] is that rule as one state a record is folded through, entry by entry. A writer judges its own
//! next entry with the same fold a reader uses, so what it may write and what a reader accepts cannot differ.
//!
//! A claimed seat the recipe lets decide may also vouch, though never for its own key. Those seats are copied
//! onto the `opened` entry (`decides`), so this too is read from the record; with none, only the keeper vouches.
//!
//! A vouch may also say the held work it is given for ([`Holding`]: a work card and one claim on it). The spec's
//! rule does not read that, so a reader without it admits the same entries. Taking an entry says what it rests
//! on ([`Resting`]: the keeper's own key, or exactly the vouches the rule admitted it by), and a writer that
//! knows what its signer holds asks [`Admission::binding`] of those vouches alone: a vouch for another seat, or
//! one given after the claim an entry rests on, never stands in for them.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::id::Id;
use crate::proof::Unpadded;
use crate::signs::PUBLIC_KEY_LEN;
use crate::time::Time;

/// A public key, as an entry's proof carries it.
pub type Key = [u8; PUBLIC_KEY_LEN];

/// Why an entry may not be where it is. The words are the spec's own (`fixtures/refused/index.json`).
#[derive(Debug, thiserror::Error, PartialEq, Eq, Clone, Copy)]
pub enum Refused {
    #[error("opened more than once")]
    OpenedAgain,
    #[error("time goes backwards")]
    TimeBackwards,
    #[error("entry by a key with no vouch")]
    Unvouched,
    #[error("claimed with no vouch")]
    ClaimNoVouch,
    #[error("claimed a seat the vouch does not name")]
    ClaimWrongSeat,
    #[error("claimed under a withdrawn vouch")]
    ClaimWithdrawn,
    #[error("claimed after the vouch lapsed")]
    ClaimLapsed,
    #[error("acted from a seat after its vouch was withdrawn")]
    ActedWithdrawn,
    #[error("acted from a seat after its vouch lapsed")]
    ActedLapsed,
    #[error("acted from a seat it has not claimed")]
    NoClaim,
    #[error("vouched by one who may not")]
    VouchByStranger,
    #[error("vouched for its own key")]
    VouchForItself,
    #[error("withdrew a vouch that is not theirs to withdraw")]
    NotTheirsToWithdraw,
    #[error("the body lacks what its kind needs")]
    Body,
}

/// The kinds this rule acts on. Every other kind is judged only by who wrote it and the seat it names.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Opened,
    Vouched,
    Claimed,
    Released,
    Withdrew,
    #[serde(other)]
    Another,
}

/// What of an entry this rule reads.
pub(crate) struct Written<'a> {
    pub(crate) id: Id,
    pub(crate) key: Key,
    pub(crate) at: Time,
    /// The entry this one says it takes the place of. Of a vouch by a vouch, that withdraws the old one.
    pub(crate) replaces: Option<Id>,
    pub(crate) kind: Kind,
    /// The entry's `body`: an object, empty where the entry has none.
    pub(crate) body: &'a Value,
}

/// The held work a vouch is given for, as a `vouched` body's `work` writes it: the work card, and the one
/// claim on it the keeper saw. Claiming the card again, by anyone, is another claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holding {
    pub card: Uuid,
    pub claim: Uuid,
}

/// What the rule admitted an entry by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resting {
    /// The keeper's own key: no vouch.
    Keeper,
    /// These vouches and no others: for a claim, the ones that name its seat and hold; for what is done from a
    /// seat, the ones its claim was made under that still hold; for an entry naming no seat, every one of the
    /// key's that holds.
    Vouches(Vec<Id>),
}

/// How the vouches an entry rests on stand to the work its writer holds now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    /// It rests on the keeper's key, or on a vouch that names no work.
    Free,
    /// A vouch it rests on was given for exactly this held work.
    Held,
    /// Every vouch it rests on was given for other work: another card, or an earlier claim on this one.
    Elsewhere,
}

#[derive(Deserialize)]
struct Vouching {
    key: Unpadded<PUBLIC_KEY_LEN>,
    #[serde(default)]
    seat: Option<String>,
    #[serde(default)]
    until: Option<Time>,
    #[serde(default)]
    work: Option<Holding>,
}

#[derive(Deserialize)]
struct Seated {
    seat: String,
}

/// The seat an entry is written from, where its body names one.
#[derive(Deserialize)]
struct From {
    #[serde(default)]
    seat: Option<String>,
}

#[derive(Deserialize)]
struct Withdrawing {
    entry: Id,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Vouch {
    id: Id,
    by: Key,
    key: Key,
    seat: Option<String>,
    until: Option<Time>,
    work: Option<Holding>,
    state: Held,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Standing,
    Withdrawn,
}

/// Why a vouch does not hold for an entry at some time.
enum Ended {
    Withdrawn,
    Lapsed,
}

impl Vouch {
    fn holds(&self, at: Time) -> Result<(), Ended> {
        match (self.state, self.until) {
            (Held::Withdrawn, _) => Err(Ended::Withdrawn),
            (Held::Standing, Some(until)) if at > until => Err(Ended::Lapsed),
            (Held::Standing, _) => Ok(()),
        }
    }
}

/// What a claim rests on.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Under {
    /// The keeper needs no vouch.
    Keeping,
    /// The vouches that named the key and the seat and held when the claim was made. A later vouch is not
    /// among them: it does not revive the claim, the key claims again.
    Vouches(Vec<Id>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Claim {
    key: Key,
    seat: String,
    under: Under,
}

/// A standing vouch of the keeper's that names held work.
pub(crate) struct WorkVouch<'a> {
    pub(crate) id: Id,
    pub(crate) key: &'a Key,
    pub(crate) seat: Option<&'a str>,
    pub(crate) work: Holding,
}

/// Who may write to a record, as far as the record has been read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admission {
    keeper: Key,
    at: Time,
    deciding: Vec<String>,
    vouches: Vec<Vouch>,
    claims: Vec<Claim>,
}

impl Admission {
    /// A record its `opened` entry, signed by `keeper` at `at`, began. `deciding` are the seats that entry
    /// says decide: once claimed, they may vouch too.
    pub(crate) fn begun(keeper: Key, at: Time, deciding: &[String]) -> Self {
        Self { keeper, at, deciding: deciding.to_vec(), vouches: Vec::new(), claims: Vec::new() } // cold: once per record read
    }

    pub fn keeper(&self) -> &Key {
        &self.keeper
    }

    /// The time of the last entry: the next one's is not before it.
    pub fn at(&self) -> Time {
        self.at
    }

    /// The keeper's own vouches that name held work and hold at `at`: what [`Admission::pass`] sets against
    /// the board.
    pub(crate) fn keepers_work(&self, at: Time) -> impl Iterator<Item = WorkVouch<'_>> {
        self.vouches.iter().filter(move |vouch| vouch.by == self.keeper && vouch.holds(at).is_ok()).filter_map(|vouch| Some(WorkVouch { id: vouch.id, key: &vouch.key, seat: vouch.seat.as_deref(), work: vouch.work? }))
    }

    /// How the vouches an entry rests on (what [`Admission::take`] said of it) stand to `held`, the work its
    /// writer holds now. The rule itself never reads this: it is what a writer asks before it writes.
    pub fn binding(&self, resting: &Resting, held: &Holding) -> Binding {
        let Resting::Vouches(under) = resting else { return Binding::Free };
        let mut bound = Binding::Free;
        for vouch in self.vouches.iter().filter(|vouch| under.contains(&vouch.id)) {
            match &vouch.work {
                None => return Binding::Free,
                Some(given) if given == held => bound = Binding::Held,
                Some(_) if bound == Binding::Free => bound = Binding::Elsewhere,
                Some(_) => {}
            }
        }
        bound
    }

    /// Takes the next entry and says what it rests on, or says why it may not be there. A refusal leaves this
    /// as it was.
    pub(crate) fn take(&mut self, entry: &Written<'_>) -> Result<Resting, Refused> {
        if entry.kind == Kind::Opened {
            return Err(Refused::OpenedAgain);
        }
        if entry.at < self.at {
            return Err(Refused::TimeBackwards);
        }
        let keeping = entry.key == self.keeper;
        let (effect, resting) = match entry.kind {
            Kind::Claimed => {
                let Seated { seat } = read(entry.body)?;
                let under = if keeping { Under::Keeping } else { Under::Vouches(self.vouches_for(&entry.key, &seat, entry.at)?) };
                let resting = match &under {
                    Under::Keeping => Resting::Keeper,
                    Under::Vouches(ids) => Resting::Vouches(ids.to_vec()), // cold: one claim being taken
                };
                (Effect::Claim(Claim { key: entry.key, seat, under }), resting)
            }
            // a vouch names the seat it gives, not one it is written from
            Kind::Vouched => {
                let resting = self.admitted(entry, keeping)?;
                let Vouching { key, seat, until, work } = read(entry.body)?;
                if !keeping && !self.decides(&entry.key, entry.at) {
                    return Err(Refused::VouchByStranger);
                }
                // a deciding seat's own vouch has a limit; vouching for itself would outlast it
                if !keeping && key.0 == entry.key {
                    return Err(Refused::VouchForItself);
                }
                let replaced = match entry.replaces {
                    Some(old) => self.withdrawable(&old, entry, keeping)?,
                    None => None,
                };
                (Effect::Vouch(Vouch { id: entry.id, by: entry.key, key: key.0, seat, until, work, state: Held::Standing }, replaced), resting)
            }
            kind => {
                // anything else naming a seat is done from it, and rests on its claim
                let From { seat: from } = read(entry.body)?;
                let seated = match &from {
                    Some(seat) => Some(self.seated(&entry.key, seat, entry.at)?),
                    None => None,
                };
                let admitted = self.admitted(entry, keeping)?;
                // done from a seat, it rests on that seat's claim; naming none, on whatever admits the key
                let resting = seated.unwrap_or(admitted); // a seatless entry has no claim to rest on
                let effect = match (kind, from) {
                    (Kind::Released, Some(seat)) => Effect::Release(seat),
                    (Kind::Withdrew, _) => {
                        let Withdrawing { entry: named } = read(entry.body)?;
                        match self.withdrawable(&named, entry, keeping)? {
                            Some(which) => Effect::Withdraw(which),
                            // taking back anything but a vouch is not this rule's to judge
                            None => Effect::None,
                        }
                    }
                    _ => Effect::None,
                };
                (effect, resting)
            }
        };
        self.at = entry.at;
        match effect {
            Effect::None => {}
            // claiming a seat again is a new claim, resting on what holds now: it takes the old one's place
            Effect::Claim(claim) => {
                self.claims.retain(|held| !(held.key == claim.key && held.seat == claim.seat));
                self.claims.push(claim);
            }
            Effect::Vouch(vouch, replaced) => {
                if let Some(old) = replaced.and_then(|which| self.vouches.get_mut(which)) {
                    old.state = Held::Withdrawn;
                }
                self.vouches.push(vouch);
            }
            Effect::Release(seat) => self.claims.retain(|claim| !(claim.key == entry.key && claim.seat == seat)),
            Effect::Withdraw(which) => {
                if let Some(vouch) = self.vouches.get_mut(which) {
                    vouch.state = Held::Withdrawn;
                }
            }
        }
        Ok(resting)
    }

    /// An entry that is not a claim is by the keeper or by a key with a vouch that still holds.
    fn admitted(&self, entry: &Written<'_>, keeping: bool) -> Result<Resting, Refused> {
        if keeping {
            return Ok(Resting::Keeper);
        }
        let holding: Vec<Id> = self.vouches.iter().filter(|vouch| vouch.key == entry.key && vouch.holds(entry.at).is_ok()).map(|vouch| vouch.id).collect(); // cold: one entry being taken
        match holding.is_empty() {
            true => Err(Refused::Unvouched),
            false => Ok(Resting::Vouches(holding)),
        }
    }

    /// The vouch `named` is, if it is one, and `entry`'s signer may take it back: the keeper any, anyone else
    /// only one they issued.
    fn withdrawable(&self, named: &Id, entry: &Written<'_>, keeping: bool) -> Result<Option<usize>, Refused> {
        match self.vouches.iter().position(|vouch| vouch.id == *named) {
            None => Ok(None),
            Some(which) if keeping || self.vouches.get(which).is_some_and(|vouch| vouch.by == entry.key) => Ok(Some(which)),
            Some(_) => Err(Refused::NotTheirsToWithdraw),
        }
    }

    /// The vouches `key` may claim `seat` under at `at`, or the nearest reason there is none.
    fn vouches_for(&self, key: &Key, seat: &str, at: Time) -> Result<Vec<Id>, Refused> {
        let (mut under, mut why) = (Vec::new(), Refused::ClaimNoVouch);
        for vouch in self.vouches.iter().filter(|vouch| vouch.key == *key) {
            let names = vouch.seat.as_deref() == Some(seat);
            match (names, vouch.holds(at)) {
                (true, Ok(())) => under.push(vouch.id),
                (true, Err(Ended::Withdrawn)) => why = Refused::ClaimWithdrawn,
                (true, Err(Ended::Lapsed)) if why != Refused::ClaimWithdrawn => why = Refused::ClaimLapsed,
                (false, _) if why == Refused::ClaimNoVouch => why = Refused::ClaimWrongSeat,
                _ => {}
            }
        }
        match under.is_empty() {
            true => Err(why),
            false => Ok(under),
        }
    }

    /// `key` acts from `seat` at `at`: it claimed it, and a vouch that claim rests on still holds.
    fn seated(&self, key: &Key, seat: &str, at: Time) -> Result<Resting, Refused> {
        let Some(claim) = self.claims.iter().find(|claim| claim.key == *key && claim.seat == seat) else { return Err(Refused::NoClaim) };
        let Under::Vouches(under) = &claim.under else { return Ok(Resting::Keeper) };
        let (mut why, mut holding) = (Refused::ActedWithdrawn, Vec::new());
        for vouch in self.vouches.iter().filter(|vouch| under.contains(&vouch.id)) {
            match vouch.holds(at) {
                Ok(()) => holding.push(vouch.id),
                Err(Ended::Lapsed) => why = Refused::ActedLapsed,
                Err(Ended::Withdrawn) => {}
            }
        }
        if !holding.is_empty() {
            return Ok(Resting::Vouches(holding));
        }
        // the claim is over. Vouched again since, the key is one that has not claimed: it claims again
        match self.vouches_for(key, seat, at) {
            Ok(_) => Err(Refused::NoClaim),
            Err(_) => Err(why),
        }
    }

    /// `key` holds, at `at`, a seat the recipe lets decide.
    fn decides(&self, key: &Key, at: Time) -> bool {
        self.claims.iter().any(|claim| claim.key == *key && self.deciding.contains(&claim.seat) && self.seated(key, &claim.seat, at).is_ok())
    }
}

/// What a taken entry changes.
enum Effect {
    None,
    Claim(Claim),
    /// A vouch, and the one it takes the place of.
    Vouch(Vouch, Option<usize>),
    Release(String),
    Withdraw(usize),
}

fn read<'de, T: Deserialize<'de>>(body: &'de Value) -> Result<T, Refused> {
    T::deserialize(body).map_err(|_| Refused::Body)
}
