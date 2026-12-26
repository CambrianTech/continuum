//! [`Learns`]: the bound mind learning a reply in place, on the stream she is bound to
//! (IN-PROCESS-LEARNING.md, L2). Like [`Execute`], the caller hands over the reply and never the
//! backend or a sequence id, so a reply cannot train or restore another mind's state.
//!
//! A reply runs in chunks. Between chunks the tier asks the caller whether to go on; a caller with a
//! turn waiting says no, and the reply drains: no further gradient runs, her served tail is restored,
//! and the steps already committed stay. So a turn waits at most one chunk, never a whole reply.

use std::num::NonZeroU32;

use super::{Execute, TierRefusal};
use crate::persona::MindId;

/// A lesson's geometry as a seat is measured for it: the reply rows it trains, and the whole lesson
/// (her context and the reply) its attention reads. A seat sized for one holds a lesson no longer
/// on either; the workspace grows with both (attention priced at the 262,144-token served window
/// quoted 78 to 105 GB for lessons on the M5's 35B, 2026-11-26).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LessonRows {
    reply: NonZeroU32,
    whole: NonZeroU32,
}

impl LessonRows {
    /// A lesson of `whole` rows whose last `reply` are trained; none when the reply is longer than
    /// the lesson holding it.
    pub fn new(reply: NonZeroU32, whole: NonZeroU32) -> Option<Self> {
        (reply <= whole).then_some(Self { reply, whole })
    }

    /// The rows it trains.
    pub fn reply(self) -> NonZeroU32 {
        self.reply
    }

    /// The rows its attention reads: her context and the reply.
    pub fn whole(self) -> NonZeroU32 {
        self.whole
    }

    /// Whether a seat sized for `self` holds `lesson`.
    pub fn holds(self, lesson: Self) -> bool {
        lesson.reply <= self.reply && lesson.whole <= self.whole
    }
}

/// What learning a reply in tiles of `tile` rows would hold. The bytes are true of that tile only, so it travels with
/// them: read as the whole reply's, a price for one 512-row step paid for a 4,179-row tile whose graph then asked
/// 82.4 GB (the M5's 35B, 2026-12-25 16:31Z).
#[derive(Debug, Clone, PartialEq)]
pub struct Price<Row> {
    pub tile: NonZeroU32,
    pub optimizer: Vec<Row>,
    pub workspace: Vec<Row>,
}

/// How a reply began (IN-PROCESS-LEARNING.md, "Across a stop: what is kept, and the gates").
#[derive(Debug, Clone, PartialEq)]
pub enum Begun {
    /// From its first unit.
    Fresh,
    /// Continuing a walk a stop kept: its forward is replayed to the kept frontier and its reverse goes on from there.
    Resumed,
    /// The tier refused its tiles: its units only restore her served tail, and nothing is learned.
    Untiled(TierRefusal),
    /// It named a kept walk the tier refused (another reply, tile plan, horizon or model): the walk is written off and
    /// the reply learns from its first unit.
    WrittenOff(TierRefusal),
}

/// A tier whose bound mind can learn a reply into a shadow.
pub trait Learns: Execute {
    /// The shadow a reply learns into, and how.
    type Shadow;
    /// What pays for a shadow's optimizer while the tier retains it.
    type Lease;
    /// One reply, naming the mind it is hers: what she holds before it, its tokens, their labels and
    /// the tail to restore.
    type Reply;
    /// The memory owner's admission for one reply's workspace.
    type Admission;
    /// How a reply ended.
    type Learned;

    /// One row of memory the backend measured.
    type Row;
    /// What a demote of a shadow's optimizer did.
    type Demoted;

    /// Attach `shadow` alone, at full scale: native code measures and trains only an attached shadow.
    /// Until [`Self::detach`] confirms it off, the shadow must not be dropped.
    fn attach(&mut self, mind: MindId, shadow: &Self::Shadow) -> Result<(), TierRefusal>;

    /// Take every adapter off the context; her next decode applies her own genes. Until this
    /// succeeds, an attached shadow is still referenced by the context.
    fn detach(&mut self, mind: MindId) -> Result<(), TierRefusal>;

    /// What an attached `shadow` would hold learning a lesson of up to `rows` in tiles of at most `tile` rows,
    /// allocating nothing. Asked for a tile wider than the tier steps at once, it prices the widest it does.
    fn measure(&mut self, mind: MindId, shadow: &Self::Shadow, rows: LessonRows, tile: NonZeroU32) -> Result<Price<Self::Row>, TierRefusal>;

    /// Save `shadow` as a generation in `into` (its weights and its optimizer state, bound to
    /// `binding`): the optimizer steps it holds.
    fn save(&mut self, mind: MindId, shadow: &Self::Shadow, into: &std::path::Path, binding: &str) -> Result<u64, TierRefusal>;

    /// The optimizer steps `shadow` has committed on this tier, the steps her labelled rows took as she served included.
    fn committed(&mut self, mind: MindId, shadow: &Self::Shadow) -> Result<u64, TierRefusal>;

    /// Retain `shadow` with the lease that pays for its optimizer. One already retained hands the
    /// new lease back.
    fn retain(&mut self, shadow: &Self::Shadow, lease: Self::Lease) -> Result<(), Self::Lease>;

    /// Page a retained `shadow`'s optimizer out between lessons, the engine settled first; it stays retained, and its
    /// next lesson faults the pages back.
    fn demote(&mut self, mind: MindId, shadow: &Self::Shadow) -> Result<Self::Demoted, TierRefusal>;

    /// Release `shadow` once native code frees its optimizer: its lease comes back to drop. Refused
    /// (and still retained) while native code holds it.
    fn release(&mut self, mind: MindId, shadow: &Self::Shadow) -> Result<Self::Lease, TierRefusal>;

    /// Begin learning `reply` into `shadow` as the mind it names: the reply is open on this tier until a
    /// [`Self::learn_unit`] finishes it. Refused before any native state changed, with the admission handed back,
    /// when she is not bound here, a reply is already open, or the reply cannot begin.
    /// `resume`: the block a walk of this same reply at this same tile was kept in ([`Self::learn_keep`]); the reply
    /// continues it, or says why not ([`Begun::WrittenOff`]) and learns from its first unit.
    fn learn_begin(&mut self, shadow: &Self::Shadow, reply: &Self::Reply, admission: Self::Admission, resume: Option<&[u8]>) -> Result<Begun, (TierRefusal, Self::Admission)>;

    /// One unit of `mind`'s open reply, she bound here: a tile's forward, a tile's reverse, or the restoration of
    /// her served tail. [`Unit::More`] leaves it open: until the next unit the tier serves every other mind, and she
    /// may be moved out and bound back (IN-PROCESS-LEARNING.md, "The objects": a unit is what the Core is held for).
    /// Refused, the reply still open, when none is hers or she is not bound.
    fn learn_unit(&mut self, mind: MindId) -> Result<Unit<Self::Learned>, TierRefusal>;

    /// End the open reply now, wherever its mind is: bound, no further gradient is admitted and her served tail is
    /// restored, what committed staying committed; saved out, it ends there with nothing applied and nothing
    /// restored. Either way the context learns its next reply. `None` when no reply is open.
    fn learn_cancel(&mut self) -> Option<Self::Learned>;

    /// The bytes that keep the open reply where it is now: what its reverse has trained that ending it would lose.
    /// `None` when no reply is open, its reverse has trained nothing, or a walk it was resumed from is still the whole
    /// of it.
    fn learn_keepable(&mut self) -> Option<std::num::NonZeroUsize>;

    /// Keep it into `block`, the caller's memory of exactly [`Self::learn_keepable`] bytes; `None` when no reply is
    /// open. The reply stays open and unchanged, and a reply begun again on the same rows with `block` as its
    /// `resume` continues it.
    fn learn_keep(&mut self, block: &mut [u8]) -> Option<Result<(), TierRefusal>>;

    /// The mind whose reply is open here, if one is.
    fn learning(&self) -> Option<MindId>;
}

/// What one unit of an open reply did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit<Learned> {
    /// The reply stays open: the rows this unit decoded (a forward, a replay) and trained (a reverse).
    More { decoded: u32, trained: u32 },
    /// The reply ended, and how.
    Finished(Learned),
}
