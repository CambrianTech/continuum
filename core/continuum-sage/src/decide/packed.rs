//! A use case's decisions as fixed binary layouts (Joel, 2026-11-29: "Does it need to be json? Seems slow ... encoding
//! can become costly"; CONTINUUM-ENGINE.md §2: bytes stay bytes, with a typed descriptor). A capture of a [`Packed`]
//! use case writes each issue and outcome as fixed little-endian fields at declared sizes: no field-by-field walk, no
//! names written per record, the same bytes on every node of the grid. Its layout's version travels in each frame's
//! header, so a reader refuses a layout it does not know rather than misreading it.
//!
//! The parts every use case shares (the decider's run, the decision's id, the verdict, the chooser) are packed here,
//! once; a use case packs only its own situation, action and outcome. A chooser is written as its index in the use
//! case's declared list of policies, a deferral's condition as its index in its declared conditions: a name outside them
//! is a typed [`Unpackable`], never a sentinel.

use std::time::Duration;

use super::capture::Run;
use super::policy::PolicyId;
use super::record::{DecisionId, Record, Verdict};
use super::use_case::{Deferred, UseCase};

/// Why a decision could not be packed or unpacked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unpackable {
    /// Its chooser is not one of the use case's declared policies.
    Policy(&'static str),
    /// Its deferral's condition is not one of the use case's declared conditions.
    Condition(&'static str),
    /// A duration past what 64 bits of nanoseconds hold (584 years).
    Duration,
    /// Bytes shorter than the layout, or a tag no layout writes.
    Malformed,
}

/// A use case whose decisions pack to fixed layouts.
pub trait Packed: UseCase {
    /// The layout's version: changed whenever a field moves.
    const VERSION: u16;
    /// The most bytes its situation takes in an issue (exactly, for a situation of fixed fields; at most, for one that
    /// holds a bounded list), and its outcome in a terminal.
    const SITUATION: usize;
    const OUTCOME: usize;
    /// The policies that may choose its decisions, by the names they register under.
    const POLICIES: &'static [&'static str];
    /// The conditions its envelope defers on.
    const CONDITIONS: &'static [&'static str];

    fn pack_situation(situation: &Self::Situation, out: &mut Vec<u8>) -> Result<(), Unpackable>;
    /// An action as a tag and a payload (a slot, a mask): the payload is the layout's one 8-byte action field.
    fn pack_action(action: Self::Action) -> (u8, u64);
    fn pack_outcome(outcome: &Self::Outcome, out: &mut Vec<u8>) -> Result<(), Unpackable>;
    fn unpack_situation(bytes: &mut Bytes<'_>) -> Result<Self::Situation, Unpackable>;
    fn unpack_action(tag: u8, payload: u64) -> Result<Self::Action, Unpackable>;
    fn unpack_outcome(bytes: &mut Bytes<'_>) -> Result<Self::Outcome, Unpackable>;
}

/// The bytes an issue of `U` takes: run, id, the verdict (tag, action, expected or index) and the chooser, then its
/// situation.
pub const fn issue_bytes<U: Packed>() -> usize {
    8 + 8 + 1 + 1 + 1 + 8 + 8 + 8 + 8 + U::SITUATION
}

/// The bytes a terminal of `U` takes: run, id, then its outcome.
pub const fn terminal_bytes<U: Packed>() -> usize {
    8 + 8 + U::OUTCOME
}

/// A duration as nanoseconds, little-endian.
pub fn put_duration(out: &mut Vec<u8>, d: Duration) -> Result<(), Unpackable> {
    out.extend_from_slice(&u64::try_from(d.as_nanos()).map_err(|_| Unpackable::Duration)?.to_le_bytes());
    Ok(())
}

pub fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

pub fn put_f64(out: &mut Vec<u8>, v: f64) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// Fixed fields read in order from a packed record.
pub struct Bytes<'b> {
    rest: &'b [u8],
}

impl<'b> Bytes<'b> {
    pub fn new(bytes: &'b [u8]) -> Self {
        Self { rest: bytes }
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N], Unpackable> {
        let (head, rest) = self.rest.split_first_chunk::<N>().ok_or(Unpackable::Malformed)?;
        self.rest = rest;
        Ok(*head)
    }

    pub fn u8(&mut self) -> Result<u8, Unpackable> {
        self.take::<1>().map(|[b]| b)
    }

    pub fn u64(&mut self) -> Result<u64, Unpackable> {
        self.take::<8>().map(u64::from_le_bytes)
    }

    pub fn f64(&mut self) -> Result<f64, Unpackable> {
        self.take::<8>().map(f64::from_le_bytes)
    }

    pub fn duration(&mut self) -> Result<Duration, Unpackable> {
        self.u64().map(Duration::from_nanos)
    }
}

fn index_of(names: &'static [&'static str], name: &'static str, missing: Unpackable) -> Result<u8, Unpackable> {
    names.iter().position(|known| *known == name).and_then(|at| u8::try_from(at).ok()).ok_or(missing)
}

/// Pack `record`'s issue in `situation`, decided by `run`, into `out` (cleared first; `issue_bytes::<U>()` long after).
pub fn pack_issue<U: Packed>(run: Run, record: &Record<U>, situation: &U::Situation, out: &mut Vec<u8>) -> Result<(), Unpackable> {
    out.clear();
    put_u64(out, run.0);
    put_u64(out, record.id.0);
    // the verdict: its tag, its action's tag and payload (or none), then its one number and its index
    let none = (0u8, 0u64);
    let (tag, (action, payload), number, index) = match record.verdict {
        Verdict::Vacant => (0u8, none, 0.0, 0u64),
        Verdict::Forced(action) => (1, U::pack_action(action), 0.0, 0),
        Verdict::Chosen { action, expected } => (2 + u8::from(expected.is_some()), U::pack_action(action), expected.unwrap_or(0.0), 0), // unwrap_or: the tag says whether it was expected
        Verdict::Refused { action, index } => (4, U::pack_action(action), 0.0, index as u64),
        Verdict::Deferred(Deferred { condition, have, need }) => (5, (index_of(U::CONDITIONS, condition, Unpackable::Condition(condition))?, 0), have, need.to_bits()),
    };
    let policy = index_of(U::POLICIES, record.policy.name, Unpackable::Policy(record.policy.name))?;
    out.extend_from_slice(&[tag, action, policy]);
    put_u64(out, record.policy.parameters);
    put_f64(out, number);
    put_u64(out, index);
    put_u64(out, payload);
    U::pack_situation(situation, out)
}

/// Pack decision `id`'s outcome, decided by `run`, into `out` (cleared first).
pub fn pack_terminal<U: Packed>(run: Run, id: DecisionId, outcome: &U::Outcome, out: &mut Vec<u8>) -> Result<(), Unpackable> {
    out.clear();
    put_u64(out, run.0);
    put_u64(out, id.0);
    U::pack_outcome(outcome, out)
}

/// An issue read back from its packed bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct Unpacked<U: UseCase> {
    pub run: Run,
    pub id: DecisionId,
    pub situation: U::Situation,
    pub verdict: Verdict<U::Action>,
    pub policy: PolicyId,
}

/// Read an issue of `U` back.
pub fn unpack_issue<U: Packed>(bytes: &[u8]) -> Result<Unpacked<U>, Unpackable> {
    let mut b = Bytes::new(bytes);
    let (run, id) = (Run(b.u64()?), DecisionId(b.u64()?));
    let (tag, action, policy) = (b.u8()?, b.u8()?, b.u8()?);
    let parameters = b.u64()?;
    let number = b.f64()?;
    let index = b.u64()?;
    let payload = b.u64()?;
    let verdict = match tag {
        0 => Verdict::Vacant,
        1 => Verdict::Forced(U::unpack_action(action, payload)?),
        2 => Verdict::Chosen { action: U::unpack_action(action, payload)?, expected: None },
        3 => Verdict::Chosen { action: U::unpack_action(action, payload)?, expected: Some(number) },
        4 => Verdict::Refused { action: U::unpack_action(action, payload)?, index: usize::try_from(index).map_err(|_| Unpackable::Malformed)? },
        5 => Verdict::Deferred(Deferred { condition: U::CONDITIONS.get(usize::from(action)).copied().ok_or(Unpackable::Malformed)?, have: number, need: f64::from_bits(index) }),
        _ => return Err(Unpackable::Malformed),
    };
    let name = U::POLICIES.get(usize::from(policy)).copied().ok_or(Unpackable::Malformed)?;
    Ok(Unpacked { run, id, situation: U::unpack_situation(&mut b)?, verdict, policy: PolicyId { name, parameters } })
}

/// Read a terminal of `U` back: its run, its decision and its outcome.
pub fn unpack_terminal<U: Packed>(bytes: &[u8]) -> Result<(Run, DecisionId, U::Outcome), Unpackable> {
    let mut b = Bytes::new(bytes);
    Ok((Run(b.u64()?), DecisionId(b.u64()?), U::unpack_outcome(&mut b)?))
}
