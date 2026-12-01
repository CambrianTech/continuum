//! A sealed step's durable record: her step and its elements in their sealed order, versioned binary. The one format
//! recovery, replay, the live checker and the simulator all read (THE-WHOLE-MIND.md §7, "The live history is the
//! recording"). Links are not stored: they are a function of the order, recomputed by the one append.

use crate::cause::{Cause, ElementId, Origin};

use super::{Activity, Arrival, Corrupt, Step, Visibility};

const VERSION: u8 = 1;

/// One sealed step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sealed {
    pub step: Step,
    pub arrivals: Vec<Arrival>,
}

impl Sealed {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + self.arrivals.iter().map(|a| 64 + a.body.len()).sum::<usize>());
        out.push(VERSION);
        out.extend_from_slice(&self.step.as_u64().to_le_bytes());
        out.extend_from_slice(&(self.arrivals.len() as u32).to_le_bytes());
        for arrival in &self.arrivals {
            out.extend_from_slice(&arrival.id.as_u128().to_le_bytes());
            match arrival.cause {
                Cause::Of(id) => {
                    out.push(0);
                    out.extend_from_slice(&id.as_u128().to_le_bytes());
                }
                Cause::Root(Origin::External) => out.push(1),
                Cause::Root(Origin::ActivityStart) => out.push(2),
                Cause::Unrecorded => out.push(3),
            }
            match arrival.waits_on {
                None => out.push(0),
                Some(id) => {
                    out.push(1);
                    out.extend_from_slice(&id.as_u128().to_le_bytes());
                }
            }
            out.extend_from_slice(&arrival.activity.as_u128().to_le_bytes());
            out.extend_from_slice(&arrival.said_ms.to_le_bytes());
            out.push(match arrival.visibility {
                Visibility::Shared => 0,
                Visibility::Private => 1,
            });
            out.extend_from_slice(&(arrival.body.len() as u32).to_le_bytes());
            out.extend_from_slice(&arrival.body);
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Corrupt> {
        let mut read = Reader(bytes);
        let version = read.u8()?;
        if version != VERSION {
            return Err(Corrupt::UnknownTag(version));
        }
        let step = Step(read.u64()?);
        let count = read.u32()?;
        let mut arrivals = Vec::with_capacity(count.min(4096) as usize);
        for _ in 0..count {
            let id = ElementId::from_u128(read.u128()?);
            let cause = match read.u8()? {
                0 => Cause::Of(ElementId::from_u128(read.u128()?)),
                1 => Cause::Root(Origin::External),
                2 => Cause::Root(Origin::ActivityStart),
                3 => Cause::Unrecorded,
                tag => return Err(Corrupt::UnknownTag(tag)),
            };
            let waits_on = match read.u8()? {
                0 => None,
                1 => Some(ElementId::from_u128(read.u128()?)),
                tag => return Err(Corrupt::UnknownTag(tag)),
            };
            let activity = Activity::from_u128(read.u128()?);
            let said_ms = read.u64()?;
            let visibility = match read.u8()? {
                0 => Visibility::Shared,
                1 => Visibility::Private,
                tag => return Err(Corrupt::UnknownTag(tag)),
            };
            let length = read.u32()? as usize;
            let body = Box::from(read.take(length)?);
            arrivals.push(Arrival { id, cause, waits_on, activity, said_ms, visibility, body });
        }
        if !read.0.is_empty() {
            return Err(Corrupt::Truncated);
        }
        Ok(Self { step, arrivals })
    }
}

struct Reader<'b>(&'b [u8]);

impl<'b> Reader<'b> {
    fn take(&mut self, n: usize) -> Result<&'b [u8], Corrupt> {
        if self.0.len() < n {
            return Err(Corrupt::Truncated);
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], Corrupt> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8, Corrupt> {
        Ok(self.array::<1>()?[0])
    }

    fn u32(&mut self) -> Result<u32, Corrupt> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64, Corrupt> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    fn u128(&mut self) -> Result<u128, Corrupt> {
        Ok(u128::from_le_bytes(self.array()?))
    }
}
