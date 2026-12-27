//! One mind's files of her turns: begun, appended to, read and let go.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Weak};

use continuum_kernel::system_resources::disk_reporters::ClassWriter;
use continuum_saved_state::{Seal, SealError};
use parking_lot::Mutex;
use uuid::Uuid;

use crate::frame::{next, Counts, Next, HEADER};

/// The name of one turn of hers: what a lesson's row holds. It says where, never what.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Passage {
    pub stream: Uuid,
    pub file: Uuid,
    /// The turn's place in its file.
    pub turn: u64,
    /// Where her reply begins, in her stream's tokens.
    pub reply_from: u64,
    /// One past the last id she wrote.
    pub end: u64,
}

/// Whose the content of a turn's prompt is. What nobody recorded is hers alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Nothing in it is hers alone.
    Open,
    /// It carries what only she may keep.
    HersAlone,
}

/// One turn as it ended.
#[derive(Debug, Clone, Copy)]
pub struct Turn<'a> {
    /// The generation of hers it is.
    pub generation: Uuid,
    /// Where `sent` begins in her stream: all it held as the turn before this one ended.
    pub first: u64,
    pub sent: &'a [i32],
    pub wrote: &'a [i32],
    /// What her stream held as this turn ended.
    pub held: u64,
    pub origin: Origin,
}

/// Why a turn was not kept, or could not be read back.
#[derive(Debug, thiserror::Error)]
pub enum BookError {
    #[error("her book: {0}")]
    Io(#[from] std::io::Error),
    #[error("her seal refused: {0}")]
    Seal(#[from] SealError),
    /// Ids are missing between the chain's end and this turn, or her stream was rewound: the chain ends, and the next one
    /// begins at a whole prompt.
    #[error("a turn beginning at {first} does not follow a chain whose stream held {held}")]
    Unchained { held: u64, first: u64 },
    #[error("a turn's own counts disagree: {0}")]
    Miscounted(&'static str),
    #[error("that turn, or one before it in its chain, had what only she may keep in view: it is not taught without her")]
    HersAlone,
    #[error("the file her turn is named in is gone: let go, or never of this node")]
    Gone,
    #[error("the file her turn is named in does not hold it: {0}")]
    NotThere(&'static str),
}

/// Files something in this process still has use of, whatever the rows say: one map for the process, since a file is one
/// whichever [`Book`] opened it (Codex: a map to a book let one remove what another was reading).
/// Locked for a lookup and never over a file's own work: every mind of the node asks it.
static IN_USE: LazyLock<Mutex<HashMap<Uuid, Use>>> = LazyLock::new(Mutex::default);

enum Use {
    Held(Weak<()>),
    /// Being removed: whoever asks for it now finds it gone, whether or not its name still is there.
    Going,
}

/// Keep `file` from being let go; `None` when it is being removed.
fn hold(file: Uuid) -> Option<Arc<()>> {
    let mut in_use = IN_USE.lock();
    match in_use.get(&file) {
        Some(Use::Going) => return None,
        Some(Use::Held(held)) => {
            if let Some(held) = held.upgrade() {
                return Some(held);
            }
        }
        None => {}
    }
    in_use.retain(|_, used| match used {
        Use::Held(held) => held.strong_count() > 0,
        Use::Going => true,
    });
    let held = Arc::new(());
    in_use.insert(file, Use::Held(Arc::downgrade(&held)));
    Some(held)
}

/// `file` marked as going, when nothing in this process has use of it; it is no longer marked once this is dropped, removed
/// or not, so one that could not be removed is readable again and asked for again.
struct Going(Uuid);

impl Going {
    fn mark(file: Uuid) -> Option<Self> {
        let mut in_use = IN_USE.lock();
        let used = match in_use.get(&file) {
            Some(Use::Held(held)) => held.strong_count() > 0,
            Some(Use::Going) => true, // another book is removing it
            None => false,
        };
        (!used).then(|| {
            in_use.insert(file, Use::Going);
            Self(file)
        })
    }
}

impl Drop for Going {
    fn drop(&mut self) {
        IN_USE.lock().remove(&self.0);
    }
}

/// One mind's record of her turns.
#[derive(Clone)]
pub struct Book {
    files: ClassWriter,
    seal: Arc<dyn Seal>,
}

/// A turn just kept. Its file is not let go while this is held: a row that names it is written first.
#[derive(Debug, Clone)]
pub struct Kept {
    pub passage: Passage,
    /// What only she may keep was in view by this turn: it may not be taught.
    pub alone: bool,
    _hold: Arc<()>,
}

/// One stream's turns since a whole prompt, open to append. A failed append ends it: what the file holds past the last
/// whole frame is nobody's.
pub struct Chain {
    seal: Arc<dyn Seal>,
    stream: Uuid,
    file: Uuid,
    out: File,
    turns: u64,
    held: u64,
    alone: bool,
    hold: Arc<()>,
}

fn name(file: Uuid) -> PathBuf {
    PathBuf::from(format!("{file}.ids"))
}

fn named(file: &Path) -> Option<Uuid> {
    Uuid::parse_str(file.to_str()?.strip_suffix(".ids")?).ok()
}

impl Book {
    /// `mind`'s book in `class`, sealed by `seal`: a mind with no seal on this node has no book here.
    pub fn of(class: &ClassWriter, mind: Uuid, seal: Arc<dyn Seal>) -> Self {
        Self { files: class.owned_by(mind), seal }
    }

    /// Begin a chain of `stream` at a turn whose whole prompt is known.
    pub fn begin(&self, stream: Uuid, turn: Turn<'_>) -> Result<(Chain, Kept), BookError> {
        if turn.first != 0 {
            return Err(BookError::Unchained { held: 0, first: turn.first });
        }
        let file = Uuid::now_v7(); // in the order they were begun: the last of a stream is its newest
        let hold = hold(file).ok_or(BookError::Gone)?;
        let out = self.files.owned_by(stream).append(&name(file))?;
        Chain { seal: Arc::clone(&self.seal), stream, file, out, turns: 0, held: 0, alone: false, hold }.append(turn)
    }

    /// Go on with the newest chain of `stream` after a restart, when it ends with `generation`, the turn the stream itself
    /// ended with, and holds exactly the ids the stream does: read as its first turn begins, since a restored stream can be
    /// cut back until then (Fable). The ids alone do not say it: a turn never written, a private one, can leave the ids the
    /// one before it left, and the chain would go on over it as if it were not there (Codex).
    /// `None` when it does not, or there is none: the next chain begins at a whole prompt.
    pub fn resume(&self, stream: Uuid, generation: Uuid, holds: &[i32]) -> Result<Option<Chain>, BookError> {
        let Some(&file) = self.chains(stream)?.last() else { return Ok(None) };
        let hold = hold(file).ok_or(BookError::Gone)?;
        let laid = self.lay(stream, file, None)?;
        // usize to u64: lossless on every target we build
        if laid.turns == 0 || laid.generation != Some(generation) || laid.held != holds.len() as u64 || laid.ids.get(..holds.len()) != Some(holds) {
            return Ok(None);
        }
        let out = self.files.owned_by(stream).append(&name(file))?;
        out.set_len(laid.whole)?; // a frame begun and never finished goes: nothing names it
        Ok(Some(Chain { seal: Arc::clone(&self.seal), stream, file, out, turns: laid.turns, held: laid.held, alone: laid.alone, hold }))
    }

    /// Every id of the turn `passage` names, from the start of her prompt to the last she wrote. Refused when anything only
    /// she may keep was in view by then.
    pub fn read(&self, passage: &Passage) -> Result<Arc<[i32]>, BookError> {
        let _hold = hold(passage.file).ok_or(BookError::Gone)?; // held while it is read, so no other book lets it go under this one
        let laid = self.lay(passage.stream, passage.file, Some(passage.turn))?;
        if laid.turns != passage.turn.saturating_add(1) {
            return Err(BookError::NotThere("it ends before that turn"));
        }
        if laid.reply_from != passage.reply_from || laid.ids.len() as u64 != passage.end {
            return Err(BookError::NotThere("that turn has other bounds"));
        }
        if laid.alone {
            return Err(BookError::HersAlone);
        }
        Ok(laid.ids.into())
    }

    /// Let go of every file no lesson names: `named` is every file a row holds a passage of. The newest of each stream
    /// stays, since her next turn may follow it, and so does one a [`Kept`] or an open [`Chain`] still holds. How many went.
    pub fn let_go(&self, named: &HashSet<Uuid>) -> Result<usize, BookError> {
        self.let_go_by(named, |path| std::fs::remove_file(path))
    }

    fn let_go_by(&self, named: &HashSet<Uuid>, remove: impl Fn(&Path) -> std::io::Result<()>) -> Result<usize, BookError> {
        let mut gone = 0;
        for stream in self.files.owners()? {
            let chains = self.chains(stream)?;
            let Some((_newest, older)) = chains.split_last() else { continue };
            for file in older.iter().filter(|file| !named.contains(file)) {
                let Some(_going) = Going::mark(*file) else { continue };
                remove(&self.files.owned_by(stream).path(&name(*file))?)?;
                gone += 1;
            }
        }
        Ok(gone)
    }

    /// `stream`'s files, oldest first.
    fn chains(&self, stream: Uuid) -> Result<Vec<Uuid>, BookError> {
        let mut chains: Vec<Uuid> = self.files.owned_by(stream).files()?.iter().filter_map(|file| named(file)).collect();
        chains.sort_unstable();
        Ok(chains)
    }

    /// `file`'s ids laid as her stream held them, up to its turn `last` or all of them.
    fn lay(&self, stream: Uuid, file: Uuid, last: Option<u64>) -> Result<Laid, BookError> {
        let path = self.files.owned_by(stream).path(&name(file))?;
        let mut from = match File::open(path) {
            Ok(from) => from,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(BookError::Gone),
            Err(error) => return Err(error.into()),
        };
        let size = from.metadata()?.len();
        let mut laid = Laid { ids: Vec::new(), turns: 0, reply_from: 0, held: 0, alone: false, whole: 0, generation: None };
        while last.is_none_or(|last| laid.turns <= last) {
            let Next::Frame { counts, sealed } = next(&mut from, size - laid.whole)? else { break };
            let (reply_from, end) = counts.spans().ok_or(BookError::Miscounted("a frame's counts are no positions"))?;
            if counts.first != laid.held {
                return Err(BookError::Unchained { held: laid.held, first: counts.first });
            }
            let plain = self.seal.open(&counts.binding(stream, file, laid.turns), &sealed)?;
            let past = |_| BookError::Miscounted("past this machine's sizes");
            let (first, end) = (usize::try_from(counts.first).map_err(past)?, usize::try_from(end).map_err(past)?);
            if (end - first).checked_mul(4) != Some(plain.len()) {
                return Err(BookError::Miscounted("a frame holds other than its counts"));
            }
            // what the turn before wrote past what her stream decoded is not in her stream: this turn's ids begin there
            laid.ids.truncate(first);
            laid.ids.resize(end, 0);
            bytemuck::cast_slice_mut(&mut laid.ids[first..]).copy_from_slice(&plain);
            laid.whole += (HEADER + sealed.len()) as u64;
            (laid.turns, laid.reply_from, laid.held) = (laid.turns + 1, reply_from, counts.held);
            laid.alone |= counts.alone;
            laid.generation = Some(counts.generation);
        }
        Ok(laid)
    }
}

/// A chain's ids as its frames lay them.
struct Laid {
    ids: Vec<i32>,
    turns: u64,
    /// The last turn's.
    reply_from: u64,
    held: u64,
    /// Whether any turn laid had what only she may keep in view.
    alone: bool,
    /// The bytes of its whole frames.
    whole: u64,
    /// The last turn's.
    generation: Option<Uuid>,
}

impl Chain {
    /// Keep a turn that follows the last. It is on disk when this returns.
    pub fn append(mut self, turn: Turn<'_>) -> Result<(Self, Kept), BookError> {
        if turn.first != self.held {
            return Err(BookError::Unchained { held: self.held, first: turn.first });
        }
        let alone = self.alone || turn.origin == Origin::HersAlone;
        let counts = Counts { generation: turn.generation, first: turn.first, sent: turn.sent.len() as u64, wrote: turn.wrote.len() as u64, held: turn.held, alone };
        let (reply_from, end) = counts.spans().ok_or(BookError::Miscounted("her stream did not hold her prompt, or held more than she wrote"))?;
        let mut plain = Vec::with_capacity((turn.sent.len() + turn.wrote.len()) * 4);
        plain.extend_from_slice(bytemuck::cast_slice(turn.sent));
        plain.extend_from_slice(bytemuck::cast_slice(turn.wrote));
        let sealed = self.seal.seal(&counts.binding(self.stream, self.file, self.turns), &plain)?;
        let mut frame = Vec::with_capacity(HEADER + sealed.len());
        frame.extend_from_slice(&counts.header(sealed.len()));
        frame.extend_from_slice(&sealed);
        self.out.write_all(&frame)?;
        self.out.sync_data()?;
        let passage = Passage { stream: self.stream, file: self.file, turn: self.turns, reply_from, end };
        (self.turns, self.held, self.alone) = (self.turns + 1, turn.held, alone);
        let hold = Arc::clone(&self.hold);
        Ok((self, Kept { passage, alone, _hold: hold }))
    }

    /// What her stream held as the last turn ended: where the next begins.
    pub fn held(&self) -> u64 {
        self.held
    }
}

#[cfg(test)]
pub(crate) mod tests;
