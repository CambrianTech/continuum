//! Packed lane terminal extension. Two UUIDs, position, applied rows, next entry, and one tag byte per member.
use super::lane::Request;
use super::lane::{Member, StepEnd, StepPhase};
use super::{put_u64, Bytes, Unpackable};

pub(super) const STRIDE: usize = 49;

pub(super) fn write<K: Copy + Into<[u8; 16]>>(
    members: &[Member<K>],
    out: &mut Vec<u8>,
) -> Result<(), Unpackable> {
    out.reserve(8 + STRIDE * members.len());
    put_u64(out, members.len() as u64);
    for m in members {
        let phase = match m.phase {
            StepPhase::Prefill => 0,
            StepPhase::Decode => 1,
        };
        let end = match m.end {
            StepEnd::Continues => 0,
            StepEnd::Done => 1,
            StepEnd::Withdrawn => 2,
            StepEnd::Failed => 3,
            StepEnd::Retry => 4,
        };
        let emitted = match m.emitted {
            0 => 0,
            1 => 2,
            _ => return Err(Unpackable::Malformed),
        };
        out.extend_from_slice(&m.stream.into());
        out.extend_from_slice(&m.request.0);
        put_u64(out, m.at);
        // Native batches and positions fit u32. Keep the 49-byte stride and reject wider inputs.
        for value in [m.applied, m.expected] {
            let word = u32::try_from(value).map_err(|_| Unpackable::Malformed)?;
            out.extend_from_slice(&word.to_le_bytes());
        }
        out.push(phase | emitted | (end << 3) | (u8::from(m.bound) << 2));
    }
    Ok(())
}

pub(super) fn read<K: From<[u8; 16]>>(b: &mut Bytes<'_>) -> Result<Vec<Member<K>>, Unpackable> {
    let count = usize::try_from(b.u64()?).map_err(|_| Unpackable::Malformed)?;
    if count.checked_mul(STRIDE) != Some(b.remaining()) {
        return Err(Unpackable::Malformed);
    }
    (0..count)
        .map(|_| {
            let stream = K::from(b.take()?);
            let request = Request(b.take()?);
            let at = b.u64()?;
            let applied = u64::from(u32::from_le_bytes(b.take()?));
            let expected = u64::from(u32::from_le_bytes(b.take()?));
            let tag = b.u8()?;
            let phase = if tag & 1 == 0 {
                StepPhase::Prefill
            } else {
                StepPhase::Decode
            };
            let emitted = u64::from((tag >> 1) & 1);
            let end = match tag >> 3 {
                0 => StepEnd::Continues,
                1 => StepEnd::Done,
                2 => StepEnd::Withdrawn,
                3 => StepEnd::Failed,
                4 => StepEnd::Retry,
                _ => return Err(Unpackable::Malformed),
            };
            Ok(Member {
                bound: tag & 4 != 0,
                stream,
                request,
                at,
                phase,
                applied,
                expected,
                emitted,
                end,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(id: u128) -> Member<[u8; 16]> {
        Member {
            stream: id.to_le_bytes(),
            request: Request((u128::MAX - id).to_le_bytes()),
            bound: id == 1,
            at: 43000,
            phase: StepPhase::Decode,
            applied: 1,
            expected: 43001,
            emitted: 1,
            end: StepEnd::Continues,
        }
    }
    #[test]
    fn same_total_different_peers_and_mixed_phases() {
        let mut previous = Vec::new();
        for peer in [2, 3] {
            let members = [
                Member {
                    phase: StepPhase::Prefill,
                    applied: 32,
                    expected: 43032,
                    emitted: 0,
                    ..decode(1)
                },
                decode(peer),
                Member {
                    applied: 0,
                    expected: 43000,
                    end: StepEnd::Done,
                    ..decode(4)
                },
            ];
            let mut out = Vec::new();
            assert_eq!(write(&members, &mut out), Ok(()));
            assert_ne!(previous, out);
            assert_eq!(
                read::<[u8; 16]>(&mut Bytes::new(&out)).as_deref(),
                Ok(members.as_slice())
            );
            previous = out;
        }
    }
    // what this catches: packing the physical row count as the logical continuation of a visual walk.
    #[test]
    fn physical_write_and_logical_continuation_round_trip_independently() {
        let visual = Member {
            phase: StepPhase::Prefill,
            at: 23559,
            applied: 8,
            expected: 23413,
            emitted: 0,
            ..decode(7)
        };
        let mut out = Vec::new();
        assert_eq!(write(&[visual], &mut out), Ok(()));
        assert_eq!(out.len(), 8 + STRIDE);
        assert_eq!(read(&mut Bytes::new(&out)), Ok(vec![visual]));
        for wide in [Member { expected: 1 << 32, ..visual }, Member { applied: 1 << 32, ..visual }] {
            assert_eq!(write(&[wide], &mut Vec::new()), Err(Unpackable::Malformed));
        }
    }

    #[test]
    fn rejects_short_trailing_impossible_count_and_unknown_tag() {
        let mut out = Vec::new();
        assert_eq!(write(&[decode(9)], &mut out), Ok(()));
        let malformed = |v: &[u8]| {
            assert_eq!(
                read::<[u8; 16]>(&mut Bytes::new(v)),
                Err(Unpackable::Malformed)
            )
        };
        for n in 0..out.len() {
            malformed(&out[..n]);
        }
        malformed(&u64::MAX.to_le_bytes());
        out.push(0);
        malformed(&out);
        out.pop();
        out[8 + STRIDE - 1] = 255;
        malformed(&out);
    }
    #[test]
    fn no_step_idle_peer_retry_and_adjacent_requests_remain_distinct() {
        let a = decode(1);
        let b = Member {
            request: decode(4).request,
            ..a
        };
        let idle = Member {
            applied: 0,
            expected: 43000,
            emitted: 0,
            end: StepEnd::Withdrawn,
            ..decode(2)
        };
        let rollback = Member {
            applied: 0,
            expected: 43000,
            emitted: 1,
            end: StepEnd::Retry,
            ..decode(3)
        };
        let failure = Member {
            emitted: 0,
            end: StepEnd::Failed,
            ..rollback
        };
        for members in [&[][..], &[a, idle, rollback][..], &[b, failure][..]] {
            let mut out = Vec::new();
            assert_eq!(write(members, &mut out), Ok(()));
            assert_eq!(
                read::<[u8; 16]>(&mut Bytes::new(&out)).as_deref(),
                Ok(members)
            );
        }
        assert_eq!(
            write(&[Member { emitted: 2, ..a }], &mut Vec::new()),
            Err(Unpackable::Malformed)
        );
    }
}
