//! What crosses the socket for one frame: a fixed little-endian header. No pixels, no JSON, no image encoding.
//!
//! A slot is the reader's from the header until it says so: [`encode_release_into`] names the exact frame it
//! gives back (generation and sequence, not only channel and slot), so a late or repeated release, or one for a
//! channel number a later track reuses, can never free a frame someone still reads.
//!
//! Every byte here arrives from another process. [`parse_frame`] refuses an unknown value by name; the spans it
//! returns are checked against the mapped length by `HostPlanes::new` before any reader computes an address.

use continuum_frame::{
    CaptureSeq, CaptureTime, Device, FrameId, Generation, LumaEntry, Matrix, Pixels, PlaneSpan, Range, Rotation,
    Siting, SourceId, Span, Stated, SurfaceDesc, Yuv,
};
use std::num::{NonZeroU16, NonZeroU32};

use crate::luma::LumaNote;
use crate::voice::VoiceNote;

/// Which of a block's frame slots holds the planes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Slot(pub u8);

/// One frame the bridge wrote: what it is, where it is, and the slot the core now holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockFrame {
    pub desc: SurfaceDesc,
    pub slot: Slot,
    spans: [PlaneSpan; 3],
}

impl BlockFrame {
    pub fn new(desc: SurfaceDesc, slot: Slot, planes: &[PlaneSpan]) -> Option<Self> {
        if planes.len() != desc.pixels.planes() {
            return None;
        }
        let mut spans = [PlaneSpan { offset: 0, stride: 0, rows: 0 }; 3];
        spans.iter_mut().zip(planes).for_each(|(kept, given)| *kept = *given);
        Some(Self { desc, slot, spans })
    }

    /// The planes' spans, as many as the layout has. Unchecked until `HostPlanes::new` sees the mapped length.
    pub fn spans(&self) -> &[PlaneSpan] {
        &self.spans[..self.desc.pixels.planes()]
    }
}

/// The frame a slot is given back for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Release {
    pub frame: FrameId,
    pub slot: Slot,
}

/// Why a header is not a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BlockError {
    #[error("the header ends after {0} bytes")]
    Short(usize),
    #[error("{0} bytes follow the header")]
    Trailing(usize),
    #[error("layout {0} is not one this build reads")]
    Layout(u8),
    #[error("colour matrix {0} is not one this build reads")]
    Matrix(u8),
    #[error("colour range {0} is not one this build reads")]
    Range(u8),
    #[error("chroma siting {0} is not one this build reads")]
    Siting(u8),
    #[error("colour source {0} is not one this build reads")]
    Stated(u8),
    #[error("rotation {0} is not one this build reads")]
    Rotation(u8),
    #[error("a frame has no zero dimension")]
    Empty,
    #[error("luma note flags {0} are not ones this build reads")]
    LumaFlags(u8),
    #[error("a span has no sample frames")]
    NoSamples,
}

const FRAME_HEAD: usize = 4 + 8 + 8 + 4 + 4 + 7;
const SPAN: usize = 8 + 4 + 4;
const RELEASE: usize = 4 + 8 + 1;

/// How long the payload of a frame in `pixels` is.
pub(crate) fn frame_len(pixels: Pixels) -> usize {
    FRAME_HEAD + SPAN * pixels.planes()
}

/// The payload of a block-frame message for `frame`, into `buf` (cleared first, capacity reused).
pub fn encode_frame_into(buf: &mut Vec<u8>, frame: &BlockFrame) {
    let desc = &frame.desc;
    let (layout, yuv) = match desc.pixels {
        Pixels::Rgba8 => (0u8, None),
        Pixels::Bgra8 => (1, None),
        Pixels::Nv12(yuv) => (2, Some(yuv)),
        Pixels::I420(yuv) => (3, Some(yuv)),
    };
    // a layout with no colour facts sends zeros, and the reader does not interpret them
    let colour = yuv.map_or([0u8; 4], |yuv| {
        [
            match yuv.matrix {
                Matrix::Bt601 => 0,
                Matrix::Bt709 => 1,
                Matrix::Bt2020 => 2,
            },
            match yuv.range {
                Range::Limited => 0,
                Range::Full => 1,
            },
            match yuv.siting {
                Siting::Center => 0,
                Siting::Left => 1,
                Siting::TopLeft => 2,
            },
            match yuv.stated {
                Stated::Reported => 0,
                Stated::CodecDefault => 1,
            },
        ]
    });
    let rotation = match desc.rotation {
        Rotation::R0 => 0u8,
        Rotation::R90 => 1,
        Rotation::R180 => 2,
        Rotation::R270 => 3,
    };
    buf.clear();
    buf.reserve(FRAME_HEAD + SPAN * frame.spans().len());
    buf.extend_from_slice(&desc.id.generation.0.to_le_bytes());
    buf.extend_from_slice(&desc.id.seq.0.to_le_bytes());
    buf.extend_from_slice(&desc.captured_at.0.to_le_bytes());
    buf.extend_from_slice(&desc.size.0.get().to_le_bytes());
    buf.extend_from_slice(&desc.size.1.get().to_le_bytes());
    buf.push(layout);
    buf.extend_from_slice(&colour);
    buf.push(rotation);
    buf.push(frame.slot.0);
    for span in frame.spans() {
        buf.extend_from_slice(&span.offset.to_le_bytes());
        buf.extend_from_slice(&span.stride.to_le_bytes());
        buf.extend_from_slice(&span.rows.to_le_bytes());
    }
}

/// The frame a block-frame payload on `channel` names. The channel is the frame's source: it is
/// bound once when the track opens, and the generation tells one binding of a channel number from the next.
pub fn parse_frame(channel: u16, payload: &[u8]) -> Result<BlockFrame, BlockError> {
    let mut rest = Fields { rest: payload, read: 0 };
    let generation = Generation(u32::from_le_bytes(rest.take()?));
    let seq = CaptureSeq(u64::from_le_bytes(rest.take()?));
    let captured_at = CaptureTime(u64::from_le_bytes(rest.take()?));
    let width = NonZeroU32::new(u32::from_le_bytes(rest.take()?)).ok_or(BlockError::Empty)?;
    let height = NonZeroU32::new(u32::from_le_bytes(rest.take()?)).ok_or(BlockError::Empty)?;
    let [layout, matrix, range, siting, stated, rotation, slot] = rest.take()?;
    let yuv = || -> Result<Yuv, BlockError> {
        Ok(Yuv {
            matrix: match matrix {
                0 => Matrix::Bt601,
                1 => Matrix::Bt709,
                2 => Matrix::Bt2020,
                other => return Err(BlockError::Matrix(other)),
            },
            range: match range {
                0 => Range::Limited,
                1 => Range::Full,
                other => return Err(BlockError::Range(other)),
            },
            siting: match siting {
                0 => Siting::Center,
                1 => Siting::Left,
                2 => Siting::TopLeft,
                other => return Err(BlockError::Siting(other)),
            },
            stated: match stated {
                0 => Stated::Reported,
                1 => Stated::CodecDefault,
                other => return Err(BlockError::Stated(other)),
            },
        })
    };
    let pixels = match layout {
        0 => Pixels::Rgba8,
        1 => Pixels::Bgra8,
        2 => Pixels::Nv12(yuv()?),
        3 => Pixels::I420(yuv()?),
        other => return Err(BlockError::Layout(other)),
    };
    let rotation = match rotation {
        0 => Rotation::R0,
        1 => Rotation::R90,
        2 => Rotation::R180,
        3 => Rotation::R270,
        other => return Err(BlockError::Rotation(other)),
    };
    let mut spans = [PlaneSpan { offset: 0, stride: 0, rows: 0 }; 3];
    for span in spans.iter_mut().take(pixels.planes()) {
        *span = PlaneSpan {
            offset: u64::from_le_bytes(rest.take()?),
            stride: u32::from_le_bytes(rest.take()?),
            rows: u32::from_le_bytes(rest.take()?),
        };
    }
    rest.end()?;
    Ok(BlockFrame {
        desc: SurfaceDesc {
            id: FrameId { source: SourceId(u32::from(channel)), generation, seq },
            captured_at,
            size: (width, height),
            rotation,
            device: Device(0),
            pixels,
        },
        slot: Slot(slot),
        spans,
    })
}

/// The payload of a release message: the reader's last holder of `release.frame` is done.
pub fn encode_release_into(buf: &mut Vec<u8>, release: Release) {
    buf.clear();
    buf.reserve(RELEASE);
    buf.extend_from_slice(&release.frame.generation.0.to_le_bytes());
    buf.extend_from_slice(&release.frame.seq.0.to_le_bytes());
    buf.push(release.slot.0);
}

/// The frame and slot a release payload on `channel` gives back.
pub fn parse_release(channel: u16, payload: &[u8]) -> Result<Release, BlockError> {
    let mut rest = Fields { rest: payload, read: 0 };
    let generation = Generation(u32::from_le_bytes(rest.take()?));
    let seq = CaptureSeq(u64::from_le_bytes(rest.take()?));
    let [slot] = rest.take()?;
    rest.end()?;
    Ok(Release {
        frame: FrameId { source: SourceId(u32::from(channel)), generation, seq },
        slot: Slot(slot),
    })
}

/// The payload of a luma note: generation, slot, flags, the entry's width and height, then the capture's sequence and
/// time. 28 bytes.
pub fn encode_luma_note_into(buf: &mut Vec<u8>, note: LumaNote) {
    buf.clear();
    buf.extend_from_slice(&note.generation.0.to_le_bytes());
    buf.extend_from_slice(&note.slot.to_le_bytes());
    buf.extend_from_slice(&[u8::from(note.entry.full_frame), 0]);
    buf.extend_from_slice(&note.size.0.get().to_le_bytes());
    buf.extend_from_slice(&note.size.1.get().to_le_bytes());
    buf.extend_from_slice(&note.entry.seq.0.to_le_bytes());
    buf.extend_from_slice(&note.entry.captured_at.0.to_le_bytes());
}

/// The entry a luma note on `channel` names. The slot is checked against the ring where the note is used.
pub fn parse_luma_note(channel: u16, payload: &[u8]) -> Result<LumaNote, BlockError> {
    let mut rest = Fields { rest: payload, read: 0 };
    let generation = Generation(u32::from_le_bytes(rest.take()?));
    let slot = u16::from_le_bytes(rest.take()?);
    let full_frame = match rest.take()? {
        [0, 0] => false,
        [1, 0] => true,
        [flags, _] => return Err(BlockError::LumaFlags(flags)),
    };
    let mut edge = || NonZeroU16::new(u16::from_le_bytes(rest.take()?)).ok_or(BlockError::Empty);
    let size = (edge()?, edge()?);
    let seq = CaptureSeq(u64::from_le_bytes(rest.take()?));
    let captured_at = CaptureTime(u64::from_le_bytes(rest.take()?));
    rest.end()?;
    Ok(LumaNote { source: SourceId(u32::from(channel)), generation, slot, size, entry: LumaEntry { seq, captured_at, full_frame } })
}

/// The payload of a voice note: generation, slot, how many sample frames the span has, then its first one's number and
/// capture time. 24 bytes, and no sample.
pub fn encode_voice_note_into(buf: &mut Vec<u8>, note: VoiceNote) {
    buf.clear();
    buf.extend_from_slice(&note.generation.0.to_le_bytes());
    buf.extend_from_slice(&note.slot.to_le_bytes());
    buf.extend_from_slice(&note.span.frames.get().to_le_bytes());
    buf.extend_from_slice(&note.span.first.to_le_bytes());
    buf.extend_from_slice(&note.span.captured_at.0.to_le_bytes());
}

/// The span a voice note on `channel` names. The slot is checked against the ring where the note is used.
pub fn parse_voice_note(channel: u16, payload: &[u8]) -> Result<VoiceNote, BlockError> {
    let mut rest = Fields { rest: payload, read: 0 };
    let generation = Generation(u32::from_le_bytes(rest.take()?));
    let slot = u16::from_le_bytes(rest.take()?);
    let frames = NonZeroU16::new(u16::from_le_bytes(rest.take()?)).ok_or(BlockError::NoSamples)?;
    let first = u64::from_le_bytes(rest.take()?);
    let captured_at = CaptureTime(u64::from_le_bytes(rest.take()?));
    rest.end()?;
    Ok(VoiceNote { source: SourceId(u32::from(channel)), generation, slot, span: Span { first, frames, captured_at } })
}

/// The header's remaining bytes, read a field at a time.
struct Fields<'a> {
    rest: &'a [u8],
    read: usize,
}

impl Fields<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], BlockError> {
        let (field, rest) = self
            .rest
            .split_first_chunk::<N>()
            .ok_or(BlockError::Short(self.read + self.rest.len()))?;
        self.rest = rest;
        self.read += N;
        Ok(*field)
    }

    fn end(&self) -> Result<(), BlockError> {
        match self.rest.len() {
            0 => Ok(()),
            extra => Err(BlockError::Trailing(extra)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a voice note read back as another span, and one cut short or with no samples taken for a span.
    #[test]
    fn a_voice_note_names_its_span_and_a_short_or_empty_one_is_refused() {
        let Some(frames) = NonZeroU16::new(160) else { panic!("test: a span") };
        let span = Span { first: 48_000, frames, captured_at: CaptureTime(3_000_000) };
        let note = VoiceNote { source: SourceId(7), generation: Generation(2), slot: 5, span };
        let mut payload = Vec::new();
        encode_voice_note_into(&mut payload, note);
        assert_eq!((payload.len(), parse_voice_note(7, &payload)), (24, Ok(note)));
        assert_eq!(parse_voice_note(7, &payload[..23]), Err(BlockError::Short(23)));
        payload[6..8].fill(0);
        assert_eq!(parse_voice_note(7, &payload), Err(BlockError::NoSamples));
    }

    fn frame(pixels: Pixels, planes: &[PlaneSpan]) -> BlockFrame {
        let size = NonZeroU32::new(1280).zip(NonZeroU32::new(720)).expect("non-zero literals");
        BlockFrame::new(
            SurfaceDesc {
                id: FrameId { source: SourceId(9), generation: Generation(4), seq: CaptureSeq(77) },
                captured_at: CaptureTime(1_234_567),
                size,
                rotation: Rotation::R270,
                device: Device(0),
                pixels,
            },
            Slot(2),
            planes,
        )
        .expect("as many spans as the layout has planes")
    }

    // what this catches: a field the writer and the reader disagree on. Every layout, with its colour facts,
    // rotation, slot and each plane's span, is read back as it was written, and the source is the channel.
    #[test]
    fn a_frame_is_read_back_as_it_was_written() {
        let yuv = Yuv { matrix: Matrix::Bt2020, range: Range::Full, siting: Siting::TopLeft, stated: Stated::CodecDefault };
        let span = |offset, stride, rows| PlaneSpan { offset, stride, rows };
        let cases = [
            frame(Pixels::Bgra8, &[span(64, 5120, 720)]),
            frame(Pixels::Nv12(yuv), &[span(0, 1344, 720), span(967_680, 1344, 360)]),
            frame(Pixels::I420(yuv), &[span(0, 1280, 720), span(921_600, 640, 360), span(1_152_000, 640, 360)]),
        ];
        let mut buf = Vec::new();
        for written in cases {
            encode_frame_into(&mut buf, &written);
            assert_eq!(parse_frame(9, &buf), Ok(written));
        }
    }

    // what this catches: a header from another process trusted past what it holds. A cut header, bytes after
    // it, a zero dimension and each value this build does not know are refused by name, never read as a frame.
    #[test]
    fn a_header_this_build_cannot_read_is_refused_by_name() {
        let yuv = Yuv { matrix: Matrix::Bt709, range: Range::Limited, siting: Siting::Left, stated: Stated::Reported };
        let mut buf = Vec::new();
        encode_frame_into(&mut buf, &frame(Pixels::Nv12(yuv), &[
            PlaneSpan { offset: 0, stride: 1280, rows: 720 },
            PlaneSpan { offset: 921_600, stride: 1280, rows: 360 },
        ]));
        for cut in 0..buf.len() {
            assert!(matches!(parse_frame(9, &buf[..cut]), Err(BlockError::Short(_))), "cut at {cut}");
        }
        let mut longer = buf.clone();
        longer.push(0);
        assert_eq!(parse_frame(9, &longer), Err(BlockError::Trailing(1)));
        let with = |at: usize, value: u8| {
            let mut bytes = buf.clone();
            bytes[at] = value;
            parse_frame(9, &bytes).map(|_| ())
        };
        assert_eq!(with(28, 9), Err(BlockError::Layout(9)));
        assert_eq!(with(29, 9), Err(BlockError::Matrix(9)));
        assert_eq!(with(30, 9), Err(BlockError::Range(9)));
        assert_eq!(with(31, 9), Err(BlockError::Siting(9)));
        assert_eq!(with(32, 9), Err(BlockError::Stated(9)));
        assert_eq!(with(33, 9), Err(BlockError::Rotation(9)));
        let mut empty = buf.clone();
        empty[20..24].fill(0);
        assert_eq!(parse_frame(9, &empty), Err(BlockError::Empty));
    }

    // what this catches: a release that frees the wrong frame. It names the generation and the sequence it is
    // for, so the bridge can tell it from a release of the same slot or channel number in another binding.
    #[test]
    fn a_release_names_the_frame_it_gives_back() {
        let release = Release {
            frame: FrameId { source: SourceId(9), generation: Generation(4), seq: CaptureSeq(77) },
            slot: Slot(2),
        };
        let mut buf = Vec::new();
        encode_release_into(&mut buf, release);
        assert_eq!(parse_release(9, &buf), Ok(release));
        assert!(matches!(parse_release(9, &buf[..buf.len() - 1]), Err(BlockError::Short(_))));
    }

    // what this catches: a note read as another entry (a reader holding the wrong slot's bytes), or flags this
    // build does not know taken as known.
    #[test]
    fn a_luma_note_round_trips_and_refuses_what_it_cannot_read() {
        let note = LumaNote {
            source: SourceId(9),
            generation: Generation(4),
            slot: 31,
            size: (NonZeroU16::MAX, NonZeroU16::MIN),
            entry: LumaEntry { seq: CaptureSeq(u64::MAX - 1), captured_at: CaptureTime(1 << 40), full_frame: true },
        };
        let mut buf = Vec::new();
        encode_luma_note_into(&mut buf, note);
        assert_eq!((buf.len(), parse_luma_note(9, &buf)), (28, Ok(note)));
        assert!(matches!(parse_luma_note(9, &buf[..23]), Err(BlockError::Short(_))));
        buf[6] = 2;
        assert_eq!(parse_luma_note(9, &buf), Err(BlockError::LumaFlags(2)));
    }
}
