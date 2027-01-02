//! **The keeper's pass, written** (ACTIVITY-RECONCILER.md, rule 11).
//!
//! [`RecordSigner::keep`] makes a run's record admit exactly who holds its seats. It is one step under the
//! record's own lock: the record is verified, who holds each seat is asked of the board ([`Seats`]) while the
//! lock is held, the difference is taken (`continuum_workspec::keeper`), and this mind, the run's keeper, writes
//! it: every vouch to take back first, then every vouch to give.
//!
//! The board and the record are two stores and no step spans both, so the pass is convergent, never atomic: a
//! card released after the board was asked leaves a vouch that the next pass takes back. Until then that vouch
//! carries nothing, because a worker's own entry asks what she holds at the moment it is written
//! ([`Standing::Holder`](super::record_append::Standing)): a released or lapsed claim refuses her entry with the
//! record unchanged. A pass is therefore safe to run at any event, twice, or after a restart part way through.

use std::path::Path;

use continuum_host::durable;
use continuum_workspec::keeper::{Seat, Unseated};
use continuum_workspec::record::Head;
use continuum_workspec::{Signs, Unpadded};
use serde_json::{Map, Value};

use super::record_append::{now, AppendRefusal, Entry, Held, Intent, Standing};
use super::record_signer::RecordSigner;

/// Who holds a run's seats now, as the board says: asked once a pass, while the record is locked.
pub trait Seats {
    /// Every seat of the run with its card's live holder. An error is "unknown": the pass then writes nothing.
    fn held(&self) -> Result<Vec<Seat<'_>>, Box<dyn std::error::Error + Send + Sync>>;
}

/// What one pass wrote.
#[derive(Debug, PartialEq, Eq)]
pub struct Kept {
    pub withdrew: usize,
    pub vouched: usize,
    /// The seats held and not vouched, with why.
    pub unseated: Vec<(String, Unseated)>,
    /// The record's head after the pass: unchanged when it wrote nothing.
    pub head: Head,
}

impl RecordSigner {
    /// One keeper's pass over the record of `run` at `record`, as this mind. Refused, with nothing written, for
    /// a record this mind does not keep and for a board that cannot be read. A refusal part way through leaves
    /// the entries already written: they are withdrawals first, so the record then admits fewer writers than
    /// it should, and the next pass completes it.
    pub fn keep(&self, record: &Path, run: &str, seats: &dyn Seats) -> Result<Kept, AppendRefusal> {
        self.keep_as_of(record, run, seats, now)
    }

    /// [`Self::keep`] judged at what `now` answers when it is asked, which is after the board has been read (UTC
    /// as the spec writes a time), or at the record's last entry if that is later: the time rule an entry is written by, so a vouch that lapsed since the last entry does not
    /// stand for the pass while refusing her write (Codex on #6820).
    pub(super) fn keep_as_of(&self, record: &Path, run: &str, seats: &dyn Seats, now: impl FnOnce() -> String) -> Result<Kept, AppendRefusal> {
        let Some(lock) = durable::lock_standing(record)? else { return Err(AppendRefusal::NoRecord) };
        let held = Held { lock, record, intent: Intent::Continue };
        let mut text = String::new();
        let Some(verified) = Self::standing(&held, run, &mut text)? else { return Err(AppendRefusal::NoRecord) };
        if Signs::key(self) != *verified.admission.keeper() {
            return Err(AppendRefusal::NotKeeper);
        }
        let seats = seats.held().map_err(AppendRefusal::SeatsUnread)?;
        // The clock is read only now, after the board has answered and under the record's lock: a vouch that
        // lapsed while the board was being read does not stand for this pass (Codex on #6820).
        let now = now();
        let at = continuum_workspec::Time::read(&now).ok_or(AppendRefusal::ClockUnspelled(now))?;
        let pass = verified.admission.pass(&seats, at)?;
        let mut head = verified.head;
        for vouch in &pass.withdraw {
            let body = Map::from_iter([("entry".to_owned(), Value::from(vouch.to_string())), ("reason".to_owned(), Value::from("the seat's card is no longer held by this claim and key"))]); // cold: one entry being written
            head = self.write(&held, Entry { run, kind: "withdrew", body, standing: Standing::Keeper })?.head;
        }
        for grant in &pass.grant {
            let body = Map::from_iter([
                ("identity".to_owned(), Value::from(grant.identity.to_string())), // cold: one entry being written
                ("key".to_owned(), spelled(&Unpadded(grant.key))?),
                ("seat".to_owned(), Value::from(grant.seat.as_str())),
                ("work".to_owned(), spelled(&grant.work)?),
            ]);
            head = self.write(&held, Entry { run, kind: "vouched", body, standing: Standing::Keeper })?.head;
        }
        Ok(Kept { withdrew: pass.withdraw.len(), vouched: pass.grant.len(), unseated: pass.unseated, head })
    }
}

/// A value as an entry's body spells it.
fn spelled(what: &impl serde::Serialize) -> Result<Value, AppendRefusal> {
    serde_json::to_value(what).map_err(|why| AppendRefusal::NotCanonical(continuum_workspec::NotCanonical::Write(why.to_string()))) // cold: one entry being written; these types do not fail to serialize
}
