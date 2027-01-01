//! The account's records on disk: each said as one `AccountRecord` frame in the node's decision class (the evidence a
//! build is judged by, under the class's one eviction owner), so a window reads across a restart and a deploy is
//! compared with the build before it. A record is its tag, its time, then fixed little-endian fields: nothing is
//! encoded field by field by name (Joel, 2026-11-29: bytes stay bytes).


use continuum_capture::capture_log::{self, CaptureRecord};
use continuum_capture::capture_writer::Delivery;
use continuum_capture::frame::FrameKind;
use continuum_engine::inference::engine_turn::{EncodeCounts, EngineDiverged, Served, Start};
use continuum_types::ai::refusals::Miss;
use continuum_kernel::system_resources::disk_reporters::ClassWriter;
use uuid::Uuid;

use continuum_engine::ai::RequestId;

use super::{Loss, Ms, Record, Segment};

/// The node's account log's owner: one fixed id, so its log is found across restarts ("run-account" + 1).
pub const ACCOUNT_OWNER: Uuid = Uuid::from_u128(0x7275_6e2d_6163_636f_756e_7400_0000_0001);

/// What the account's log keeps under any disk pressure: every record its reload reads back at start (`HORIZON_MS`),
/// so a window over the build before a restart is still there to compare.
pub fn retention() -> continuum_capture::capture_pool::Horizon {
    continuum_capture::capture_pool::Horizon { owner: ACCOUNT_OWNER, need: continuum_capture::capture_pool::Need::WithinMs(super::HORIZON_MS) }
}

/// A record's bytes did not read as any record this layout writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

// One tag per record kind. The layout of 2026-12-10 (a turn keyed by its request id's 16 bytes, every record of a kind
// one shape) starts its tags at 20: a record of an earlier layout reads as `Malformed`, never as this one.
/// A finished turn, naming the model that served it (card de235c12). The layout without the model (tag 20, before
/// 2026-12-30) reads as `Malformed`: a shape change takes a new tag, never an upgrade reader — an empty string standing
/// in for "no model" is a sentinel, and this repo keeps no backward compatibility (DEVELOPMENT-DOCTRINE.md).
const FINISHED: u8 = 31;
const SWAPPED: u8 = 21;
const DIVERGED: u8 = 22;
const SEGMENT: u8 = 23;
const MEMORY: u8 = 24;
const BEGAN: u8 = 25;
const UNANSWERED: u8 = 26;
const LOST: u8 = 27;
const MOVE_TIMED: u8 = 28;
/// Where the Core's time went over a span: its from and to, then each kind's time (decode, prefill, switch, resume,
/// learn) as seconds and nanoseconds, then the tokens it decoded and prefilled. The span without its tokens (tag 29,
/// before 2026-12-12) reads as `Malformed`.
const CORE_TIME: u8 = 30;

struct Out(Vec<u8>);

impl Out {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn uuid(&mut self, v: Uuid) {
        self.0.extend_from_slice(v.as_bytes());
    }
    fn maybe(&mut self, v: Option<u64>) {
        match v {
            Some(v) => {
                self.u8(1);
                self.u64(v);
            }
            None => {
                self.u8(0);
                self.u64(0);
            }
        }
    }
    fn turn(&mut self, request: &RequestId) {
        self.uuid(request.as_uuid());
    }
    /// Counts a device may not keep: a flag, then each when it is present.
    fn counts<const N: usize>(&mut self, counts: Option<[u64; N]>) {
        self.u8(u8::from(counts.is_some()));
        for v in counts.into_iter().flatten() {
            self.u64(v);
        }
    }
    /// A length-prefixed string — the same shape [`In::text`] reads (bytes stay bytes).
    fn text(&mut self, v: &str) {
        self.u64(v.len() as u64);
        self.0.extend_from_slice(v.as_bytes());
    }
    fn loss(&mut self, loss: Loss) {
        match loss {
            Loss::Unrecorded => {
                self.u8(0);
                self.u64(0);
            }
            Loss::Unread(n) => {
                self.u8(1);
                self.u64(n);
            }
            Loss::Dropped(n) => {
                self.u8(2);
                self.u64(n);
            }
        }
    }
}

struct In<'b>(&'b [u8]);

impl In<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], Malformed> {
        let (head, rest) = (self.0.get(..n).ok_or(Malformed)?, self.0.get(n..).ok_or(Malformed)?);
        self.0 = rest;
        Ok(head)
    }
    /// The next `N` bytes as an array: the width is the reader's type, never a count typed at the call.
    fn array<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
        self.take(N)?.try_into().map_err(|_| Malformed)
    }
    fn u8(&mut self) -> Result<u8, Malformed> {
        Ok(u8::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64, Malformed> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    fn uuid(&mut self) -> Result<Uuid, Malformed> {
        Ok(Uuid::from_bytes(self.array()?))
    }
    fn flag(&mut self) -> Result<bool, Malformed> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Malformed),
        }
    }
    fn maybe(&mut self) -> Result<Option<u64>, Malformed> {
        let present = self.flag()?;
        let value = self.u64()?;
        Ok(present.then_some(value))
    }
    fn text(&mut self) -> Result<String, Malformed> {
        let len = usize::try_from(self.u64()?).map_err(|_| Malformed)?;
        String::from_utf8(self.take(len)?.to_vec()).map_err(|_| Malformed)
    }
    fn turn(&mut self) -> Result<RequestId, Malformed> {
        Ok(RequestId::of(self.uuid()?))
    }
    fn counts<const N: usize>(&mut self) -> Result<Option<[u64; N]>, Malformed> {
        if !self.flag()? {
            return Ok(None);
        }
        let mut counts = [0u64; N];
        for v in &mut counts {
            *v = self.u64()?;
        }
        Ok(Some(counts))
    }
    fn loss(&mut self) -> Result<Loss, Malformed> {
        let (code, n) = (self.u8()?, self.u64()?);
        match code {
            0 => Ok(Loss::Unrecorded),
            1 => Ok(Loss::Unread(n)),
            2 => Ok(Loss::Dropped(n)),
            _ => Err(Malformed),
        }
    }
}

fn start_code(start: Option<Start>) -> u8 {
    match start {
        None => 0,
        Some(Start::Append) => 1,
        Some(Start::Rewind) => 2,
        Some(Start::RewindRefused) => 3,
        Some(Start::Restart(Miss::Cold)) => 4,
        Some(Start::Restart(Miss::Diverged)) => 5,
        Some(Start::Restart(Miss::Basis)) => 6,
        Some(Start::Restart(Miss::NoCheckpoint)) => 7,
    }
}

fn start_of(code: u8) -> Result<Option<Start>, Malformed> {
    Ok(match code {
        0 => None,
        1 => Some(Start::Append),
        2 => Some(Start::Rewind),
        3 => Some(Start::RewindRefused),
        4 => Some(Start::Restart(Miss::Cold)),
        5 => Some(Start::Restart(Miss::Diverged)),
        6 => Some(Start::Restart(Miss::Basis)),
        7 => Some(Start::Restart(Miss::NoCheckpoint)),
        _ => return Err(Malformed),
    })
}

/// One record's bytes.
pub(super) fn encode(record: &Record<RequestId>) -> Vec<u8> {
    let mut out = Out(Vec::with_capacity(256));
    match record {
        Record::Finished { at, turn, measured: t } => {
            out.u8(FINISHED);
            out.u64(*at);
            out.turn(turn);
            out.uuid(t.persona);
            out.u8(u8::from(t.one_off));
            out.u8(start_code(t.start));
            out.maybe(t.boundary);
            out.maybe(t.learned_boundary);
            out.maybe(t.wait_ms);
            for v in [
                t.prompt_tokens, t.reused_tokens, t.shared_prefix_tokens, t.checkpoint_ms, t.longest_service_gap_ms, t.switches, t.switch_ms,
                t.prefill_ms, t.decode_ms, t.forward_ms, t.graphs_reused, t.gpu_ms, t.sample_ms, t.generated, t.total_ms,
            ] {
                out.u64(v);
            }
            out.counts(t.encodes.map(|e| [e.replayed, e.unrecorded, e.other_graph, e.buffers_freed, e.frees]));
            // The model this turn was served on (card de235c12), last as length-prefixed text — the shape change from
            // tag 20 takes this new tag; see the constant's comment.
            out.text(&t.model);
        }
        Record::Swapped { at, persona, took, copied } => {
            out.u8(SWAPPED);
            out.u64(*at);
            out.uuid(*persona);
            out.u64(took.as_secs());
            out.u64(u64::from(took.subsec_nanos()));
            out.counts(copied.map(|c| [c.kv_bytes, c.rs_bytes, c.kept_rows, c.waited, c.move_id]));
        }
        Record::CoreTime { at, time } => {
            out.u8(CORE_TIME);
            out.u64(*at);
            out.u64(time.from_ms);
            out.u64(time.to_ms);
            for part in [time.decode, time.prefill, time.switch, time.resume, time.learn] {
                out.u64(part.as_secs());
                out.u64(u64::from(part.subsec_nanos()));
            }
            out.u64(time.decoded);
            out.u64(time.prefilled);
        }
        Record::MoveTimed { at, persona, time } => {
            out.u8(MOVE_TIMED);
            out.u64(*at);
            out.uuid(*persona);
            out.u64(time.move_id);
            out.u8(match time.direction {
                continuum_engine::inference::engine_swap::Direction::In => 0,
                continuum_engine::inference::engine_swap::Direction::Out => 1,
            });
            out.u64(time.device.as_secs());
            out.u64(u64::from(time.device.subsec_nanos()));
            out.u64(u64::from(time.legs));
            out.u8(u8::from(time.timed));
        }
        Record::Diverged { at, diverged: d } => {
            out.u8(DIVERGED);
            out.u64(*at);
            out.uuid(d.persona);
            out.u64(d.held_tokens);
            out.u64(d.prompt_tokens);
            out.u64(d.shared_tokens);
        }
        Record::Segment { at, segment } => {
            out.u8(SEGMENT);
            out.u64(*at);
            out.u64(u64::from(segment.pid));
            out.u64(segment.build.len() as u64);
            out.0.extend_from_slice(segment.build.as_bytes());
        }
        Record::Memory { at, free, ours } => {
            out.u8(MEMORY);
            out.u64(*at);
            out.u64(*free);
            out.maybe(*ours);
        }
        Record::Began { at, turn, persona } | Record::Unanswered { at, turn, persona } => {
            out.u8(if matches!(record, Record::Began { .. }) { BEGAN } else { UNANSWERED });
            out.u64(*at);
            out.turn(turn);
            out.uuid(*persona);
        }
        Record::Lost { since, at, loss } => {
            out.u8(LOST);
            out.u64(*at);
            out.u64(*since);
            out.loss(*loss);
        }
    }
    out.0
}

/// A record read back.
pub(super) fn decode(bytes: &[u8]) -> Result<Record<RequestId>, Malformed> {
    let mut b = In(bytes);
    let tag = b.u8()?;
    let at: Ms = b.u64()?;
    Ok(match tag {
        FINISHED => {
            let key = b.turn()?;
            let persona = b.uuid()?;
            let one_off = b.flag()?;
            let start = start_of(b.u8()?)?;
            let (boundary, learned_boundary, wait_ms) = (b.maybe()?, b.maybe()?, b.maybe()?);
            let mut v = [0u64; 15];
            for slot in &mut v {
                *slot = b.u64()?;
            }
            let [prompt_tokens, reused_tokens, shared_prefix_tokens, checkpoint_ms, longest_service_gap_ms, switches, switch_ms, prefill_ms, decode_ms, forward_ms, graphs_reused, gpu_ms, sample_ms, generated, total_ms] = v;
            let encodes = b.counts()?.map(|[replayed, unrecorded, other_graph, buffers_freed, frees]| EncodeCounts { replayed, unrecorded, other_graph, buffers_freed, frees });
            // The model (card de235c12) is required here — records of tag 20 never reach this arm, so a finished turn
            // that reads carries the model it was served on. No empty-string stand-in: the doctrine keeps no upgrade reader.
            let model = b.text()?;
            let measured = Served {
                persona,
                one_off,
                model,
                prompt_tokens,
                reused_tokens,
                shared_prefix_tokens,
                start,
                boundary,
                learned_boundary,
                checkpoint_ms,
                wait_ms,
                longest_service_gap_ms,
                switches,
                switch_ms,
                prefill_ms,
                decode_ms,
                forward_ms,
                graphs_reused,
                encodes,
                gpu_ms,
                sample_ms,
                generated,
                total_ms,
            };
            Record::Finished { at, turn: key, measured }
        }
        SWAPPED => {
            let persona = b.uuid()?;
            let (secs, nanos) = (b.u64()?, b.u64()?);
            let took = std::time::Duration::new(secs, u32::try_from(nanos).map_err(|_| Malformed)?);
            let copied = b.counts()?.map(|[kv_bytes, rs_bytes, kept_rows, waited, move_id]| continuum_engine::inference::engine_swap::Traffic { kv_bytes, rs_bytes, kept_rows, waited, move_id });
            Record::Swapped { at, persona, took, copied }
        }
        CORE_TIME => {
            let (from_ms, to_ms) = (b.u64()?, b.u64()?);
            let mut parts = [std::time::Duration::ZERO; 5];
            for part in &mut parts {
                let (secs, nanos) = (b.u64()?, b.u64()?);
                *part = std::time::Duration::new(secs, u32::try_from(nanos).map_err(|_| Malformed)?);
            }
            let [decode, prefill, switch, resume, learn] = parts;
            let (decoded, prefilled) = (b.u64()?, b.u64()?);
            Record::CoreTime { at, time: continuum_engine::inference::engine_time::EngineTime { from_ms, to_ms, decode, prefill, switch, resume, learn, decoded, prefilled } }
        }
        MOVE_TIMED => {
            let persona = b.uuid()?;
            let move_id = b.u64()?;
            let direction = match b.u8()? {
                0 => continuum_engine::inference::engine_swap::Direction::In,
                1 => continuum_engine::inference::engine_swap::Direction::Out,
                _ => return Err(Malformed),
            };
            let (secs, nanos) = (b.u64()?, b.u64()?);
            let device = std::time::Duration::new(secs, u32::try_from(nanos).map_err(|_| Malformed)?);
            let legs = u32::try_from(b.u64()?).map_err(|_| Malformed)?;
            let timed = b.flag()?;
            Record::MoveTimed { at, persona, time: continuum_engine::inference::engine_swap::DeviceTime { move_id, direction, device, legs, timed } }
        }
        DIVERGED => Record::Diverged { at, diverged: EngineDiverged { persona: b.uuid()?, held_tokens: b.u64()?, prompt_tokens: b.u64()?, shared_tokens: b.u64()? } },
        SEGMENT => {
            let pid = u32::try_from(b.u64()?).map_err(|_| Malformed)?;
            Record::Segment { at, segment: Segment { build: b.text()?, pid } }
        }
        MEMORY => Record::Memory { at, free: b.u64()?, ours: b.maybe()? },
        BEGAN => Record::Began { at, turn: b.turn()?, persona: b.uuid()? },
        UNANSWERED => Record::Unanswered { at, turn: b.turn()?, persona: b.uuid()? },
        LOST => Record::Lost { at, since: b.u64()?, loss: b.loss()? },
        _ => return Err(Malformed),
    })
}

/// Why the capture writer did not take a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Unrecorded {
    /// No node writer runs yet (the account starts before boot starts the writer): the record is held and said with a
    /// later one.
    NoWriterYet,
    /// The writer's worker ended: a later process reading the log will not see the record.
    WriterGone,
}

/// Say `record` to the node's capture writer: it never waits on the disk. A record kind the log does not keep is said
/// as nothing.
pub(super) fn say(record: &Record<RequestId>) -> Result<(), Unrecorded> {
    let delivery = Delivery::Node;
    // the room first: with no writer yet nothing is encoded (a held record is encoded once, when it is written)
    match delivery.reserve::<1>() {
        Ok([slot]) => {
            let bytes = encode(record);
            if bytes.is_empty() {
                return Ok(()); // the unspent slot frees itself
            }
            delivery.deliver(CaptureRecord { owner: ACCOUNT_OWNER, origin: continuum_capture::origin::Origin::Node, kind: FrameKind::AccountRecord, header: Vec::new(), runs: vec![bytes.into()], captured_at_ms: record.at() }, slot);
            Ok(())
        }
        Err(continuum_capture::capture_room::Unreserved::NoWriter) => Err(Unrecorded::NoWriterYet),
        Err(continuum_capture::capture_room::Unreserved::WriterGone) => {
            continuum_base::probe!(class = "vitals.account.unrecorded", "the capture writer's worker ended: this account record is not in the log, and a later window misses it");
            Err(Unrecorded::WriterGone)
        }
    }
}

/// Every record of the account's log said at or after `since`, oldest first; a record that does not read is skipped and
/// counted.
pub(super) fn load(class: &ClassWriter, since: Ms, mut each: impl FnMut(&[u8])) -> Result<usize, capture_log::LogError> {
    let mut unread = 0;
    capture_log::scan(&class.owned_by(ACCOUNT_OWNER), |_, frame| match (frame.kind, frame.runs.first()) {
        (FrameKind::AccountRecord, Some(bytes)) if at_of(bytes).is_some_and(|at| at >= since) => each(bytes),
        (FrameKind::AccountRecord, Some(_)) => {}
        _ => unread += 1,
    })?;
    Ok(unread)
}

/// When a record's bytes say it happened.
fn at_of(bytes: &[u8]) -> Option<Ms> {
    bytes.get(1..9).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use continuum_engine::ai::RequestId;

    use continuum_capture::capture::fixture_class;

    use super::*;
    use crate::account::{Store, Window};

    fn turn(persona: Uuid) -> Served {
        Served {
            persona,
            one_off: false,
            model: "ggml-org/fixture-GGUF".to_string(),
            prompt_tokens: 127_505,
            reused_tokens: 9_713,
            shared_prefix_tokens: 9_713,
            start: Some(Start::Restart(Miss::Diverged)),
            boundary: Some(127_000),
            learned_boundary: None,
            checkpoint_ms: 4,
            wait_ms: Some(928),
            longest_service_gap_ms: 1_028,
            switches: 85,
            switch_ms: 3,
            prefill_ms: 9_292,
            decode_ms: 16_352,
            forward_ms: 3_955,
            graphs_reused: 547,
            encodes: Some(EncodeCounts { replayed: 540, unrecorded: 1, other_graph: 2, buffers_freed: 4, frees: 9 }),
            gpu_ms: 11_655,
            sample_ms: 739,
            generated: 550,
            total_ms: 101_190,
        }
    }

    // what this catches: a record that reads back as another (a field shifted, a start's cause or an absent wait lost),
    // which would make every window across a restart wrong while looking whole. Every kind of record reads back as it
    // was written; a truncated record is refused.
    #[test]
    fn every_record_reads_back_as_it_was_written() {
        let her = Uuid::from_u128(0x8044);
        let (first, second) = (RequestId::mint(), RequestId::mint());
        let records: Vec<Record<RequestId>> = vec![
            Record::Finished { at: 1, turn: RequestId::mint(), measured: turn(her) },
            Record::Finished { at: 1, turn: RequestId::mint(), measured: Served { encodes: None, ..turn(her) } },
            Record::Swapped { at: 2, persona: her, took: Duration::new(3, 24_000), copied: None },
            Record::Swapped { at: 2, persona: her, took: Duration::new(0, 105_000_000), copied: Some(continuum_engine::inference::engine_swap::Traffic { kv_bytes: 12_288, rs_bytes: 20_201_472, kept_rows: 24, waited: 1, move_id: 7 }) },
            Record::CoreTime { at: 2, time: continuum_engine::inference::engine_time::EngineTime { from_ms: 1, to_ms: 2, decode: Duration::from_micros(310), prefill: Duration::new(0, 7), switch: Duration::from_millis(1), resume: Duration::ZERO, learn: Duration::from_secs(3), decoded: 41, prefilled: 2_048 } },
            Record::MoveTimed { at: 2, persona: her, time: continuum_engine::inference::engine_swap::DeviceTime { move_id: 6, direction: continuum_engine::inference::engine_swap::Direction::Out, device: Duration::from_micros(9_250), legs: 1, timed: true } },
            Record::MoveTimed { at: 2, persona: her, time: continuum_engine::inference::engine_swap::DeviceTime { move_id: 5, direction: continuum_engine::inference::engine_swap::Direction::In, device: Duration::ZERO, legs: 2, timed: false } },
            Record::Diverged { at: 3, diverged: EngineDiverged { persona: her, held_tokens: 15_287, prompt_tokens: 127_505, shared_tokens: 9_713 } },
            Record::Segment { at: 4, segment: crate::account::Segment { build: "eda68d6943".into(), pid: 52_885 } },
            Record::Memory { at: 5, free: 44_530_230_886, ours: Some(22_533 * 1_048_576) },
            Record::Memory { at: 6, free: 1, ours: None },
            Record::Began { at: 7, turn: first, persona: her },
            Record::Unanswered { at: 8, turn: first, persona: her },
            Record::Finished { at: 9, turn: second, measured: turn(her) },
            Record::Lost { since: 10, at: 10, loss: crate::account::Loss::Unrecorded },
            Record::Lost { since: 0, at: 11, loss: crate::account::Loss::Unread(2) },
            Record::Lost { since: 6, at: 12, loss: crate::account::Loss::Dropped(3) },
        ];
        for record in &records {
            let bytes = encode(record);
            assert_eq!(decode(&bytes).as_ref(), Ok(record), "{record:?}");
            assert_eq!(decode(&bytes[..bytes.len() - 1]), Err(Malformed), "a truncated record is refused");
        }
        // what this catches: a record of an earlier layout (its tag below 20) read as this one, its bytes taken for an id
        let mut earlier = encode(&records[0]);
        earlier[0] = 1;
        assert_eq!(decode(&earlier), Err(Malformed));
    }

    // what this catches (card de235c12): the shape change smuggling in an upgrade reader. The layout before the model
    // ends at its counts under tag 20; read by THIS build it is refused as Malformed — never a finished turn with no
    // model named, because an empty string standing in for "no model" is a sentinel (DEVELOPMENT-DOCTRINE.md: this repo
    // keeps no backward compatibility; Fable, 2026-12-30). Same convention as CORE_TIME's tag-29 spans.
    #[test]
    fn a_record_of_the_layout_before_model_is_refused() {
        let her = Uuid::from_u128(0x8044);
        let model = "ggml-org/fixture-GGUF";
        let said = Record::Finished { at: 1, turn: RequestId::mint(), measured: Served { model: model.to_string(), ..turn(her) } };
        let mut bytes = encode(&said);
        // Reconstruct the earlier layout exactly: strip the trailing text — its length's 8 bytes FOLLOWED BY the
        // bytes, so the length is not at the end — then restore tag 20, what this build wrote before de235c12.
        bytes.truncate(bytes.len() - 8 - model.len());
        bytes[0] = 20;
        assert_eq!(decode(&bytes), Err(Malformed), "a record of the earlier layout never reads as this one");
    }

    // what this catches (the M5's before/after windows straddle a deploy): a store that starts empty in every process, so
    // a window before the restart reads as nothing. Records said by one process are read back by the next one's store,
    // and the window over them is whole, with the earlier process as its segment.
    #[test]
    fn the_next_process_reads_back_what_this_one_said() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: a temp dir
        let class = fixture_class(dir.path());
        let delivery = Delivery::inline(fixture_class(dir.path()));
        let her = Uuid::from_u128(0x75ec);
        let said: Vec<Record<RequestId>> = vec![
            Record::Segment { at: 1_000, segment: crate::account::Segment { build: "d28726b1c3".into(), pid: 1 } },
            Record::Finished { at: 61_000, turn: RequestId::mint(), measured: turn(her) },
            // her next turn stalls through the restart, and the account had missed facts before it: both outlive the process
            Record::Began { at: 90_000, turn: RequestId::mint(), persona: her },
            Record::Lost { since: 61_000, at: 100_000, loss: crate::account::Loss::Dropped(2) },
        ];
        for record in &said {
            let Ok([slot]) = delivery.reserve::<1>() else { panic!("an inline place") };
            delivery.deliver(CaptureRecord { owner: ACCOUNT_OWNER, origin: continuum_capture::origin::Origin::Node, kind: FrameKind::AccountRecord, header: Vec::new(), runs: vec![encode(record).into()], captured_at_ms: record.at() }, slot);
        }
        let mut next = Store::new_for_test();
        assert!(matches!(next.load(&class, 120_000), Ok(0)), "every record reads");
        let Some(window) = Window::new(1_000, 120_000) else { panic!("a window") };
        let read = next.read(window, 120_000);
        assert_eq!((read.account.completions, read.account.residents), (1, 1));
        assert_eq!(read.account.unfinished_at_end, 1, "her stalled turn is still running after the restart");
        assert_eq!(read.coverage.gaps, vec![crate::account::Gap::Lost(crate::account::Loss::Dropped(2))], "the known gap survives the restart");
        assert_eq!(read.segments.iter().map(|s| (s.began, s.segment.build.as_str(), s.roster.clone())).collect::<Vec<_>>(), vec![(1_000, "d28726b1c3", vec![her])]);
    }
}
