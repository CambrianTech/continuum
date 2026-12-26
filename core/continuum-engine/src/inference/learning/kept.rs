//! A walk kept across a stop (IN-PROCESS-LEARNING.md, "Across a stop: what is kept, and the gates").
//!
//! [`Keeping`] is a walk's last complete frontier in memory the node granted. The engine fills it after a unit and
//! never waits for it; a worker off the Core reads it while it is still. [`KeptWalk`] is that frontier on the drive,
//! in the directory the trainer owns for the lesson's position: written whole under a partial name, synced, and only
//! then given its name, so a file with the name is whole or its digest refuses it.
//!
//! The trainer makes the memory (a claim on the node's ledger, refused when there is no room: the walk then goes on
//! unkept), hands it to the engine in the Learn, and writes it at a stop. The engine touches no drive.

use std::num::{NonZeroU32, NonZeroUsize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use continuum_blocks::{Hold, MappedRegion, Region};
use continuum_persona_engine::residency::Basis;

/// What a kept walk was computed under, part by part. A walk resumes only where every part is the same; the first
/// part that differs is named ([`WrittenOff`]). Never the core's build: a redeploy that changes none of these keeps
/// the walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkBinding {
    /// The engine's source revision (the fork's pinned commit).
    pub fork: Basis,
    /// The served model's weights.
    pub model: Basis,
    /// The backend and device the gradient was computed on.
    pub device: Basis,
    /// The fitted tokens and targets, as rendered within the seat's rows.
    pub lesson: Basis,
    /// The shadow's generation and its committed steps.
    pub shadow: Basis,
    /// What the lesson's stream holds: its tokens under its genes, her in-work shadow and its steps among them.
    pub stream: Basis,
}

/// Why a kept walk was not resumed: the lesson is learned from its first unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrittenOff {
    Fork,
    Model,
    Device,
    Lesson,
    Shadow,
    Stream,
    /// Its tile or its rows are not what this seat is priced at.
    Plan,
    /// Its bytes are not the bytes its header names.
    Block,
    /// Native code refused the block.
    Native,
    /// Every part is the same, and it would have resumed `units` in: this device has no receipt yet that a resumed
    /// walk lands where an uninterrupted one does (gate 10), so the lesson is learned from its first unit.
    Unproven { units: u32 },
}

impl WalkBinding {
    /// The first part of `kept` that is not this binding's, in the order they are declared.
    pub fn differs(&self, kept: &Self) -> Option<WrittenOff> {
        [
            (self.fork, kept.fork, WrittenOff::Fork),
            (self.model, kept.model, WrittenOff::Model),
            (self.device, kept.device, WrittenOff::Device),
            (self.lesson, kept.lesson, WrittenOff::Lesson),
            (self.shadow, kept.shadow, WrittenOff::Shadow),
            (self.stream, kept.stream, WrittenOff::Stream),
        ]
        .into_iter()
        .find_map(|(now, then, part)| (now != then).then_some(part))
    }

    fn parts(&self) -> [Basis; 6] {
        [self.fork, self.model, self.device, self.lesson, self.shadow, self.stream]
    }
}

/// A complete frontier: the plan the walk runs under, how far it is, and the size of its block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frontier {
    pub tile: NonZeroU32,
    pub within: NonZeroU32,
    /// Units the walk had taken when it was kept.
    pub units: u32,
    pub bytes: NonZeroUsize,
    pub under: WalkBinding,
}

/// What became of one fill.
#[derive(Debug)]
pub enum Filled<E> {
    Kept,
    /// A worker is reading it: the frontier it reads stays, and this unit's is not kept.
    Busy,
    /// The block is larger than the memory granted: the frontier held before stays.
    Small { need: NonZeroUsize, held: usize },
    /// The writer failed part-way: nothing is held.
    Failed(E),
}

struct Held {
    /// Declared before its claim: the memory is returned, then its place on the ledger.
    memory: Region,
    _claim: Hold,
    at: Option<Frontier>,
}

/// A walk's last complete frontier, in memory. One lock orders the two parties: the engine only tries it, the
/// worker holds it for its whole read, so the bytes a write reads are never the bytes a unit is filling.
pub struct Keeping {
    held: parking_lot::Mutex<Held>,
    /// The walk ended: nothing of it is written after this.
    over: AtomicBool,
}

/// What a stop wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Written {
    pub frontier: Frontier,
    pub took: Duration,
}

#[derive(Debug, thiserror::Error)]
pub enum KeptRefusal {
    #[error("the kept walk could not be read or written: {0}")]
    Io(#[from] std::io::Error),
    #[error("the file is not a kept walk of this format")]
    Format,
    #[error("the kept walk is shorter than its header says")]
    Short,
    #[error("the kept walk's bytes are not the bytes its header names")]
    Digest,
    #[error("no memory for a walk's frontier: {0}")]
    Memory(#[from] continuum_blocks::RegionRefusal),
}

/// This format's mark. A changed layout is a new mark, and a file with another is refused: never read forward.
const MARK: &[u8] = b"continuum.walk.1";

/// The kept walk's name in its position's directory.
const NAME: &str = "walk.kept";

fn named(dir: &Path) -> PathBuf {
    dir.join(NAME)
}

fn digest(block: &[u8]) -> Basis {
    Basis::of(&[block])
}

impl Keeping {
    /// Keeping in `memory`, which holds `claim` on the node's ledger for as long as this lives.
    pub fn within(memory: Region, claim: Hold) -> Arc<Self> {
        Arc::new(Self { held: parking_lot::Mutex::new(Held { memory, _claim: claim, at: None }), over: AtomicBool::new(false) })
    }

    /// Keeping in `bytes` of host memory the holder of `claim` was granted; the claim goes back once the memory has.
    pub fn granted(bytes: usize, claim: impl std::any::Any + Send + Sync) -> Result<Arc<Self>, KeptRefusal> {
        let memory = Region::host(continuum_blocks::TierKind::Ram, bytes, std::mem::align_of::<f32>())?;
        Ok(Self::within(memory, Hold::of(continuum_blocks::TierKind::Ram, bytes, claim)))
    }

    /// The engine's side, after a unit: `write` fills the first `frontier.bytes` of the memory. Never waits.
    pub fn fill<E>(&self, frontier: Frontier, write: impl FnOnce(&mut [u8]) -> Result<(), E>) -> Filled<E> {
        let Some(mut held) = self.held.try_lock() else { return Filled::Busy };
        let room = held.memory.len();
        let Some(block) = held.memory.as_mut_slice().get_mut(..frontier.bytes.get()) else {
            return Filled::Small { need: frontier.bytes, held: room };
        };
        let wrote = write(block);
        held.at = match wrote {
            Ok(()) => Some(frontier),
            Err(_) => None,
        };
        match wrote {
            Ok(()) => Filled::Kept,
            Err(failed) => Filled::Failed(failed),
        }
    }

    /// The walk ended, however it ended: nothing of it is written from now on.
    pub fn ended(&self) {
        self.over.store(true, Ordering::Release);
    }

    /// A stop's side, on a worker off the Core: the held frontier written into `dir`, whole before it is named.
    /// `None` when nothing is held or the walk ended. Holds the memory still for the whole write.
    pub fn write(&self, dir: &Path) -> Result<Option<Written>, KeptRefusal> {
        let began = Instant::now();
        let held = self.held.lock();
        let Some(frontier) = held.at else { return Ok(None) };
        let block = held.memory.as_slice().get(..frontier.bytes.get()).ok_or(KeptRefusal::Short)?;
        // staged beside its name and synced; named only once whole, and gone with the staging if it is not
        let mut staged = continuum_host::durable::Staging::new_in(dir)?;
        staged.write_all(&header(&frontier, digest(block)))?;
        staged.write_all(block)?;
        // a walk that ended while this wrote is not kept: its lesson committed or was told again from zero
        if self.over.load(Ordering::Acquire) {
            return Ok(None);
        }
        staged.replace(Path::new(NAME))?;
        Ok(Some(Written { frontier, took: began.elapsed() }))
    }
}

fn header(frontier: &Frontier, block: Basis) -> Vec<u8> {
    let mut bytes = Vec::from(MARK);
    bytes.extend(frontier.tile.get().to_le_bytes());
    bytes.extend(frontier.within.get().to_le_bytes());
    bytes.extend(frontier.units.to_le_bytes());
    bytes.extend((frontier.bytes.get() as u64).to_le_bytes());
    for part in frontier.under.parts() {
        bytes.extend(part.to_bytes());
    }
    bytes.extend(block.to_bytes());
    bytes
}

/// The next `N` bytes of `rest`, which then begins after them.
fn take<const N: usize>(rest: &mut &[u8]) -> Result<[u8; N], KeptRefusal> {
    let (head, tail) = rest.split_first_chunk::<N>().ok_or(KeptRefusal::Short)?;
    *rest = tail;
    Ok(*head)
}

fn basis(rest: &mut &[u8]) -> Result<Basis, KeptRefusal> {
    Ok(Basis::from_bytes(take(rest)?))
}

fn count(rest: &mut &[u8]) -> Result<NonZeroU32, KeptRefusal> {
    NonZeroU32::new(u32::from_le_bytes(take(rest)?)).ok_or(KeptRefusal::Format)
}

/// A kept walk on the drive, mapped: its frontier, and its block where native code reads it.
pub struct KeptWalk {
    frontier: Frontier,
    file: MappedRegion,
}

impl KeptWalk {
    /// The walk kept in `dir`, its digest checked; `None` when none is. Reads the whole block once: off the Core.
    pub fn read(dir: &Path) -> Result<Option<Self>, KeptRefusal> {
        let path = named(dir);
        let len = match std::fs::metadata(&path) {
            Ok(file) => usize::try_from(file.len()).map_err(|_| KeptRefusal::Format)?,
            Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(other) => return Err(other.into()),
        };
        let file = MappedRegion::open(&path, len)?;
        let mut rest = file.as_slice().get(..len).ok_or(KeptRefusal::Short)?;
        if rest.split_off(..MARK.len()).ok_or(KeptRefusal::Short)? != MARK {
            return Err(KeptRefusal::Format);
        }
        let (tile, within) = (count(&mut rest)?, count(&mut rest)?);
        let units = u32::from_le_bytes(take(&mut rest)?);
        let bytes = usize::try_from(u64::from_le_bytes(take(&mut rest)?)).ok().and_then(NonZeroUsize::new).ok_or(KeptRefusal::Format)?;
        let under = WalkBinding {
            fork: basis(&mut rest)?,
            model: basis(&mut rest)?,
            device: basis(&mut rest)?,
            lesson: basis(&mut rest)?,
            shadow: basis(&mut rest)?,
            stream: basis(&mut rest)?,
        };
        let named_block = basis(&mut rest)?;
        if rest.len() != bytes.get() {
            return Err(KeptRefusal::Short);
        }
        if digest(rest) != named_block {
            return Err(KeptRefusal::Digest);
        }
        Ok(Some(Self { frontier: Frontier { tile, within, units, bytes, under }, file }))
    }

    pub fn frontier(&self) -> &Frontier {
        &self.frontier
    }

    /// The block native code resumes from: the file's last `frontier.bytes`.
    pub fn block(&self) -> &[u8] {
        let whole = self.file.as_slice();
        let from = whole.len().saturating_sub(self.frontier.bytes.get()); // read() proved the file ends with the block
        whole.get(from..).unwrap_or_default() // unwrap_or: `from` is at most the length, so the range is always in bounds
    }

    /// Delete the walk kept in `dir`, if one is: its position committed, moved, or it was written off.
    pub fn forget(dir: &Path) -> Result<(), KeptRefusal> {
        match std::fs::remove_file(named(dir)) {
            Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => Ok(other?),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_blocks::TierKind;

    /// A writer's refusal, as the tier's is to the driver.
    #[derive(Debug)]
    struct Refused;

    fn keeping(bytes: usize) -> Arc<Keeping> {
        let memory = Region::host(TierKind::Ram, bytes, 4096).expect("test: host memory");
        Keeping::within(memory, Hold::of(TierKind::Ram, bytes, ()))
    }

    fn frontier(bytes: usize, units: u32) -> Frontier {
        let part = |name: &str| Basis::of(&[name.as_bytes()]);
        Frontier {
            tile: NonZeroU32::new(64).expect("test: a tile"),
            within: NonZeroU32::new(4096).expect("test: rows"),
            units,
            bytes: NonZeroUsize::new(bytes).expect("test: a block"),
            under: WalkBinding { fork: part("fork"), model: part("model"), device: part("device"), lesson: part("lesson"), shadow: part("shadow"), stream: part("stream") },
        }
    }

    fn filled(keeping: &Keeping, at: Frontier, with: u8) {
        let kept = keeping.fill(at, |block| {
            block.fill(with);
            Ok::<(), Refused>(())
        });
        assert!(matches!(kept, Filled::Kept), "{kept:?}");
    }

    #[test]
    fn a_stop_writes_the_last_frontier_and_a_start_reads_it_back() {
        // what this catches: a kept walk that reads back with another plan, binding or block than was held
        let dir = tempfile::tempdir().expect("test: a dir");
        let keeping = keeping(8192);
        filled(&keeping, frontier(8192, 3), 7);
        filled(&keeping, frontier(5000, 4), 9); // the frontier moved: the block only shrinks
        let written = keeping.write(dir.path()).expect("test: write").expect("test: held");
        assert_eq!(written.frontier, frontier(5000, 4));
        let read = KeptWalk::read(dir.path()).expect("test: read").expect("test: kept");
        assert_eq!(*read.frontier(), frontier(5000, 4));
        assert_eq!(read.block().len(), 5000);
        assert!(read.block().iter().all(|byte| *byte == 9));
        KeptWalk::forget(dir.path()).expect("test: forget");
        assert!(KeptWalk::read(dir.path()).expect("test: read").is_none(), "a forgotten walk is gone");
    }

    #[test]
    fn a_torn_or_changed_file_is_refused_never_resumed() {
        // what this catches (gate 14): a write cut short, or a block that is not the one its header names, resumed
        let dir = tempfile::tempdir().expect("test: a dir");
        let keeping = keeping(4096);
        filled(&keeping, frontier(4096, 1), 5);
        keeping.write(dir.path()).expect("test: write").expect("test: held");
        let path = named(dir.path());
        let whole = std::fs::read(&path).expect("test: the file");
        std::fs::write(&path, whole.get(..whole.len() - 100).expect("test: longer than 100")).expect("test: cut");
        assert!(matches!(KeptWalk::read(dir.path()), Err(KeptRefusal::Short)));
        let mut changed = whole;
        *changed.last_mut().expect("test: a byte") ^= 1;
        std::fs::write(&path, changed).expect("test: changed");
        assert!(matches!(KeptWalk::read(dir.path()), Err(KeptRefusal::Digest)));
        std::fs::write(&path, b"something else").expect("test: other");
        assert!(matches!(KeptWalk::read(dir.path()), Err(KeptRefusal::Short | KeptRefusal::Format)));
    }

    #[test]
    fn the_engine_never_waits_and_never_fills_what_a_write_reads() {
        // what this catches (gate 13): a unit overwriting the frontier a stop is writing, or the Core waiting on a drive
        let keeping = keeping(4096);
        filled(&keeping, frontier(4096, 1), 5);
        let reading = keeping.held.lock();
        let busy = keeping.fill(frontier(4096, 2), |_| -> Result<(), Refused> { panic!("the block a write reads was handed to a unit") });
        assert!(matches!(busy, Filled::Busy), "{busy:?}");
        assert_eq!(reading.at, Some(frontier(4096, 1)), "the frontier being read stays");
    }

    #[test]
    fn an_ended_walk_is_not_written_and_a_block_past_the_grant_keeps_the_last() {
        // what this catches (gate 13): a walk whose lesson committed written as resumable; a larger block dropping the last
        let dir = tempfile::tempdir().expect("test: a dir");
        let keeping = keeping(4096);
        filled(&keeping, frontier(4096, 1), 5);
        let small = keeping.fill(frontier(8192, 2), |_| Ok::<(), Refused>(()));
        assert!(matches!(small, Filled::Small { held: 4096, .. }), "{small:?}");
        assert_eq!(keeping.held.lock().at, Some(frontier(4096, 1)));
        let failed = keeping.fill(frontier(4096, 3), |_| Err(Refused));
        assert!(matches!(failed, Filled::Failed(Refused)));
        assert_eq!(keeping.held.lock().at, None, "a fill that failed part-way holds nothing");
        filled(&keeping, frontier(4096, 4), 6);
        keeping.ended();
        assert!(keeping.write(dir.path()).expect("test: write").is_none());
        assert!(KeptWalk::read(dir.path()).expect("test: read").is_none());
        assert_eq!(std::fs::read_dir(dir.path()).expect("test: the dir").count(), 0, "nothing staged is left behind");
    }
}
