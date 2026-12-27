//! One turn in a chain's file: its counts in the open, its ids sealed.

use std::io::Read;

use uuid::Uuid;

/// The words of a frame's header, after the generation it is.
const WORDS: usize = 6;
const GENERATION: usize = std::mem::size_of::<Uuid>();
pub(crate) const HEADER: usize = GENERATION + WORDS * 8;

/// A turn's counts, in tokens of its stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Counts {
    /// The generation of hers this turn is: after a restart a chain goes on only from the turn her stream ended with, and two
    /// turns can leave the same ids (Codex).
    pub generation: Uuid,
    /// Where what she was sent begins: what her stream held as the turn before it ended.
    pub first: u64,
    pub sent: u64,
    pub wrote: u64,
    /// What her stream held as the turn ended: a sampled end is written and never decoded, so it can be short of the end.
    pub held: u64,
    /// Whether what only she may keep was in view in this turn or in any before it in the chain.
    pub alone: bool,
}

impl Counts {
    /// Where her reply begins, and one past the last id she wrote; `None` when they are no positions at all.
    pub(crate) fn spans(&self) -> Option<(u64, u64)> {
        let reply_from = self.first.checked_add(self.sent)?;
        let end = reply_from.checked_add(self.wrote)?;
        (reply_from <= self.held && self.held <= end).then_some((reply_from, end))
    }

    pub(crate) fn header(&self, sealed: usize) -> [u8; HEADER] {
        let mut out = [0u8; HEADER];
        out[..GENERATION].copy_from_slice(self.generation.as_bytes());
        // usize to u64: lossless on every target we build
        for (at, word) in [self.first, self.sent, self.wrote, self.held, u64::from(self.alone), sealed as u64].into_iter().enumerate() {
            let from = GENERATION + at * 8;
            out[from..from + 8].copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    /// The counts and the sealed length a header states.
    fn stated(raw: &[u8; HEADER]) -> (Self, u64) {
        let word = |at: usize| {
            let mut word = [0u8; 8];
            let from = GENERATION + at * 8;
            word.copy_from_slice(&raw[from..from + 8]);
            u64::from_le_bytes(word)
        };
        let mut generation = [0u8; GENERATION];
        generation.copy_from_slice(&raw[..GENERATION]);
        (Self { generation: Uuid::from_bytes(generation), first: word(0), sent: word(1), wrote: word(2), held: word(3), alone: word(4) != 0 }, word(5))
    }

    /// What the seal of the frame at `place` of `file` binds.
    pub(crate) fn binding(&self, stream: Uuid, file: Uuid, place: u64) -> Vec<u8> {
        let mut bound = Vec::with_capacity(16 + 16 + 8 + HEADER);
        bound.extend_from_slice(stream.as_bytes());
        bound.extend_from_slice(file.as_bytes());
        bound.extend_from_slice(&place.to_le_bytes());
        bound.extend_from_slice(&self.header(0));
        bound
    }
}

/// What stands next in a chain's file.
pub(crate) enum Next {
    Frame { counts: Counts, sealed: Vec<u8> },
    /// The file ends here, whole.
    End,
    /// A frame begun and never finished: the core stopped inside the write.
    Torn,
}

/// The next frame of `file`, of which `left` bytes are unread.
pub(crate) fn next(file: &mut impl Read, left: u64) -> std::io::Result<Next> {
    if left == 0 {
        return Ok(Next::End);
    }
    let Some(body) = left.checked_sub(HEADER as u64) else { return Ok(Next::Torn) };
    let mut raw = [0u8; HEADER];
    file.read_exact(&mut raw)?;
    let (counts, sealed) = Counts::stated(&raw);
    if sealed > body {
        return Ok(Next::Torn);
    }
    let Ok(length) = usize::try_from(sealed) else { return Ok(Next::Torn) };
    let mut bytes = vec![0u8; length]; // never past the file: `sealed <= body`
    file.read_exact(&mut bytes)?;
    Ok(Next::Frame { counts, sealed: bytes })
}
