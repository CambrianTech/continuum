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
//! One rule needs a document beside the record: a claimed seat the recipe lets `decide` may also vouch. The
//! seats that decide are given by the caller ([`Admission::begun`]); with none given, only the keeper vouches.

use serde::Deserialize;
use serde_json::Value;

use crate::id::Id;
use crate::proof::Unpadded;
use crate::signs::PUBLIC_KEY_LEN;
use crate::time::Time;

type Key = [u8; PUBLIC_KEY_LEN];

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
    pub(crate) kind: Kind,
    /// The entry's `body`: an object, empty where the entry has none.
    pub(crate) body: &'a Value,
}

#[derive(Deserialize)]
struct Vouching {
    key: Unpadded<PUBLIC_KEY_LEN>,
    #[serde(default)]
    seat: Option<String>,
    #[serde(default)]
    until: Option<Time>,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Under {
    /// The keeper needs no vouch.
    Keeping,
    /// The vouch with this id.
    Vouch(Id),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Claim {
    key: Key,
    seat: String,
    under: Under,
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
    /// A record its `opened` entry, signed by `keeper` at `at`, began. `deciding` are the seats the recipe
    /// lets decide: once claimed, they may vouch too.
    pub(crate) fn begun(keeper: Key, at: Time, deciding: &[&str]) -> Self {
        let deciding = deciding.iter().map(|seat| (*seat).to_owned()).collect(); // cold: once per record read
        Self { keeper, at, deciding, vouches: Vec::new(), claims: Vec::new() }
    }

    pub fn keeper(&self) -> &Key {
        &self.keeper
    }

    /// The time of the last entry: the next one's is not before it.
    pub fn at(&self) -> Time {
        self.at
    }

    /// Takes the next entry, or says why it may not be there. A refusal leaves this as it was.
    pub(crate) fn take(&mut self, entry: &Written<'_>) -> Result<(), Refused> {
        if entry.kind == Kind::Opened {
            return Err(Refused::OpenedAgain);
        }
        if entry.at < self.at {
            return Err(Refused::TimeBackwards);
        }
        let keeping = entry.key == self.keeper;
        let effect = match entry.kind {
            Kind::Claimed => {
                let Seated { seat } = read(entry.body)?;
                let under = if keeping { Under::Keeping } else { Under::Vouch(self.vouch_for(&entry.key, &seat, entry.at)?) };
                Effect::Claim(Claim { key: entry.key, seat, under })
            }
            // a vouch names the seat it gives, not one it is written from
            Kind::Vouched => {
                self.admitted(entry, keeping)?;
                let Vouching { key, seat, until } = read(entry.body)?;
                if !keeping && !self.decides(&entry.key, entry.at) {
                    return Err(Refused::VouchByStranger);
                }
                Effect::Vouch(Vouch { id: entry.id, by: entry.key, key: key.0, seat, until, state: Held::Standing })
            }
            kind => {
                // anything else naming a seat is done from it, and rests on its claim
                let From { seat: from } = read(entry.body)?;
                if let Some(seat) = &from {
                    self.seated(&entry.key, seat, entry.at)?;
                }
                self.admitted(entry, keeping)?;
                match (kind, from) {
                    (Kind::Released, Some(seat)) => Effect::Release(seat),
                    (Kind::Withdrew, _) => {
                        let Withdrawing { entry: named } = read(entry.body)?;
                        match self.vouches.iter().position(|vouch| vouch.id == named) {
                            // taking back anything but a vouch is not this rule's to judge
                            None => Effect::None,
                            Some(which) if keeping || self.vouches.get(which).is_some_and(|vouch| vouch.by == entry.key) => Effect::Withdraw(which),
                            Some(_) => return Err(Refused::NotTheirsToWithdraw),
                        }
                    }
                    _ => Effect::None,
                }
            }
        };
        self.at = entry.at;
        match effect {
            Effect::None => {}
            Effect::Claim(claim) => self.claims.push(claim),
            Effect::Vouch(vouch) => self.vouches.push(vouch),
            Effect::Release(seat) => self.claims.retain(|claim| !(claim.key == entry.key && claim.seat == seat)),
            Effect::Withdraw(which) => {
                if let Some(vouch) = self.vouches.get_mut(which) {
                    vouch.state = Held::Withdrawn;
                }
            }
        }
        Ok(())
    }

    /// An entry that is not a claim is by the keeper or by a key with a vouch that still holds.
    fn admitted(&self, entry: &Written<'_>, keeping: bool) -> Result<(), Refused> {
        match keeping || self.vouches.iter().any(|vouch| vouch.key == entry.key && vouch.holds(entry.at).is_ok()) {
            true => Ok(()),
            false => Err(Refused::Unvouched),
        }
    }

    /// The vouch `key` may claim `seat` under at `at`, or the nearest reason there is none.
    fn vouch_for(&self, key: &Key, seat: &str, at: Time) -> Result<Id, Refused> {
        let mut why = Refused::ClaimNoVouch;
        for vouch in self.vouches.iter().filter(|vouch| vouch.key == *key) {
            let names = vouch.seat.as_deref() == Some(seat);
            match (names, vouch.holds(at)) {
                (true, Ok(())) => return Ok(vouch.id),
                (true, Err(Ended::Withdrawn)) => why = Refused::ClaimWithdrawn,
                (true, Err(Ended::Lapsed)) if why != Refused::ClaimWithdrawn => why = Refused::ClaimLapsed,
                (false, _) if why == Refused::ClaimNoVouch => why = Refused::ClaimWrongSeat,
                _ => {}
            }
        }
        Err(why)
    }

    /// `key` acts from `seat` at `at`: it claimed it, and what that claim rests on still holds.
    fn seated(&self, key: &Key, seat: &str, at: Time) -> Result<(), Refused> {
        let Some(claim) = self.claims.iter().find(|claim| claim.key == *key && claim.seat == seat) else { return Err(Refused::NoClaim) };
        let Under::Vouch(id) = claim.under else { return Ok(()) };
        match self.vouches.iter().find(|vouch| vouch.id == id).map(|vouch| vouch.holds(at)) {
            Some(Ok(())) => Ok(()),
            Some(Err(Ended::Lapsed)) => Err(Refused::ActedLapsed),
            // a claim's vouch is always on the record; one that is not is as good as withdrawn
            Some(Err(Ended::Withdrawn)) | None => Err(Refused::ActedWithdrawn),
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
    Vouch(Vouch),
    Release(String),
    Withdraw(usize),
}

fn read<'de, T: Deserialize<'de>>(body: &'de Value) -> Result<T, Refused> {
    T::deserialize(body).map_err(|_| Refused::Body)
}
