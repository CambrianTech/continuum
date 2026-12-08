//! The lane's decisions as a fixed binary layout (decide::packed; Joel, 2026-11-29: no costly encoding on the thread the
//! GPU waits on). The lane decides at every Core step, so its log is the largest a node writes: in MessagePack about
//! 1,350 bytes a decision, walked field by field. Here a mind is 120 fixed bytes, a situation an 8-byte head and its
//! minds (bounded by `SLOTS`), an outcome 56 bytes; four minds come to 488.
//!
//! A mind: its key (16 bytes), urgency, phase, two flag bytes saying which of the ten values that may be absent or not
//! yet measured are present, her tenure on the Core in whole milliseconds (4 bytes, once padding: a record written
//! before it has the flag clear and reads her tenure as not measured), then twelve 8-byte fields. A deadline of `Duration::MAX` in an outcome (no
//! bounded mind waiting) is its own flag: the value it means, kept exactly.

use std::fmt::Debug;
use std::time::Duration;

use crate::component::Urgency;

use super::super::measured::Measured;
use super::super::packed::{put_duration, put_f64, put_u64, Bytes, Packed, Unpackable};
use super::lane::{Action, Lane, Mind, Outcome, Phase, Situation, SLOTS};

/// The bytes one mind takes.
const MIND: usize = 24 + 12 * 8;

/// A mind's flag bits: which of its optional values are present.
const DEADLINE: u8 = 1;
const KV: u8 = 1 << 1;
const COLD: u8 = 1 << 2;
const REMAINING: u8 = 1 << 3;
const STEP: u8 = 1 << 4;
const SWITCH_IN: u8 = 1 << 5;
const OVERHEAD: u8 = 1 << 6;
const PREFIX_HIT: u8 = 1 << 7;
/// The second flag byte's bits.
const CHUNK_CURVE: u8 = 1;
const ON_CORE: u8 = 1 << 1;

fn flag<T>(measured: &Measured<T>, bit: u8) -> u8 {
    if matches!(measured, Measured::Value(_)) {
        bit
    } else {
        0
    }
}

fn measured_u64(m: Measured<u64>) -> u64 {
    m.value().unwrap_or(0) // unwrap_or: the flag byte says whether it was measured
}

fn measured_duration(out: &mut Vec<u8>, m: Measured<Duration>) -> Result<(), Unpackable> {
    put_duration(out, m.value().unwrap_or(Duration::ZERO)) // unwrap_or: the flag byte says whether it was measured
}

/// Her tenure in whole milliseconds (the lane's history says it in them, `LaneHistory::fill`), refused past what four
/// bytes hold (49 days on one Core without a switch); zero when not measured, which the flag byte says.
fn tenure_ms(on_core: Measured<Duration>) -> Result<u32, Unpackable> {
    match on_core {
        Measured::Value(held) => u32::try_from(held.as_millis()).map_err(|_| Unpackable::Malformed),
        Measured::Unmeasured => Ok(0),
    }
}

fn read_measured<T>(present: bool, value: T) -> Measured<T> {
    if present {
        Measured::Value(value)
    } else {
        Measured::Unmeasured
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
    let flags = u8::from(mind.deadline.is_some()) * DEADLINE
        | flag(&mind.kv_bytes, KV)
        | flag(&mind.cold_bytes, COLD)
        | flag(&mind.remaining, REMAINING)
        | flag(&mind.step, STEP)
        | flag(&mind.switch_in, SWITCH_IN)
        | flag(&mind.overhead, OVERHEAD)
        | flag(&mind.prefix_hit, PREFIX_HIT);
    out.extend_from_slice(&[urgency_tag(mind.urgency), phase, flags, flag(&mind.depth, CHUNK_CURVE) | flag(&mind.on_core, ON_CORE)]);
    out.extend_from_slice(&tenure_ms(mind.on_core)?.to_le_bytes());
    put_duration(out, mind.waited)?;
    put_duration(out, mind.deadline.unwrap_or(Duration::ZERO))?; // unwrap_or: the flag byte says whether she has one
    put_u64(out, prefill_left);
    put_u64(out, prefill_at);
    put_u64(out, measured_u64(mind.kv_bytes));
    put_u64(out, measured_u64(mind.cold_bytes));
    put_u64(out, measured_u64(mind.remaining));
    measured_duration(out, mind.step)?;
    measured_duration(out, mind.switch_in)?;
    measured_duration(out, mind.overhead)?;
    put_f64(out, mind.prefix_hit.value().unwrap_or(0.0)); // unwrap_or: the flag byte says whether it was measured
    put_f64(out, mind.depth.value().unwrap_or(0.0)); // unwrap_or: the second flag byte says whether it was measured
    Ok(())
}

fn unpack_mind<K: From<[u8; 16]>>(b: &mut Bytes<'_>) -> Result<Mind<K>, Unpackable> {
    let mut key = [0u8; 16];
    for byte in &mut key {
        *byte = b.u8()?;
    }
    let (urgency, phase, flags, more) = (urgency_of(b.u8()?)?, b.u8()?, b.u8()?, b.u8()?);
    let tenure = u32::from_le_bytes([b.u8()?, b.u8()?, b.u8()?, b.u8()?]);
    let has = |bit: u8| flags & bit != 0;
    let waited = b.duration()?;
    let deadline = b.duration()?;
    let (prefill_left, prefill_at) = (b.u64()?, b.u64()?);
    let (kv, cold, remaining) = (b.u64()?, b.u64()?, b.u64()?);
    let (step, switch_in, overhead) = (b.duration()?, b.duration()?, b.duration()?);
    let (prefix_hit, depth) = (b.f64()?, b.f64()?);
    Ok(Mind {
        mind: K::from(key),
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
        remaining: read_measured(has(REMAINING), remaining),
        step: read_measured(has(STEP), step),
        switch_in: read_measured(has(SWITCH_IN), switch_in),
        on_core: read_measured(more & ON_CORE != 0, Duration::from_millis(u64::from(tenure))),
        overhead: read_measured(has(OVERHEAD), overhead),
        depth: read_measured(more & CHUNK_CURVE != 0, depth),
        prefix_hit: read_measured(has(PREFIX_HIT), prefix_hit),
    })
}

/// The lane's layout, over any key that is 16 bytes (a persona's id).
impl<K> Packed for Lane<K>
where
    K: Copy + Debug + PartialEq + Send + 'static + Into<[u8; 16]> + From<[u8; 16]>,
{
    const VERSION: u16 = 2;
    /// A head (running present, ready count, background owed, padding, batch width) and at most SLOTS + 1 minds.
    const SITUATION: usize = 8 + (SLOTS + 1) * MIND;
    /// A flag word, tokens, engine, worst wait, worst deadline, switching, served.
    const OUTCOME: usize = 7 * 8;
    const POLICIES: &'static [&'static str] = &["baseline", "need-first", "cost-model", super::super::linear_ucb::NAME];
    const CONDITIONS: &'static [&'static str] = &[];

    fn pack_situation(s: &Situation<K>, out: &mut Vec<u8>) -> Result<(), Unpackable> {
        let ready = u8::try_from(s.ready.len()).map_err(|_| Unpackable::Malformed)?;
        out.extend_from_slice(&[u8::from(s.running.is_some()), ready, u8::from(s.background_owed), 0]);
        out.extend_from_slice(&s.batch_width.to_le_bytes());
        for mind in s.running.iter().chain(s.ready.iter()) {
            pack_mind(mind, out)?;
        }
        Ok(())
    }

    fn pack_action(action: Action) -> (u8, u64) {
        match action {
            Action::Continue => (0, 0),
            Action::Switch(slot) => (1, u64::from(slot)),
            Action::Batch(mask) => (2, mask),
            Action::Idle => (3, 0),
        }
    }

    fn pack_outcome(o: &Outcome, out: &mut Vec<u8>) -> Result<(), Unpackable> {
        let unbounded = o.worst_deadline == Duration::MAX;
        let flags = u64::from(matches!(o.tokens, Measured::Value(_))) | u64::from(matches!(o.served, Measured::Value(_))) << 1 | u64::from(unbounded) << 2;
        put_u64(out, flags);
        put_u64(out, o.tokens.value().unwrap_or(0)); // unwrap_or: the flag word says whether it was measured
        put_duration(out, o.engine)?;
        put_duration(out, o.worst_wait)?;
        put_duration(out, if unbounded { Duration::ZERO } else { o.worst_deadline })?;
        put_duration(out, o.switching)?;
        put_f64(out, o.served.value().unwrap_or(0.0)); // unwrap_or: the flag word says whether it was measured
        Ok(())
    }

    fn unpack_situation(b: &mut Bytes<'_>) -> Result<Situation<K>, Unpackable> {
        let (running, ready, background_owed, _pad) = (b.u8()?, b.u8()?, b.u8()?, b.u8()?);
        let batch_width = u32::from_le_bytes([b.u8()?, b.u8()?, b.u8()?, b.u8()?]);
        let running = if running == 1 { Some(unpack_mind(b)?) } else { None };
        let ready = (0..ready).map(|_| unpack_mind(b)).collect::<Result<Vec<_>, _>>()?;
        Ok(Situation { running, ready, batch_width, background_owed: background_owed == 1 })
    }

    fn unpack_action(tag: u8, payload: u64) -> Result<Action, Unpackable> {
        match tag {
            0 => Ok(Action::Continue),
            1 => u8::try_from(payload).map(Action::Switch).map_err(|_| Unpackable::Malformed),
            2 => Ok(Action::Batch(payload)),
            3 => Ok(Action::Idle),
            _ => Err(Unpackable::Malformed),
        }
    }

    fn unpack_outcome(b: &mut Bytes<'_>) -> Result<Outcome, Unpackable> {
        let flags = b.u64()?;
        let tokens = b.u64()?;
        let (engine, worst_wait, worst_deadline, switching) = (b.duration()?, b.duration()?, b.duration()?, b.duration()?);
        let served = b.f64()?;
        Ok(Outcome {
            tokens: read_measured(flags & 1 != 0, tokens),
            engine,
            worst_wait,
            worst_deadline: if flags & 4 != 0 { Duration::MAX } else { worst_deadline },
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

    fn mind(n: u8, phase: Phase, measured: bool) -> Mind<Key> {
        let value = |v| if measured { Measured::Value(v) } else { Measured::Unmeasured };
        Mind {
            mind: Key([n; 16]),
            urgency: Urgency::Want,
            waited: Duration::from_millis(100 * u64::from(n)),
            deadline: measured.then_some(Urgency::act_bound()),
            phase,
            kv_bytes: value(400_000_000),
            cold_bytes: value(0),
            remaining: value(300),
            step: if measured { Measured::Value(Duration::from_micros(437)) } else { Measured::Unmeasured },
            switch_in: if measured { Measured::Value(Duration::from_millis(3)) } else { Measured::Unmeasured },
            on_core: if measured { Measured::Value(Duration::from_millis(41)) } else { Measured::Unmeasured },
            overhead: if measured { Measured::Value(Duration::from_millis(127)) } else { Measured::Unmeasured },
            depth: if measured { Measured::Value(2.4e-8) } else { Measured::Unmeasured },
            prefix_hit: if measured { Measured::Value(0.9) } else { Measured::Unmeasured },
        }
    }

    // what this catches (Joel, 2026-11-29: no costly encoding): a lane layout that does not read back what the lane saw
    // (a measured value read as unmeasured or the reverse, a phase or a slot lost), that grows past the size it declares,
    // or that loses the meaning of an unbounded deadline. A situation with a running mind and three ready ones, measured
    // and not, packed from a real lane decision; its outcome with no bounded mind waiting.
    #[test]
    fn a_lane_decision_packs_to_its_layout_and_reads_back_as_the_lane_saw_it() {
        let situation = Situation {
            running: Some(mind(0, Phase::Prefill { remaining: 8_924, at: 40_000 }, true)),
            ready: vec![mind(1, Phase::Prefill { remaining: 11_468, at: 0 }, true), mind(2, Phase::Decode, false), mind(3, Phase::Decode, true)],
            batch_width: 1,
            background_owed: true,
        };
        let policy = lane::algorithms::<Key>().and_then(|a| a.create(lane::SERVING)).expect("test: the serving lane algorithm"); // expect: registered by name
        let mut decider = Decider::new(policy, lane::DECISIONS);
        let Decided::Act(id, _) = decider.decide(&situation, &[]) else { panic!("the lane acts") };
        let record = decider.records().last().expect("test: recorded"); // expect: decided above
        let mut bytes = Vec::new();
        assert_eq!(pack_issue(Run(1), record, &mut bytes), Ok(()));
        assert_eq!(bytes.len(), super::super::super::packed::issue_bytes::<Lane<Key>>() - <Lane<Key> as Packed>::SITUATION + 8 + 4 * MIND, "four minds: the head and four mind records");
        let back = unpack_issue::<Lane<Key>>(&bytes).expect("test: it reads back"); // expect: packed above
        assert_eq!((back.id, &back.situation, back.verdict, back.policy), (id, &situation, record.verdict, record.policy));

        let outcome = Outcome { tokens: Measured::Value(1_995), engine: Duration::from_millis(1_108), worst_wait: Duration::from_millis(1_108), worst_deadline: Duration::MAX, switching: Duration::ZERO, served: Measured::Unmeasured };
        assert_eq!(pack_terminal::<Lane<Key>>(Run(1), id, &outcome, &mut bytes), Ok(()));
        assert_eq!(unpack_terminal::<Lane<Key>>(&bytes), Ok((Run(1), id, outcome)), "an unbounded deadline reads back as the value it means");
        for (tag, action) in [(0, Action::Continue), (1, Action::Switch(5)), (2, Action::Batch(0b1011)), (3, Action::Idle)] {
            let (packed_tag, payload) = <Lane<Key> as Packed>::pack_action(action);
            assert_eq!(packed_tag, tag);
            assert_eq!(<Lane<Key> as Packed>::unpack_action(packed_tag, payload), Ok(action));
        }
    }
}
