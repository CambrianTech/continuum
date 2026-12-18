use super::super::ContinuationLost;
use super::{preserve, reuse, Basis, Footprint, Held};
use crate::ai::RequestId;

mod rungs;

/// The revision of her token history: advanced by every change to the tokens her blocks hold, so two histories of one
/// length but different tokens are never mistaken for each other (Codex: a back buffer swaps only onto the exact
/// history it was built for).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Revision(pub(super) u64);

/// The tokens her blocks hold, and her checkpoint at her last view's end while what she holds still
/// runs through it.
#[derive(Default)]
pub(super) struct History {
    /// The tokens her blocks hold: written only through `append`, `push` and `cut`, so `revision` sees every change.
    held: Vec<i32>,
    revision: Revision,
    /// View end, the view end before it, latest learned prefix, and earliest still-valid learned prefix. The previous
    /// view end bounds what a rewrite before her newest view end costs to one act: with only the newest, Atlas's
    /// 991-token rewrite rewound him to his 11,246-token head and he re-prefilled 168k tokens (the M5, 2026-11-30
    /// 03:15:35Z, `persona.engine.diverged`).
    /// Then her settled front's end, which a collapse or turnover rewinds her to.
    kept: [Option<KeptCheckpoint>; 5],
    /// Her checkpoints below those, thinned to a ladder (`rungs`): a view end that ages out of `kept` joins it, as
    /// does a rung taken during a long prefill.
    rungs: rungs::Rungs,
    /// Her last answered generation, while nothing below its end has changed: the one mark an act that follows it
    /// appends at, here beside her tokens and preserved with them, so a restart follows like a swap.
    answered: Option<Answered>,
}

/// The generation she was last answered with (its request id) and where it ended in her tokens. Her tokens only
/// append and cut, so the mark stands until a cut below its end; an unanswered turn's prompt appended past it and cut
/// back leaves it standing.
struct Answered {
    request: RequestId,
    end: usize,
}

/// The place each of her kept checkpoints is handed over as, in `kept`'s order.
const KEPT_SLOTS: [preserve::CheckpointSlot; 5] = [
    preserve::CheckpointSlot::View,
    preserve::CheckpointSlot::PreviousView,
    preserve::CheckpointSlot::Learned,
    preserve::CheckpointSlot::EarliestLearned,
    preserve::CheckpointSlot::Settled,
];

/// One of her checkpoint bodies: rows she holds in memory, or a rung cooled to disk (card ef91d28c — parked minds'
/// 85 whole copies were 5.6 GB of anonymous swap on the M5). A cold body owns exactly one file: written once at
/// cooling under a generation no stop reuses, read back once at warming, and removed by its own Drop when the entry
/// leaves the ladder (cut, thinning, replacement) — every drop path reclaims it, so nothing outlives its rung.
pub(super) enum CheckpointBody {
    Warm(llama::PersonaCheckpoint),
    Cold(ColdRung),
}

impl CheckpointBody {
    /// Her rows in memory now: `None` for a cooled body until the driver warms it (rung cooling).
    pub(super) fn warm(&self) -> Option<&llama::PersonaCheckpoint> {
        match self {
            Self::Warm(blocks) => Some(blocks),
            Self::Cold(_) => None,
        }
    }

    /// The cooled body's file and generation, for the driver to read back.
    pub(super) fn cold(&self) -> Option<&ColdRung> {
        match self {
            Self::Warm(_) => None,
            Self::Cold(cold) => Some(cold),
        }
    }

    /// This body as a reusable buffer: a cooled one has none, and the caller allocates (its bytes lie in its file).
    pub(super) fn into_warm_or_none(self) -> Option<llama::PersonaCheckpoint> {
        match self {
            Self::Warm(blocks) => Some(blocks),
            Self::Cold(_) => None,
        }
    }
}

/// A cooled rung's file: its name and the generation stamped inside it, passed back verbatim at warming. The stop's
/// publish sweep reclaims files no manifest names (preserve.rs lists `.ckpr` among ours), so every rung that leaves
/// the ladder — cut, thinned, replaced, or taken out and never put back — goes with the next stop, through the channel
/// that already carries cleanup it could not do: named, never fatal. A crash between cooling and the sweep leaves one
/// orphan per rung in the tracked persona-blocks dir: never read by anyone (a restart restores from stop-time files),
/// disk-reported.
#[derive(Debug)]
pub(super) struct ColdRung {
    pub(super) file: std::path::PathBuf,
    pub(super) generation: u64,
}

/// Her checkpoint and what makes it valid: she held exactly `held[..end]` under `basis` when it was
/// taken, and nothing she holds below `end` has changed since (a cut below it drops it).
struct KeptCheckpoint {
    body: CheckpointBody,
    end: usize,
    basis: Basis,
}

/// Her checkpoint holds her recurrent rows in host memory while warm; a cooled rung holds none of it — its bytes lie
/// in her file, weighed by the disk reporter where they are (card ef91d28c).
impl Footprint for KeptCheckpoint {
    fn held(&self) -> Held {
        match &self.body {
            CheckpointBody::Warm(blocks) => Held::host(blocks.bytes() as u64),
            CheckpointBody::Cold(_) => Held::NOTHING,
        }
    }
}

/// Her token history and her checkpoint. Her blocks in the context are reported by the tier that
/// binds them; [`Bound`] is that child's view.
impl Footprint for History {
    fn held(&self) -> Held {
        self.kept
            .iter()
            .flatten()
            .chain(self.rungs.iter())
            .fold(self.held.held(), |bytes, kept| bytes + kept.held())
    }
}

impl History {
    /// The tokens her blocks hold.
    pub(super) fn tokens(&self) -> &[i32] {
        &self.held
    }

    /// Every checkpoint she keeps: her view ends, learned prefixes and ladder.
    fn checkpoints(&self) -> impl Iterator<Item = &KeptCheckpoint> {
        self.kept.iter().flatten().chain(self.rungs.iter())
    }

    /// Her history's revision now.
    pub(super) fn revision(&self) -> Revision {
        self.revision
    }

    /// Her blocks took `tokens` past what she held.
    pub(super) fn append(&mut self, tokens: &[i32]) {
        if !tokens.is_empty() {
            self.held.extend_from_slice(tokens);
            self.revision.0 += 1;
        }
    }

    /// Her blocks took one more token.
    pub(super) fn push(&mut self, token: i32) {
        self.held.push(token);
        self.revision.0 += 1;
    }

    /// Keep only her first `len` tokens; a cut below her checkpoint's end drops the checkpoint.
    pub(super) fn cut(&mut self, len: usize) {
        if len < self.held.len() {
            self.revision.0 += 1;
        }
        self.held.truncate(len);
        if self.answered.as_ref().is_some_and(|mark| mark.end > len) {
            self.answered = None;
        }
        for slot in &mut self.kept {
            if slot.as_ref().is_some_and(|kept| kept.end > len) {
                *slot = None;
            }
        }
        self.rungs.cut(len);
    }

    /// Her turn for `request` was answered: her blocks end with it now.
    pub(super) fn answered(&mut self, request: RequestId) {
        self.answered = Some(Answered { request, end: self.held.len() });
    }

    /// Her last answered generation and where it ends, while it stands.
    pub(super) fn mark(&self) -> Option<(RequestId, usize)> {
        self.answered.as_ref().map(|mark| (mark.request, mark.end))
    }

    /// Her history back from a restart with the mark her stop handed over. A mark past the tokens she came back with
    /// names tokens she does not hold: refused, so her next act is sent whole.
    pub(super) fn ending_with(&mut self, mark: Option<(RequestId, u64)>) -> Result<(), MarkPastHeld> {
        self.answered = match mark {
            None => None,
            // bounded by what she holds, her end is a position in her tokens
            Some((request, end)) => match self.held.get(..end as usize).filter(|_| end <= self.held.len() as u64) {
                Some(through) => Some(Answered { request, end: through.len() }),
                None => return Err(MarkPastHeld { end, held: self.held.len() }),
            },
        };
        Ok(())
    }

    /// Where an act following `generation` appends: her mark's end, while it stands.
    pub(super) fn follows(&self, generation: RequestId) -> Result<usize, ContinuationLost> {
        match self.answered.as_ref().map(|mark| (mark.request, mark.end)) {
            Some((held, end)) if held == generation => Ok(end),
            Some((held, _)) => Err(ContinuationLost::OtherGeneration { held, asked: generation }),
            None => Err(ContinuationLost::NothingHeld),
        }
    }

    /// Where `prompt` under `basis` would start for her, whose blocks were computed under `under`
    /// (`reuse::choose`), deciding nothing and moving nothing: the bind uses it to resume her, the
    /// frame to size her turn's prefill.
    pub(super) fn reuse(&self, under: &Basis, prompt: &[i32], basis: &Basis) -> reuse::Decision {
        let kept = self.checkpoints().map(|kept| reuse::Kept {
            end: kept.end,
            basis: &kept.basis,
        });
        reuse::choose(
            reuse::History {
                basis: under,
                tokens: &self.held,
            },
            kept,
            reuse::History {
                basis,
                tokens: prompt,
            },
        )
    }
}

#[derive(Clone, Copy)]
pub(super) enum Boundary {
    View,
    /// Her settled front's end (`Seams::settled`): what a collapse or turnover keeps.
    Settled,
    Learned,
}

/// What a checkpoint is kept as: at a boundary of her turn, or as a rung on her ladder.
#[derive(Clone, Copy)]
pub(super) enum Keep {
    At(Boundary),
    Rung,
}

pub(super) struct Boundaries {
    pub(super) view: Option<usize>,
    pub(super) settled: Option<usize>,
    pub(super) learned: Option<usize>,
}
impl Boundaries {
    fn entries(&self) -> impl Iterator<Item = (Boundary, usize)> {
        [
            (Boundary::View, self.view),
            (Boundary::Settled, self.settled),
            (Boundary::Learned, self.learned),
        ]
        .into_iter()
        .filter_map(|(kind, end)| Some((kind, end?)))
    }
    pub(super) fn next_end(&self, pos: usize, prompt_end: usize) -> usize {
        // the nearest of her kept ends past `pos`, and the prompt's end, which ends the final frame
        self.entries().map(|(_, end)| end).filter(|end| *end > pos).fold(prompt_end, usize::min)
    }
    pub(super) fn at(&self, end: usize) -> Option<Boundary> {
        self.entries()
            .find_map(|(kind, pos)| (pos == end).then_some(kind))
    }
}
impl From<Vec<i32>> for History {
    fn from(held: Vec<i32>) -> Self {
        Self {
            held,
            ..Self::default()
        }
    }
}

impl History {
    /// Every checkpoint she keeps as a stop hands them over, each with its place, when it was taken under `under`, the
    /// genes her blocks were computed under (the only genes her resumed blocks carry): her kept boundaries and her ladder.
    pub(super) fn leaving_checkpoints(&self, under: &Basis) -> Vec<preserve::LeavingCheckpoint<'_>> {
        self.kept
            .iter()
            .zip(KEPT_SLOTS)
            .filter_map(|(kept, slot)| Some((kept.as_ref()?, slot)))
            .chain(self.rungs.iter().map(|kept| (kept, preserve::CheckpointSlot::Rung)))
            .filter(|(kept, _)| &kept.basis == under)
            // A cooled rung the stop's warm-all could not read back leaves with neither her blocks nor a handover:
            // one lost rewind depth after the restart, probed by the caller that warmed it (never silent).
            .filter_map(|(kept, slot)| Some(preserve::LeavingCheckpoint { blocks: kept.body.warm()?, end: kept.end, slot }))
            .collect() // cold: a mind handed over to disk at a stop or fault, never per step
    }

    /// Her history back from a restart with every checkpoint that came back with her blocks, each to its place, under
    /// `basis`, the genes they resume under. Her ladder is thinned for her end as when each rung was taken.
    pub(super) fn with_checkpoints(mut self, restored: impl IntoIterator<Item = preserve::RestoredCheckpoint>, basis: &Basis) -> Self {
        let held = self.held.len();
        for checkpoint in restored {
            let kept = KeptCheckpoint { body: CheckpointBody::Warm(checkpoint.blocks), end: checkpoint.end, basis: basis.clone() }; // cold: a restore from disk at engine start
            match KEPT_SLOTS.iter().position(|slot| *slot == checkpoint.slot) {
                Some(at) => self.kept[at] = Some(kept),
                None => self.rungs.put(kept, held),
            }
        }
        self
    }

    /// Her deepest checkpoint at or below `end`, the furthest she can be rewound without passing it.
    pub(super) fn deepest_at_or_below(&self, end: usize) -> Option<usize> {
        self.checkpoints().map(|kept| kept.end).filter(|&at| at <= end).max()
    }
    /// Whether she keeps a checkpoint at `end`, any kind.
    pub(super) fn keeps_at(&self, end: usize) -> bool {
        self.checkpoints().any(|kept| kept.end == end)
    }
    /// Her view end now, when she keeps one.
    pub(super) fn view_end(&self) -> Option<usize> {
        let [view, ..] = &self.kept;
        view.as_ref().map(|kept| kept.end)
    }

    /// A turn whose view ended at `end` ended without an answer: its tail never joined her view (cognition keeps a tail
    /// only for an answered prompt, `verdict/contribute.rs` `view_served`), so its view end is not hers. Her previous
    /// view end, her last answered act's, is her view end again; any other view end is left as it is.
    pub(super) fn withdraw_view(&mut self, end: usize) {
        let [view, previous, ..] = &mut self.kept;
        if view.as_ref().is_some_and(|kept| kept.end == end) {
            *view = previous.take();
        }
    }
    pub(super) fn take_at(&mut self, end: usize) -> Option<Snapshot> {
        let fixed = self
            .kept
            .iter_mut()
            .enumerate()
            .find(|(_, entry)| entry.as_ref().is_some_and(|s| s.end == end));
        match fixed {
            Some((slot, entry)) => Some(Snapshot { place: Place::Kept(slot), checkpoint: entry.take()? }),
            None => Some(Snapshot { place: Place::Rung, checkpoint: self.rungs.take_at(end)? }),
        }
    }
    pub(super) fn put_back(&mut self, snapshot: Snapshot) {
        match snapshot.place {
            Place::Kept(slot) => self.kept[slot] = Some(snapshot.checkpoint),
            Place::Rung => self.rungs.restore(snapshot.checkpoint),
        }
    }

    /// Whether a rung is due at her end `end` once this turn has prefilled `since` past its last checkpoint
    /// (`rungs::Rungs::due`): never where she already keeps one, nor once this turn's rung was `refused`.
    pub(super) fn rung_due(&self, end: usize, since: std::time::Duration, refused: bool) -> bool {
        self.checkpoints().all(|kept| kept.end != end) && self.rungs.due(since, refused)
    }

    /// Keep a rung taken at `end` under `basis`; what thinning drops is freed.
    pub(super) fn save_rung(&mut self, blocks: llama::PersonaCheckpoint, end: usize, basis: &Basis) {
        self.rungs.put(KeptCheckpoint { body: CheckpointBody::Warm(blocks), end, basis: basis.clone() }, end);
    }

    /// Keep a rung whose bytes are already on disk (card ef91d28c): her ladder holds the file's name and generation,
    /// not ~63 MiB of anonymous memory per rung — what parked minds' whole copies cost on the M5 (5.6 GB swapped).
    pub(super) fn save_cold_rung(&mut self, cold: ColdRung, end: usize, basis: &Basis) {
        self.rungs.put(KeptCheckpoint { body: CheckpointBody::Cold(cold), end, basis: basis.clone() }, end); // cold: a rung is kept at prefill boundaries, not per step
    }

    /// Every cooled rung's file and generation — what the stop path warms back into memory before her handover.
    pub(super) fn cold_rung_files(&self) -> Vec<(usize, std::path::PathBuf, u64)> {
        self.rungs
            .iter()
            .filter_map(|kept| kept.body.cold().map(|cold| (kept.end, cold.file.clone(), cold.generation))) // cold: stop-time enumeration only
            .collect() // cold: the stop's warm-all list is built once per parked mind
    }

    /// Put warmed bytes back into the cooled rung at `end` (the stop path's warm-all): its file goes with its body.
    pub(super) fn materialize_rung(&mut self, end: usize, blocks: llama::PersonaCheckpoint) -> bool {
        let Some(kept) = self.rungs.iter_mut().find(|kept| kept.end == end) else { return false };
        kept.body = CheckpointBody::Warm(blocks); // the cold body's Drop removes its file as it goes
        true
    }

    /// What a take of her checkpoint cost, any kind: what her rungs are spaced by.
    pub(super) fn took_checkpoint(&mut self, took: std::time::Duration) {
        self.rungs.took(took);
    }
    fn slot(&mut self, kind: Boundary) -> &mut Option<KeptCheckpoint> {
        let [view, _, learned, _, settled] = &mut self.kept;
        match kind {
            Boundary::View => view,
            Boundary::Settled => settled,
            Boundary::Learned => learned,
        }
    }
    /// The buffer her next `kind` checkpoint at `end` is taken into. A view end past her current one keeps the current
    /// one as her previous view end and moves the one before it onto her ladder; a learned prefix past the latest
    /// keeps the latest as the earliest while it is the earlier of the two.
    pub(super) fn capture_buffer(
        &mut self,
        kind: Boundary,
        end: usize,
    ) -> Option<llama::PersonaCheckpoint> {
        match kind {
            Boundary::View => {
                let [view, previous, ..] = &mut self.kept;
                if view.as_ref().is_some_and(|current| current.end < end) {
                    std::mem::swap(view, previous);
                    if let Some(aged) = view.take() {
                        self.rungs.put(aged, end);
                    }
                }
            }
            // a settled front that moved leaves its checkpoint on her ladder, never dropped
            Boundary::Settled => {
                let [.., settled] = &mut self.kept;
                if settled.as_ref().is_some_and(|current| current.end != end) {
                    if let Some(moved) = settled.take() {
                        self.rungs.put(moved, end);
                    }
                }
            }
            Boundary::Learned => {
                let [_, _, latest, earliest, _] = &mut self.kept;
                if latest.as_ref().is_some_and(|prior| {
                    prior.end < end && earliest.as_ref().is_none_or(|s| prior.end < s.end)
                }) {
                    std::mem::swap(latest, earliest);
                }
            }
        }
        self.slot(kind)
            .take()
            .and_then(|s| s.body.into_warm_or_none())
            .or_else(llama::PersonaCheckpoint::new)
    }
    pub(super) fn save(
        &mut self,
        kind: Boundary,
        blocks: llama::PersonaCheckpoint,
        end: usize,
        basis: &Basis,
    ) {
        *self.slot(kind) = Some(KeptCheckpoint {
            body: CheckpointBody::Warm(blocks),
            end,
            basis: basis.clone(),
        });
    }
}
pub(super) struct Snapshot {
    place: Place,
    checkpoint: KeptCheckpoint,
}

/// Where a snapshot's checkpoint goes back to.
enum Place {
    Kept(usize),
    Rung,
}
impl Snapshot {
    /// Her checkpoint's rows in memory now. A cooled rung answers `None` until the driver warms it and calls
    /// [`Snapshot::materialize`] — the engine rewinds from these bytes, so a cold body is never handed to it as one.
    pub(super) fn blocks(&self) -> Option<&llama::PersonaCheckpoint> {
        self.checkpoint.body.warm()
    }

    /// Whether this snapshot's checkpoint lies cooled in its file: the driver warms it before rewinding and cools
    /// it again after, so her ladder holds the bytes once (card ef91d28c).
    pub(super) fn is_cold(&self) -> bool {
        self.checkpoint.body.cold().is_some()
    }

    /// A cooled body's file and stamped generation, for the driver to read back.
    pub(super) fn cold_file(&self) -> Option<(&std::path::Path, u64)> {
        self.checkpoint.body.cold().map(|cold| (cold.file.as_path(), cold.generation))
    }

    /// Put warmed bytes into this snapshot: the cooled body's Drop removes its file as it goes — read once.
    pub(super) fn materialize(&mut self, blocks: llama::PersonaCheckpoint) {
        self.checkpoint.body = CheckpointBody::Warm(blocks);
    }

    /// Cool this snapshot's checkpoint again after a rewind used it (card ef91d28c): the ladder holds the file.
    pub(super) fn make_cold(&mut self, cold: ColdRung) {
        self.checkpoint.body = CheckpointBody::Cold(cold);
    }
}

/// A preserved mark ending past the tokens she was preserved with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("her preserved mark ends at {end} but she came back holding {held} tokens")]
pub(super) struct MarkPastHeld {
    pub end: u64,
    pub held: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (Codex on ed01c69eec): a history rewritten to the same length read as unchanged, so a back
    // buffer built for the old tokens would be swapped onto the new ones. Every write advances the revision; a cut and
    // re-append to the same length is a new revision, and a cut that removes nothing is not a change.
    #[test]
    fn every_change_to_her_tokens_advances_her_revision_even_at_the_same_length() {
        let mut history = History::from(vec![1, 2, 3]);
        let start = history.revision();
        history.append(&[4, 5]);
        history.push(6);
        let grown = history.revision();
        assert!(grown > start);
        history.cut(6);
        assert_eq!(history.revision(), grown, "a cut that removes nothing changes nothing");
        history.cut(4);
        history.append(&[9, 9]);
        assert_eq!(history.tokens(), &[1, 2, 3, 4, 9, 9]);
        assert_eq!(history.tokens().len(), 6, "the same length as before");
        assert!(history.revision() > grown, "but a different history: a new revision");
        history.append(&[]);
        let unchanged = history.revision();
        history.append(&[]);
        assert_eq!(history.revision(), unchanged, "appending nothing is not a change");
    }

    // what this catches (the M5, 2026-12-09 21:47Z and 22:21Z restarts: every mind's first act `follow_lost`, "no act of
    // hers is held on this stream"; then 22:45Z, Aris and Atlas again, and Benchy mid-run): the mark kept in another
    // owner and lost at a restart, then a mark tied to her revision, lost whenever an unanswered turn's prompt was
    // appended past it and cut back. It stands until a cut below its end, crosses a stop with its end, and a follow
    // appends at that end.
    #[test]
    fn her_answered_generation_is_followed_until_a_cut_below_its_end() {
        let (first, second) = (RequestId::mint(), RequestId::mint());
        let mut history = History::from(vec![1, 2, 3]);
        assert_eq!(history.follows(first), Err(ContinuationLost::NothingHeld), "nothing answered: nothing to follow");
        history.answered(first);
        assert_eq!(history.follows(first), Ok(3), "her act after it appends at its end");
        assert_eq!(history.follows(second), Err(ContinuationLost::OtherGeneration { held: first, asked: second }));

        history.append(&[4, 5]);
        assert_eq!(history.follows(first), Ok(3), "an unanswered turn's prompt past it leaves it standing");
        history.cut(3);
        assert_eq!(history.follows(first), Ok(3), "and cut back to it, it still stands");

        let handed = history.mark().map(|(request, end)| (request, end as u64));
        let mut restored = History::from(vec![1, 2, 3, 4]);
        assert_eq!(restored.ending_with(handed), Ok(()));
        assert_eq!(restored.follows(first), Ok(3), "after a restart, followed at its end as before it");
        let mut short = History::from(vec![1, 2]);
        assert_eq!(short.ending_with(handed), Err(MarkPastHeld { end: 3, held: 2 }), "a mark past what she came back with is refused");
        assert_eq!(short.follows(first), Err(ContinuationLost::NothingHeld));

        history.cut(2);
        assert_eq!(history.follows(first), Err(ContinuationLost::NothingHeld), "a cut below its end ends it");
    }

    // what this catches (the M5, 2026-11-30 03:15:35Z): a rewrite just before her newest view end rewinding her past
    // every act to her head, because only the newest view end was kept (Atlas: 991 tokens rewritten, 168k re-prefilled).
    // Two view ends are kept: a change between them rewinds to the earlier, a cut below both keeps neither, and a third
    // view end reuses the oldest buffer, so she never holds more than two.
    #[test]
    fn a_rewrite_before_her_newest_view_end_rewinds_one_act_not_to_her_head() {
        let basis = Basis::default();
        let mut history = History::from((0..100).collect::<Vec<i32>>());
        let view_at = |history: &mut History, end: usize| {
            let captured = history.capture_buffer(Boundary::View, end);
            assert!(captured.is_some(), "a checkpoint buffer for her view end at {end}");
            if let Some(blocks) = captured {
                history.save(Boundary::View, blocks, end, &basis);
            }
        };
        view_at(&mut history, 40);
        view_at(&mut history, 80);
        assert_eq!(history.deepest_at_or_below(usize::MAX), Some(80));
        assert_eq!(history.deepest_at_or_below(60), Some(40), "a rewrite at 60 rewinds to her previous view end");
        view_at(&mut history, 90);
        assert!(history.kept[..2].iter().flatten().map(|kept| kept.end).eq([90, 80]), "the newest and the one before it, the oldest's buffer reused");
        history.withdraw_view(85);
        assert_eq!(history.view_end(), Some(90), "another turn's view end is left as it is");
        history.withdraw_view(90);
        assert_eq!(history.view_end(), Some(80), "an unanswered turn's view end goes; her last answered one is her view end");
        history.cut(70);
        assert_eq!(history.kept.iter().flatten().count(), 0, "a cut below both drops both");
    }

    // what this catches (the M5, 2026-12-13 19:10Z): a collapse her view kept byte for byte re-prefilling her from 0,
    // because her kept boundaries were her two newest view ends and her ladder thins deep (Benchy, `Restart(Diverged)`,
    // 0 of 83,242 reused). Her settled front is kept as its own boundary: a collapse that diverges past it rewinds there,
    // and a front that moves leaves its checkpoint on her ladder.
    #[test]
    fn a_collapse_past_her_settled_front_rewinds_to_it_not_to_her_start() {
        let basis = Basis::default();
        let mut history = History::from((0..100).collect::<Vec<i32>>());
        let keep = |history: &mut History, kind: Boundary, end: usize| {
            let Some(blocks) = history.capture_buffer(kind, end) else { panic!("a checkpoint buffer at {end}") };
            history.save(kind, blocks, end, &basis);
        };
        keep(&mut history, Boundary::Settled, 20);
        keep(&mut history, Boundary::View, 60);
        keep(&mut history, Boundary::View, 90);
        assert_eq!(history.deepest_at_or_below(45), Some(20), "a collapse diverging at 45 rewinds to her settled front");
        keep(&mut history, Boundary::Settled, 30);
        assert_eq!(history.deepest_at_or_below(29), Some(20), "her earlier front is kept on her ladder");
        history.cut(25);
        assert_eq!(history.deepest_at_or_below(usize::MAX), Some(20), "a cut keeps every checkpoint at or below it");
    }

    // what this catches (Codex on 9d3c458026): a first rung whose capture failed left its cost unmeasured, which read
    // as due at every later chunk, so a failing native capture was retried in the serving path at every step. A turn
    // whose rung was refused takes no more; a measured take spaces rungs by its cost; a rung never doubles a checkpoint.
    #[test]
    fn a_refused_rung_is_not_retried_at_every_step() {
        use std::time::Duration;
        let mut history = History::from(vec![0; 100]);
        assert!(history.rung_due(100, Duration::ZERO, false), "unmeasured, one is due, which measures it");
        assert!(!history.rung_due(100, Duration::from_secs(60), true), "refused this turn: none, however long it prefills");
        history.took_checkpoint(Duration::from_millis(30));
        assert!(!history.rung_due(100, Duration::from_millis(2_999), false), "under 100 takes of prefill: not yet");
        assert!(history.rung_due(100, Duration::from_millis(3_000), false), "at 100 takes of prefill: due");
        let captured = history.capture_buffer(Boundary::View, 100);
        assert!(captured.is_some(), "a checkpoint buffer for her view end");
        if let Some(blocks) = captured {
            history.save(Boundary::View, blocks, 100, &Basis::default());
        }
        assert!(!history.rung_due(100, Duration::from_secs(60), false), "never where she already keeps one");
    }

    // what this catches (the M5, 2026-12-03 10:18Z): a change older than her last two acts restarting her from zero,
    // because a view end that aged out of her two kept ones was overwritten (Aiko: 154,000 tokens, 123,281 matched, 0
    // reused, 326 s of prefill). Aged view ends join her ladder: over 77 acts of ~2k tokens a change at any depth `d`
    // below her end rewinds to within about `2d` of her end (plus one act), and she keeps a logarithmic count of rungs.
    #[test]
    fn a_change_deep_in_her_context_rewinds_near_it_not_to_zero() {
        let basis = Basis::default();
        let act = 2_000;
        let mut history = History::default();
        for n in 1..=77 {
            let end = n * act;
            history.append(&vec![0; act]);
            let captured = history.capture_buffer(Boundary::View, end);
            assert!(captured.is_some(), "a checkpoint buffer for her view end at {end}");
            if let Some(blocks) = captured {
                history.save(Boundary::View, blocks, end, &basis);
            }
        }
        let end = history.tokens().len();
        let rungs = history.rungs.ends();
        assert!(rungs.len() <= 8, "a logarithmic ladder for {end} tokens, kept {rungs:?}");
        for changed in (0..end).step_by(997) {
            let rewound = match history.deepest_at_or_below(changed) {
                Some(at) => at,
                None => 0,
            };
            let depth = end - changed;
            assert!(end - rewound <= 2 * depth + act, "a change at {changed} ({depth} deep) rewound to {rewound}: {rungs:?}");
        }
        history.cut(100_000);
        assert!(history.rungs.ends().iter().all(|&rung| rung <= 100_000), "a cut drops the rungs past it");
        let deepest = history.rungs.ends().first().copied();
        let snapshot = deepest.and_then(|rung| history.take_at(rung));
        assert!(snapshot.is_some(), "a rung is taken out to rewind to");
        if let Some(snapshot) = snapshot {
            let before = history.rungs.ends().len();
            history.put_back(snapshot);
            assert_eq!(history.rungs.ends().len(), before + 1, "and put back where it was");
        }
    }
    // what this catches (the M5, 2026-12-09 19:35Z): only her view end crossed a stop, so a mind whose prompt changed
    // 277 tokens from her 175k end re-prefilled all of it while a ready mind waited 526 s. Every checkpoint she keeps
    // under her blocks' genes is handed over with its place, none under other genes, and the history restored from
    // them rewinds every change to the same checkpoint the history before the stop did.
    #[test]
    fn her_whole_ladder_crosses_a_stop_and_rewinds_as_before_it() {
        let basis = Basis::default();
        let act = 2_000;
        let mut history = History::default();
        for n in 1..=77 {
            let end = n * act;
            history.append(&vec![0; act]);
            let captured = history.capture_buffer(Boundary::View, end);
            assert!(captured.is_some(), "a checkpoint buffer for her view end at {end}");
            if let Some(blocks) = captured {
                history.save(Boundary::View, blocks, end, &basis);
            }
        }
        let leaving = history.leaving_checkpoints(&basis);
        let kept = history.checkpoints().count();
        assert_eq!(leaving.len(), kept, "every checkpoint she keeps leaves with her");
        assert!(kept > 2, "her ladder, not only her two view ends: {kept}");
        assert!(history.leaving_checkpoints(&Basis::resumed("other".into(), Vec::new())).is_empty(), "none under other genes");
        let restored: Vec<preserve::RestoredCheckpoint> = leaving
            .iter()
            .filter_map(|kept| Some(preserve::RestoredCheckpoint { blocks: llama::PersonaCheckpoint::new()?, end: kept.end, slot: kept.slot }))
            .collect();
        assert_eq!(restored.len(), kept, "a buffer for each restored checkpoint");
        let back = History::from(history.tokens().to_vec()).with_checkpoints(restored, &basis);
        let end = history.tokens().len();
        assert_eq!(back.view_end(), history.view_end(), "her view end goes back to her view end");
        for changed in (0..end).step_by(277).chain([end - 277]) {
            assert_eq!(back.deepest_at_or_below(changed), history.deepest_at_or_below(changed), "a change at {changed} rewinds as before the stop");
        }
    }

    // what this catches (card ef91d28c — the M5's 5.6 GB of swapped anonymous memory): her footprint still counting
    // bytes that lie in her file rather than in memory, and a cooled rung invisible to the stop's warm-all. A cold
    // body counts NOTHING she holds; the files themselves are reclaimed by the publish sweep (preserve.rs).
    // The warm half of the cycle (materialize/make_cold around real rows) needs the fork's take — proven on the node,
    // never faked here.
    #[test]
    fn a_cooled_rung_counts_nothing_and_reclaims_its_file_on_every_exit() {
        let dir = std::env::temp_dir().join(format!("ef91d28c-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("a temp dir for her cooled files");
        let basis = Basis::default();
        let mut history = History::from(vec![0; 100]);

        std::fs::write(dir.join("mind.40.ckpr"), b"rows").expect("her file written");
        history.save_cold_rung(ColdRung { file: dir.join("mind.40.ckpr"), generation: 1 }, 40, &basis);
        assert_eq!(history.rungs.ends().len(), 1, "the ladder holds the cooled rung");
        let listed = history.cold_rung_files();
        assert_eq!(listed.len(), 1, "one file named for its end and generation");
        assert_eq!(listed[0].0, 40);
        assert!(history.rungs.iter().next().expect("the cooled rung is on her ladder").held() == Held::NOTHING, "a cooled rung counts nothing she holds in memory");

        history.cut(30);
        assert_eq!(history.rungs.ends().len(), 0, "a cut below its end leaves the ladder");
        // The rung left the ladder; her file waits for the stop's publish sweep — a ladder exit takes no deletion
        // with it, and swallowed_errors counts none here either.
        assert!(dir.join("mind.40.ckpr").exists(), "her file stands for the stop's sweep");

        std::fs::write(dir.join("mind.50.a.ckpr"), b"a").expect("written");
        std::fs::write(dir.join("mind.50.b.ckpr"), b"b").expect("written");
        history.save_cold_rung(ColdRung { file: dir.join("mind.50.a.ckpr"), generation: 2 }, 50, &basis);
        history.save_cold_rung(ColdRung { file: dir.join("mind.50.b.ckpr"), generation: 3 }, 50, &basis); // a rung already at its end is replaced
        let listed = history.cold_rung_files();
        assert_eq!(listed.len(), 1, "one rung stands at that end");
        assert_eq!(listed[0].1, dir.join("mind.50.b.ckpr"), "the replacement's file is the one held");
        assert!(dir.join("mind.50.a.ckpr").exists(), "the replaced body's file also stands for the sweep");
        // Her temp files are left behind on purpose: uuid-named, and cleanup drops would be swallowed-error sites of their own.
    }
}
