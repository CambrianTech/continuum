//! The lane's decisions as a fixed binary layout (decide::packed; Joel, 2026-11-29: no costly encoding on the thread the
//! GPU waits on). The lane decides at every Core step, so its log is the largest a node writes: in MessagePack about
//! 1,350 bytes a decision, walked field by field. Here a mind is 152 fixed bytes, a situation a 16-byte head and its
//! minds, a 64-byte outcome head and its physical members.
//!
//! A mind: its key (16 bytes), urgency, phase, a flag byte saying which of her four facts that may be absent are present,
//! a pad byte, a basis word (two bits for each of the six costs her history answered: hers, this Core's, or the
//! initial), two pad bytes, then fourteen 8-byte fields. An outcome with no bounded mind waiting is its own flag.

mod packed_members;

use std::fmt::Debug;
use std::time::Duration;

use crate::component::Urgency;

use super::super::measured::{Basis, Known, Measured};
use super::super::packed::{put_duration, put_f64, put_u64, Bytes, Packed, Unpackable};
use super::lane::{self, Action, Lane, Mind, Outcome, Phase, Situation};

/// The bytes one mind takes.
const MIND: usize = 40 + 14 * 8;

/// A mind's flag bits: which of her facts that may be absent are present.
const DEADLINE: u8 = 1;
const KV: u8 = 1 << 1;
const COLD: u8 = 1 << 2;
const PREFIX_HIT: u8 = 1 << 3;
const UNSERVED: u8 = 1 << 4;
const FIRST_DECODE: u8 = 1 << 6;
const UNPRICED: u8 = 1 << 5;

fn flag<T>(measured: &Measured<T>, bit: u8) -> u8 {
    match measured {
        Measured::Value(_) => bit,
        Measured::Unmeasured => 0,
    }
}

/// An absent fact's bytes: zero, which its flag bit marks as absent.
fn fact<T: Copy>(measured: Measured<T>, absent: T) -> T {
    match measured {
        Measured::Value(value) => value,
        Measured::Unmeasured => absent,
    }
}

fn read_measured<T>(present: bool, value: T) -> Measured<T> {
    if present {
        Measured::Value(value)
    } else {
        Measured::Unmeasured
    }
}

fn basis_tag(basis: Basis) -> u16 {
    match basis {
        Basis::Hers => 0,
        Basis::Core => 1,
        Basis::Initial => 2,
    }
}

fn basis_of(word: u16, at: u32) -> Result<Basis, Unpackable> {
    match (word >> (2 * at)) & 0b11 {
        0 => Ok(Basis::Hers),
        1 => Ok(Basis::Core),
        2 => Ok(Basis::Initial),
        _ => Err(Unpackable::Malformed),
    }
}

fn urgency_tag(urgency: Urgency) -> u8 {
    match urgency {
        Urgency::Content => 0,
        Urgency::Want => 1,
        Urgency::Urgent => 2,
    }
}

fn urgency_of(tag: u8) -> Result<Urgency, Unpackable> {
    match tag {
        0 => Ok(Urgency::Content),
        1 => Ok(Urgency::Want),
        2 => Ok(Urgency::Urgent),
        _ => Err(Unpackable::Malformed),
    }
}

fn pack_mind<K: Copy + Into<[u8; 16]>>(mind: &Mind<K>, out: &mut Vec<u8>) -> Result<(), Unpackable> {
    let key: [u8; 16] = mind.mind.into();
    out.extend_from_slice(&key);
    let (phase, prefill_left, prefill_at) = match mind.phase {
        Phase::Prefill { remaining, at } => (0u8, remaining, at),
        Phase::Decode => (1, 0, 0),
    };
    let flags = (u8::from(mind.deadline.is_some()) * DEADLINE) | flag(&mind.kv_bytes, KV) | flag(&mind.cold_bytes, COLD) | flag(&mind.prefix_hit, PREFIX_HIT) | flag(&mind.unserved, UNSERVED) | (u8::from(mind.switch_unpriced) * UNPRICED) | (u8::from(mind.visit == lane::DecodeVisit::SecondDue) * FIRST_DECODE);
    let bases = [mind.remaining.basis(), mind.step.basis(), mind.switch_in.basis(), mind.overhead.basis(), mind.on_core.basis(), mind.depth.basis()]
        .into_iter()
        .enumerate()
        .fold(0u16, |word, (at, basis)| word | basis_tag(basis) << (2 * at));
    out.extend_from_slice(&[urgency_tag(mind.urgency), phase, flags, u8::from(mind.request.is_some())]);
    out.extend_from_slice(&mind.request.map_or([0; 16], |request| request.0));
    out.extend_from_slice(&bases.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    put_duration(out, mind.waited)?;
    put_duration(out, match mind.deadline {
        Some(bound) => bound,
        None => Duration::ZERO, // the flag byte says she has none
    })?;
    put_u64(out, prefill_left);
    put_u64(out, prefill_at);
    put_u64(out, fact(mind.kv_bytes, 0));
    put_u64(out, fact(mind.cold_bytes, 0));
    put_u64(out, mind.remaining.value());
    put_duration(out, mind.step.value())?;
    put_duration(out, mind.switch_in.value())?;
    put_duration(out, mind.overhead.value())?;
    put_duration(out, mind.on_core.value())?;
    put_f64(out, fact(mind.prefix_hit, 0.0));
    put_f64(out, mind.depth.value());
    put_u64(out, fact(mind.unserved, 0));
    Ok(())
}

fn unpack_mind<K: From<[u8; 16]>>(b: &mut Bytes<'_>) -> Result<Mind<K>, Unpackable> {
    let mut key = [0u8; 16];
    for byte in &mut key {
        *byte = b.u8()?;
    }
    let (urgency, phase, flags, has_request) = (urgency_of(b.u8()?)?, b.u8()?, b.u8()?, b.u8()?);
    let request = b.take()?;
    let request = match has_request { 0 => None, 1 => Some(lane::Request(request)), _ => return Err(Unpackable::Malformed) };
    let bases = u16::from_le_bytes([b.u8()?, b.u8()?]);
    let _pad = (b.u8()?, b.u8()?);
    let has = |bit: u8| flags & bit != 0;
    let waited = b.duration()?;
    let deadline = b.duration()?;
    let (prefill_left, prefill_at) = (b.u64()?, b.u64()?);
    let (kv, cold, remaining) = (b.u64()?, b.u64()?, b.u64()?);
    let (step, switch_in, overhead, on_core) = (b.duration()?, b.duration()?, b.duration()?, b.duration()?);
    let (prefix_hit, depth) = (b.f64()?, b.f64()?);
    let unserved = b.u64()?;
    Ok(Mind {
        mind: K::from(key),
        request,
        urgency,
        waited,
        deadline: has(DEADLINE).then_some(deadline),
        phase: match phase {
            0 => Phase::Prefill { remaining: prefill_left, at: prefill_at },
            1 => Phase::Decode,
            _ => return Err(Unpackable::Malformed),
        },
        kv_bytes: read_measured(has(KV), kv),
        cold_bytes: read_measured(has(COLD), cold),
        remaining: Known::new(remaining, basis_of(bases, 0)?),
        step: Known::new(step, basis_of(bases, 1)?),
        switch_in: Known::new(switch_in, basis_of(bases, 2)?),
        overhead: Known::new(overhead, basis_of(bases, 3)?),
        on_core: Known::new(on_core, basis_of(bases, 4)?),
        depth: Known::new(depth, basis_of(bases, 5)?),
        prefix_hit: read_measured(has(PREFIX_HIT), prefix_hit),
        unserved: read_measured(has(UNSERVED), unserved),
        visit: if has(FIRST_DECODE) { lane::DecodeVisit::SecondDue } else { lane::DecodeVisit::Open },
        switch_unpriced: has(UNPRICED),
    })
}

/// The lane's layout, over any key that is 16 bytes (a persona's id).
impl<K> Packed for Lane<K>
where
    K: Copy + Debug + PartialEq + Send + 'static + Into<[u8; 16]> + From<[u8; 16]>,
{
    const VERSION: u16 = 9; // separate physical row credit from the next entry coordinate
    /// Initial allocation for the head and a running mind. The frame grows with the offer.
    const SITUATION: usize = 16 + MIND;
    /// A flag word, tokens, engine, worst wait, worst deadline, switching, served.
    const OUTCOME: usize = 8 * 8 + packed_members::STRIDE;
    const POLICIES: &'static [&'static str] = &["baseline", "need-first", "cost-model", super::super::linear_ucb::NAME, super::lane_least_left::NAME]; // appended: a recorded index keeps its name
    const CONDITIONS: &'static [&'static str] = &[];

    fn pack_situation(s: &Situation<K>, out: &mut Vec<u8>) -> Result<(), Unpackable> {
        let ready = u32::try_from(s.ready.len()).map_err(|_| Unpackable::Malformed)?;
        out.extend_from_slice(&[u8::from(s.running.is_some()), u8::from(s.background_owed), 0, 0]);
        out.extend_from_slice(&ready.to_le_bytes());
        out.extend_from_slice(&s.batch_width.to_le_bytes());
        out.extend_from_slice(&s.batch_tokens.to_le_bytes());
        for mind in s.running.iter().chain(s.ready.iter()) {
            pack_mind(mind, out)?;
        }
        Ok(())
    }

    fn pack_action(action: Action) -> (u8, u64) {
        match action {
            Action::Continue => (0, 0),
            Action::Switch(slot) => (1, slot as u64),
            Action::Batch(lane::Batch::With(slot)) => (2, slot as u64),
            Action::Batch(lane::Batch::Peers) => (4, 0),
            Action::Idle => (3, 0),
        }
    }

    fn pack_outcome(o: &Outcome<K>, out: &mut Vec<u8>) -> Result<(), Unpackable> {
        let (unbounded, wait, bound) = match o.waited {
            lane::Waited::Nobody => (true, Duration::ZERO, Duration::ZERO),
            lane::Waited::Bounded { wait, bound } => (false, wait, bound),
        };
        let flags = u64::from(matches!(o.tokens, Measured::Value(_))) | u64::from(matches!(o.served, Measured::Value(_))) << 1 | u64::from(unbounded) << 2;
        put_u64(out, flags);
        put_u64(out, fact(o.tokens, 0));
        put_duration(out, o.engine)?;
        put_duration(out, wait)?;
        put_duration(out, bound)?;
        put_duration(out, o.switching)?;
        put_f64(out, fact(o.served, 0.0));
        packed_members::write(&o.members, out)
    }

    fn unpack_situation(b: &mut Bytes<'_>) -> Result<Situation<K>, Unpackable> {
        let (running, background_owed, _, _) = (b.u8()?, b.u8()?, b.u8()?, b.u8()?);
        let ready = u32::from_le_bytes([b.u8()?, b.u8()?, b.u8()?, b.u8()?]);
        let batch_width = u32::from_le_bytes([b.u8()?, b.u8()?, b.u8()?, b.u8()?]);
        let batch_tokens = u32::from_le_bytes([b.u8()?, b.u8()?, b.u8()?, b.u8()?]);
        let running = if running == 1 { Some(unpack_mind(b)?) } else { None };
        let ready = (0..ready).map(|_| unpack_mind(b)).collect::<Result<Vec<_>, _>>()?;
        Ok(Situation { running, ready, batch_width, batch_tokens, background_owed: background_owed == 1 })
    }

    fn unpack_action(tag: u8, payload: u64) -> Result<Action, Unpackable> {
        match tag {
            0 => Ok(Action::Continue),
            1 => usize::try_from(payload).map(Action::Switch).map_err(|_| Unpackable::Malformed),
            2 => usize::try_from(payload).map(|slot| Action::Batch(lane::Batch::With(slot))).map_err(|_| Unpackable::Malformed),
            4 if payload == 0 => Ok(Action::Batch(lane::Batch::Peers)),
            3 => Ok(Action::Idle),
            _ => Err(Unpackable::Malformed),
        }
    }

    fn unpack_outcome(b: &mut Bytes<'_>) -> Result<Outcome<K>, Unpackable> {
        let flags = b.u64()?;
        let tokens = b.u64()?;
        let (engine, wait, bound, switching) = (b.duration()?, b.duration()?, b.duration()?, b.duration()?);
        let served = b.f64()?;
        Ok(Outcome {
            members: packed_members::read(b)?,
            tokens: read_measured(flags & 1 != 0, tokens),
            engine,
            waited: if flags & 4 != 0 { lane::Waited::Nobody } else { lane::Waited::Bounded { wait, bound } },
            switching,
            served: read_measured(flags & 2 != 0, served),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::capture::Run;
    use super::super::super::packed::{pack_issue, pack_terminal, unpack_issue, unpack_terminal};
    use super::super::super::{Decided, Decider};
    use super::super::lane;
    use super::*;

    /// A 16-byte key, as a persona's id is.
    #[derive(Debug, Clone, Copy, PartialEq)]
    struct Key([u8; 16]);
    impl From<Key> for [u8; 16] {
        fn from(key: Key) -> Self {
            key.0
        }
    }
    impl From<[u8; 16]> for Key {
        fn from(bytes: [u8; 16]) -> Self {
            Key(bytes)
        }
    }

    #[test]
    fn a_wide_offer_keeps_its_tail_and_both_batch_rules() {
        let decoder = mind(1, Phase::Decode, true);
        let prefill = mind(2, Phase::Prefill { remaining: 100, at: 0 }, true);
        let mut ready = vec![prefill; 300];
        ready.extend([decoder, decoder, decoder]);
        let offer = Situation { running: Some(decoder), ready, batch_width: 3, batch_tokens: 512, background_owed: false };
        let mut bytes = Vec::new();
        <Lane<Key> as Packed>::pack_situation(&offer, &mut bytes).expect("finite test offer");
        let back = <Lane<Key> as Packed>::unpack_situation(&mut Bytes::new(&bytes)).expect("packed above");
        assert_eq!(back, offer);
        let mut slots = Vec::new();
        assert_eq!(lane::Batch::With(302).members(&back, &mut slots), [300, 302]);
        assert_eq!(lane::Batch::Peers.members(&back, &mut slots), [300, 301]);
        assert!(lane::Batch::With(299).members(&back, &mut slots).is_empty());
    }

    fn mind(n: u8, phase: Phase, measured: bool) -> Mind<Key> {
        let value = |v| if measured { Measured::Value(v) } else { Measured::Unmeasured };
        let basis = if measured { Basis::Hers } else { Basis::Initial };
        let known = |v| Known::new(v, basis);
        Mind {
            mind: Key([n; 16]),
            request: Some(lane::Request([n; 16])),
            urgency: Urgency::Want,
            waited: Duration::from_millis(100 * u64::from(n)),
            deadline: measured.then_some(Urgency::act_bound()),
            phase,
            kv_bytes: value(400_000_000),
            cold_bytes: value(0),
            remaining: Known::new(300, if measured { Basis::Core } else { Basis::Initial }),
            step: known(Duration::from_micros(437)),
            switch_in: known(Duration::from_millis(3)),
            on_core: known(Duration::from_millis(41)),
            overhead: known(Duration::from_millis(127)),
            depth: Known::new(2.4e-8, basis),
            prefix_hit: if measured { Measured::Value(0.9) } else { Measured::Unmeasured },
            unserved: if measured { Measured::Value(41) } else { Measured::Unmeasured },
            visit: if measured { lane::DecodeVisit::SecondDue } else { lane::DecodeVisit::Open },
            switch_unpriced: !measured,
        }
    }

    // what this catches (Joel, 2026-11-29: no costly encoding): a lane layout that does not read back what the lane saw
    // (a cost's basis read as another, a value lost, a phase or a slot lost), that grows past the size it declares,
    // or that loses the meaning of an unbounded deadline. A situation with a running mind and three ready ones, measured
    // and not, packed from a real lane decision; its outcome with no bounded mind waiting.
    #[test]
    fn a_lane_decision_packs_to_its_layout_and_reads_back_as_the_lane_saw_it() {
        let situation = Situation {
            running: Some(mind(0, Phase::Prefill { remaining: 8_924, at: 40_000 }, true)),
            ready: vec![mind(1, Phase::Prefill { remaining: 11_468, at: 0 }, true), mind(2, Phase::Decode, false), mind(3, Phase::Decode, true)],
            batch_width: 1,
            batch_tokens: 2_048,
            background_owed: true,
        };
        let policy = lane::algorithms::<Key>().and_then(|a| a.create(lane::SERVING)).expect("test: the serving lane algorithm"); // expect: registered by name
        let mut decider = Decider::new(policy, lane::DECISIONS);
        let Decided::Act(id, _) = decider.decide(&situation, &[]) else { panic!("the lane acts") };
        let record = decider.records().last().expect("test: recorded"); // expect: decided above
        let mut bytes = Vec::new();
        assert_eq!(pack_issue(Run(1), record, &situation, &mut bytes), Ok(()));
        assert_eq!(bytes.len(), super::super::super::packed::issue_bytes::<Lane<Key>>() - <Lane<Key> as Packed>::SITUATION + 16 + 4 * MIND, "four minds: the head and four mind records");
        let back = unpack_issue::<Lane<Key>>(&bytes).expect("test: it reads back"); // expect: packed above
        assert_eq!((back.id, &back.situation, back.verdict, back.policy), (id, &situation, record.verdict, record.policy));

        let outcome = Outcome { members: Vec::new(), tokens: Measured::Value(1_995), engine: Duration::from_millis(1_108), waited: lane::Waited::Nobody, switching: Duration::ZERO, served: Measured::Unmeasured };
        assert_eq!(pack_terminal::<Lane<Key>>(Run(1), id, &outcome, &mut bytes), Ok(()));
        assert_eq!(unpack_terminal::<Lane<Key>>(&bytes), Ok((Run(1), id, outcome)), "no bounded waiter reads back as no bounded waiter");
        for (tag, action) in [(0, Action::Continue), (1, Action::Switch(512)), (2, Action::Batch(lane::Batch::With(300))), (4, Action::Batch(lane::Batch::Peers)), (3, Action::Idle)] {
            let (packed_tag, payload) = <Lane<Key> as Packed>::pack_action(action);
            assert_eq!(packed_tag, tag);
            assert_eq!(<Lane<Key> as Packed>::unpack_action(packed_tag, payload), Ok(action));
        }
    }
}
