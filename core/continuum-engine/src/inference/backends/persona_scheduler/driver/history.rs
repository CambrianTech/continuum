use super::super::ContinuationLost;
use super::{preserve, reuse, Basis, Footprint, Held};
use continuum_types::ai::types::RequestId;
use continuum_persona_engine::persona::{Epoch, MindId, PersonaId};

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
    images: super::super::visual_input::layout::Layout<continuum_frame::FrameView>,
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
    said: Said,
}

/// Whether who keeps her turns heard this mark's generation end: it did as the engine answered it, and has not of one
/// her stop handed over, until her stream's first turn since says what she holds through it (`kept_turns::Held`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Said {
    Answered,
    Restored,
}

/// The place each of her kept checkpoints is handed over as, in `kept`'s order.
const KEPT_SLOTS: [preserve::CheckpointSlot; 5] = [
    preserve::CheckpointSlot::View,
    preserve::CheckpointSlot::PreviousView,
    preserve::CheckpointSlot::Learned,
    preserve::CheckpointSlot::EarliestLearned,
    preserve::CheckpointSlot::Settled,
];

/// One of her checkpoint bodies: rows she holds in memory, or rows sealed into her slab (card ef91d28c — parked minds'
/// 85 whole copies were 5.6 GB of anonymous swap on the M5). A sealed point's recurrent rows lie committed in one
/// extent of a file-backed slab (UNIFIED-PAGING "A kept point is a block"): its handle holds her header alone, so the
/// point costs no anonymous memory while it waits, and at a stop the extent crosses with her blocks' handover
/// (`Blocks::hand_over_kept`) instead of being read back into memory first. An `Extent` is not copyable: a sealed
/// point exists once, and whoever holds it holds it wholly — which is why a stop's leaving takes bodies out of her
/// ladder rather than borrowing them.
pub(in crate::inference::backends::persona_scheduler) enum CheckpointBody {
    /// A header whose rows are not in a slab: an ordinary take of a context that keeps no recurrent rows, or a sequence
    /// that decoded nothing (`KeptTake::Ordinary` / `Stateless`). Her bytes in host memory, as ever.
    Warm(llama::PersonaCheckpoint),
    /// Her header plus the committed extent her taken rows lie in: rewound from where they are (the driver reads the
    /// extent's bytes into the engine's rewind-from source), handed over as the extent at a stop, and dropped when she
    /// leaves the ladder — its run returns to her slab with the body.
    Sealed {
        blocks: llama::PersonaCheckpoint,
        rows: continuum_blocks::slab::Extent<continuum_persona_llama::KeptKey>,
        /// What a restored point's first rewind must prove before the engine reads a byte (§548): built at restore
        /// from all-local material, cleared there on success. A fresh take carries none — it was taken under this
        /// core's hands, with nothing to prove to itself.
        pending: Option<PendingProof>,
    },
}

/// The proof a restored sealed point carries until its first rewind pays for it (§548, lazy in production per Codex
/// on #6502): the seal her stop signed and the digest it committed over these rows. Boot reads no row for it — the
/// bytes are read when, and if, she rewinds here first; a match clears the proof so no later rewind pays again, and
/// a mismatch loses that rung by typed refusal. An unverified point never serves.
pub(in crate::inference::backends::persona_scheduler) struct PendingProof {
    pub generation: u64,
    pub persona: uuid::Uuid,
    pub epoch: u64,
    pub slot: u32,
    pub end: u64,
    pub basis: String, // cold: owned once at a restore from disk, never copied in service
    pub header: llama::CheckpointHeader,
    pub digest: [u8; 32],
}

impl PendingProof {
    /// The seal these rows were committed under, rebuilt for the digest check at her first rewind.
    fn seal(&self) -> continuum_persona_llama::Seal<'_> {
        continuum_persona_llama::Seal {
            generation: self.generation,
            mind: MindId { persona: PersonaId(self.persona), epoch: Epoch(self.epoch) },
            slot: self.slot,
            end: self.end,
            basis: &self.basis,
            header: self.header,
        }
    }
}

/// Her checkpoint and what makes it valid: she held exactly `held[..end]` under `basis` when it was
/// taken, and nothing she holds below `end` has changed since (a cut below it drops it).
struct KeptCheckpoint {
    body: CheckpointBody,
    end: usize,
    basis: Basis,
}

/// Her checkpoint holds her recurrent rows in host memory while warm; a sealed point's rows lie committed in her slab's
/// file, weighed by the disk reporter where they are (card ef91d28c).
impl Footprint for KeptCheckpoint {
    fn held(&self) -> Held {
        match &self.body {
            CheckpointBody::Warm(blocks) => Held::host(blocks.bytes() as u64),
            CheckpointBody::Sealed { .. } => Held::NOTHING,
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
    pub(super) fn land(&mut self,span:&llama::VisualSpan,text:&[i32])->Result<(),continuum_persona_llama::SightError>{
        use continuum_persona_llama::SightError;
        let at=self.held.len();
        let end = at.checked_add(text.len()).ok_or(SightError::Capacity)?;
        self.images.accept_span(span, at..end).map_err(|_| SightError::Stale)?;
        if span.image_rows.is_some() {
            self.revision.0+=1;
        }else{
            self.append(text);
        }
        Ok(())
    }
    /// The tokens her blocks hold.
    pub(super) fn positions(&self)->Option<usize>{self.images.before_token(self.held.len()).map(|x|x.positions)}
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
        self.images.cut_before(len);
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
        self.answered = Some(Answered { request, end: self.held.len(), said: Said::Answered });
    }

    /// Her last answered generation and where it ends, while it stands.
    pub(super) fn mark(&self) -> Option<(RequestId, usize)> {
        self.answered.as_ref().map(|mark| (mark.request, mark.end))
    }

    /// The generation her stop handed over and every id she holds through it, once: at her stream's first turn since
    /// she came back, for who keeps her turns. `None` after, and when she came back with no mark.
    pub(super) fn restored_through(&mut self) -> Option<(RequestId, &[i32])> {
        let mark = self.answered.as_mut().filter(|mark| mark.said == Said::Restored)?;
        mark.said = Said::Answered;
        Some((mark.request, self.held.get(..mark.end)?))
    }

    /// Her history back from a restart with the mark her stop handed over. A mark past the tokens she came back with
    /// names tokens she does not hold: refused, so her next act is sent whole.
    pub(super) fn ending_with(&mut self, mark: Option<(RequestId, u64)>) -> Result<(), MarkPastHeld> {
        self.answered = match mark {
            None => None,
            // bounded by what she holds, her end is a position in her tokens
            Some((request, end)) => match self.held.get(..end as usize).filter(|_| end <= self.held.len() as u64) {
                Some(through) => Some(Answered { request, end: through.len(), said: Said::Restored }),
                None => return Err(MarkPastHeld { end, held: self.held.len() }),
            },
        };
        Ok(())
    }

    /// Where an act following `generation` appends: her mark's end, while it stands.
    pub(super) fn follows(&self, generation: RequestId) -> Result<usize, ContinuationLost> {
        if self.images.first().is_some(){return Err(ContinuationLost::NothingHeld)}
        match self.answered.as_ref().map(|mark| (mark.request, mark.end)) {
            Some((held, end)) if held == generation => Ok(end),
            Some((held, _)) => Err(ContinuationLost::OtherGeneration { held, asked: generation }),
            None => Err(ContinuationLost::NothingHeld),
        }
    }

    /// Where `prompt` under `basis` would start for her, whose blocks were computed under `under`
    /// (`reuse::choose`), deciding nothing and moving nothing: the bind uses it to resume her, the
    /// frame to size her turn's prefill.
    pub(super) fn reuse(&self, under: &Basis, prompt: &[i32], basis: &Basis, visual:bool) -> reuse::Decision {
        let kept = self.checkpoints().map(|kept| reuse::Kept {
            end: kept.end,
            basis: &kept.basis,
        });
        reuse::choose_with_boundary(
            reuse::History {
                basis: under,
                tokens: &self.held,
            },
            kept,
            reuse::History {
                basis,
                tokens: prompt,
            },
            reuse::Pictures { first_held: self.images.first(), next_brings: visual },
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
    /// Every checkpoint she keeps as a stop hands them over, each with its place and body moved out of her ladder: what
    /// remains is nothing of hers to hand over twice. An extent is not copyable, so the bodies leave whole — a hand-over
    /// refused after this point leaves those rungs header-only for this core's life (probed at the seam that refuses
    /// it, never silent). Taken under `under`, the genes her blocks were computed under (the only genes her resumed
    /// blocks carry): her kept boundaries and her ladder.
    pub(super) fn leaving_checkpoints(&mut self, under: &Basis) -> Vec<preserve::LeavingCheckpoint> {
        let mut taken = Vec::new();
        for (entry, slot) in self.kept.iter_mut().zip(KEPT_SLOTS) {
            if entry.as_ref().is_some_and(|kept| &kept.basis == under) {
                if let Some(kept) = entry.take() {
                    taken.push(preserve::LeavingCheckpoint { end: kept.end, slot, body: kept.body });
                }
            }
        }
        // her ladder's rungs under the same genes, each taken by its end (take_at removes without thinning: nothing she
        // holds moved, and the ladder is emptying anyway)
        let ends: Vec<usize> = self.rungs.iter().filter(|kept| &kept.basis == under).map(|kept| kept.end).collect(); // cold: stop-time enumeration only
        for end in ends {
            if let Some(kept) = self.rungs.take_at(end) {
                taken.push(preserve::LeavingCheckpoint { end: kept.end, slot: preserve::CheckpointSlot::Rung, body: kept.body });
            }
        }
        taken // cold: a mind handed over to disk at a stop or fault, never per step
    }

    /// Her history back from a restart with every checkpoint that came back with her blocks, each to its place, under
    /// `basis`, the genes they resume under. Her ladder is thinned for her end as when each rung was taken.
    pub(super) fn with_checkpoints(mut self, restored: impl IntoIterator<Item = preserve::RestoredCheckpoint>, basis: &Basis) -> Self {
        let held = self.held.len();
        for checkpoint in restored {
            let kept = KeptCheckpoint { body: checkpoint.body, end: checkpoint.end, basis: basis.clone() }; // cold: a restore from disk at engine start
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

    /// Keep a checkpoint taken at `end` under `basis`, warm or sealed as its take left it; what thinning drops is freed —
    /// a sealed point's extent returns to her slab with the dropped body (card ef91d28c).
    pub(super) fn save_rung(&mut self, body: CheckpointBody, end: usize, basis: &Basis) {
        self.rungs.put(KeptCheckpoint { body, end, basis: basis.clone() }, end); // cold: a rung is kept at prefill boundaries, not per step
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
    /// Keep her `kind` checkpoint, taken at `end` under `basis`, in its place. A view end past her current one keeps
    /// the current one as her previous view end and moves the one before it onto her ladder; a settled front that
    /// moved leaves its checkpoint on her ladder, never dropped; a learned prefix past the latest keeps the latest as
    /// the earliest while it is the earlier of the two. Called once the take has succeeded: a refused take changes
    /// nothing she keeps, so the point it would have replaced still rewinds her (card 27fa2c58).
    pub(super) fn keep_at(&mut self, kind: Boundary, body: CheckpointBody, end: usize, basis: &Basis) {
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
                if latest.as_ref().is_some_and(|prior| prior.end < end && earliest.as_ref().is_none_or(|s| prior.end < s.end)) {
                    std::mem::swap(latest, earliest);
                }
            }
        }
        // what stood in the slot goes with this assignment: a sealed point's run returns to her slab with its body
        *self.slot(kind) = Some(KeptCheckpoint { body, end, basis: basis.clone() }); // cold: a boundary is kept once a turn, not per step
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
    /// Run `f` on her body in place: the driver destructures it around the rewind — a sealed point reads its extent's
    /// bytes where they lie, a warm one needs no source — and puts the whole snapshot back afterwards. The body is
    /// never taken out: a refused rewind finds it exactly as it was.
    pub(super) fn with_body<R>(&mut self, f: impl FnOnce(&mut CheckpointBody) -> R) -> R {
        f(&mut self.checkpoint.body)
    }

    /// §548's check at the only moment laziness can pay for it: a restored point proves its rows here — before her
    /// first rewind reads them — and clears the proof so no later rewind pays again. A warm body or a fresh take has
    /// nothing to prove; `false` is that rung lost (the caller drops this snapshot, never putting it back).
    pub(super) fn prove_pending(&mut self) -> bool {
        let CheckpointBody::Sealed { rows, pending, .. } = &mut self.checkpoint.body else { return true };
        let Some(proof) = pending.as_ref() else { return true };
        let verified = rows.read(|bytes| proof.seal().digest(bytes) == proof.digest); // cold: a restore's first rewind only
        if verified {
            *pending = None;
        }
        verified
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

    /// A point never taken through the fork: its handle alone, as a context without recurrent rows keeps it.
    fn warm() -> CheckpointBody {
        CheckpointBody::Warm(llama::PersonaCheckpoint::new().expect("a handle"))
    }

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
        // what this catches: who keeps her turns must hear what a restored stream holds through its mark exactly once,
        // and never of a mark the engine itself answered (it was handed that turn as it ended)
        assert_eq!(restored.restored_through(), Some((first, &[1, 2, 3][..])), "through her mark, not what lies past it");
        assert_eq!(restored.restored_through(), None, "said once");
        assert_eq!(history.restored_through(), None, "a mark answered here was never restored");
        let mut short = History::from(vec![1, 2]);
        assert_eq!(short.ending_with(handed), Err(MarkPastHeld { end: 3, held: 2 }), "a mark past what she came back with is refused");
        assert_eq!(short.follows(first), Err(ContinuationLost::NothingHeld));

        history.cut(2);
        assert_eq!(history.follows(first), Err(ContinuationLost::NothingHeld), "a cut below its end ends it");
    }

    // what this catches (the M5, 2026-11-30 03:15:35Z): a rewrite just before her newest view end rewinding her past
    // every act to her head, because only the newest view end was kept (Atlas: 991 tokens rewritten, 168k re-prefilled).
    // Two view ends are kept: a change between them rewinds to the earlier, a cut below both keeps neither, and a third
    // view end moves the oldest onto her ladder, so she never holds more than two as view ends.
    #[test]
    fn a_rewrite_before_her_newest_view_end_rewinds_one_act_not_to_her_head() {
        let basis = Basis::default();
        let mut history = History::from((0..100).collect::<Vec<i32>>());
        let view_at = |history: &mut History, end: usize| {
            history.keep_at(Boundary::View, warm(), end, &basis);
        };
        view_at(&mut history, 40);
        view_at(&mut history, 80);
        assert_eq!(history.deepest_at_or_below(usize::MAX), Some(80));
        assert_eq!(history.deepest_at_or_below(60), Some(40), "a rewrite at 60 rewinds to her previous view end");
        view_at(&mut history, 90);
        assert!(history.kept[..2].iter().flatten().map(|kept| kept.end).eq([90, 80]), "the newest and the one before it");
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
            history.keep_at(kind, warm(), end, &basis);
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
        history.keep_at(Boundary::View, warm(), 100, &Basis::default());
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
            history.keep_at(Boundary::View, warm(), end, &basis);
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
            history.keep_at(Boundary::View, warm(), end, &basis);
        }
        // what the stop must not change, captured while her ladder still stands: leaving takes the bodies out whole
        let end = history.tokens().len();
        let view_end = history.view_end();
        let expected: Vec<(usize, Option<usize>)> = (0..end).step_by(277).chain([end - 277]).map(|changed| (changed, history.deepest_at_or_below(changed))).collect(); // cold: test scaffolding — the stop's bookkeeping captured while her ladder still stands
        let kept = history.checkpoints().count();
        assert!(history.leaving_checkpoints(&Basis::resumed("other".into(), Vec::new())).is_empty(), "none under other genes");
        let leaving = history.leaving_checkpoints(&basis);
        assert_eq!(leaving.len(), kept, "every checkpoint she keeps leaves with her");
        assert!(kept > 2, "her ladder, not only her two view ends: {kept}");
        // every body leaves its ladder with the point; this test's points were never taken through the fork, so each
        // comes back as a fresh warm handle — the stop writes it as ever or surrenders a sealed extent
        let restored: Vec<preserve::RestoredCheckpoint> = leaving
            .into_iter()
            .map(|kept| preserve::RestoredCheckpoint { end: kept.end, slot: kept.slot, body: CheckpointBody::Warm(llama::PersonaCheckpoint::new().expect("a handle")) })
            .collect();
        assert_eq!(restored.len(), kept, "a buffer for each restored checkpoint");
        let back = History::from(history.tokens().to_vec()).with_checkpoints(restored, &basis);
        assert_eq!(back.view_end(), view_end, "her view end goes back to her view end");
        for (changed, before) in expected {
            assert_eq!(back.deepest_at_or_below(changed), before, "a change at {changed} rewinds as before the stop");
        }
    }

    // what this catches (card ef91d28c — the M5's 5.6 GB of swapped anonymous memory): her footprint still counting bytes
    // that lie in her slab's file rather than in this core's memory, and a rung leaving the ladder without returning its
    // run to the slab. A sealed point counts NOTHING she holds; every exit — cut, thinning, replacement — drops the body
    // and gives its extent's run back: nothing outlives its rung, and no file of its own is ever created (the slab file
    // is her blocks', weighed by the disk reporter where it lies). The rewind half reads real rows through
    // `Extent::read` — proven on the node with the fork's take, never faked here.
    #[test]
    fn a_sealed_rung_counts_nothing_and_returns_its_run_on_every_exit() {
        use continuum_blocks::{slab::Slab, Region, TierKind};
        use continuum_persona_engine::persona::{Epoch, MindId, PersonaId};
        let rows = 128; // one point's worth: any length this slab holds, at the fork's alignment
        let key = continuum_persona_llama::KeptKey { mind: MindId { persona: PersonaId(uuid::Uuid::new_v4()), epoch: Epoch(1) }, slab: 0 };
        let region = Region::host(TierKind::Unified, rows * 2, llama::PersonaCheckpoint::ROWS_ALIGN).expect("a host region");
        let slab = std::sync::Arc::new(Slab::new(key, region));
        let sealed = |extent: continuum_blocks::slab::Extent<continuum_persona_llama::KeptKey>| CheckpointBody::Sealed { blocks: llama::PersonaCheckpoint::new().expect("a handle"), rows: extent, pending: None };
        let basis = Basis::default();
        let mut history = History::from(vec![0; 100]);

        history.save_rung(sealed(slab.reserve(rows, llama::PersonaCheckpoint::ROWS_ALIGN).expect("room for one point").commit()), 40, &basis);
        assert_eq!(history.rungs.ends().len(), 1, "the ladder holds the sealed rung");
        assert!(!slab.empty(), "its extent is committed in her slab");
        assert!(history.rungs.iter().next().expect("the sealed rung is on her ladder").held() == Held::NOTHING, "a sealed rung counts nothing she holds in memory");

        history.cut(30);
        assert_eq!(history.rungs.ends().len(), 0, "a cut below its end leaves the ladder");
        assert!(slab.empty(), "the dropped body gave its extent's run back to the slab");

        let first = slab.reserve(rows, llama::PersonaCheckpoint::ROWS_ALIGN).expect("room").commit();
        history.save_rung(sealed(first), 50, &basis);
        let second = slab.reserve(rows, llama::PersonaCheckpoint::ROWS_ALIGN).expect("room").commit();
        history.save_rung(sealed(second), 50, &basis); // a rung already at its end is replaced: the first body drops with it
        assert_eq!(history.rungs.ends().len(), 1, "one rung stands at that end");
        history.cut(40);
        assert_eq!(history.rungs.ends().len(), 0, "and a cut below it leaves the ladder");
        assert!(slab.empty(), "every exit returned its run: nothing outlives the rung");
    }

    // what this catches (card 27fa2c58 — the M5, 2027-01-01: 230 boundary points written whole at a stop, 15 GB): a
    // boundary sealed into her slab behaving differently from a rung. A second take at the same end replaces the first
    // and returns its run; a take that is refused (its reservation dropped, `keep_at` never called) leaves the point
    // it would have replaced standing with its bytes as they were; and a sealed boundary leaves at a stop in its own
    // place and comes back to it, rewinding every change as before.
    #[test]
    fn a_sealed_boundary_is_replaced_whole_survives_a_refused_take_and_crosses_a_stop_in_its_place() {
        use continuum_blocks::{slab::Slab, Region, TierKind};
        use continuum_persona_engine::persona::{Epoch, MindId, PersonaId};
        let (rows, align) = (128, llama::PersonaCheckpoint::ROWS_ALIGN);
        let key = continuum_persona_llama::KeptKey { mind: MindId { persona: PersonaId(uuid::Uuid::new_v4()), epoch: Epoch(1) }, slab: 0 };
        let slab = Slab::new(key, Region::host(TierKind::Unified, rows * 4, align).expect("a host region"));
        let sealed_with = |fill: u8| {
            let mut room = slab.reserve(rows, align).expect("room for one point");
            room.bytes_mut().fill(fill);
            CheckpointBody::Sealed { blocks: llama::PersonaCheckpoint::new().expect("a handle"), rows: room.commit(), pending: None }
        };
        // her view end's rows, read where they lie: every byte is `fill`
        let view_holds = |history: &History, fill: u8| {
            let [view, ..] = &history.kept;
            match view.as_ref().map(|kept| &kept.body) {
                Some(CheckpointBody::Sealed { rows: extent, .. }) => extent.read(|bytes| bytes.len() == rows && bytes.iter().all(|byte| *byte == fill)),
                _ => false,
            }
        };
        let basis = Basis::default();
        let mut history = History::from(vec![0; 100]);

        history.keep_at(Boundary::Settled, sealed_with(1), 20, &basis);
        history.keep_at(Boundary::View, sealed_with(2), 40, &basis);
        history.keep_at(Boundary::View, sealed_with(3), 40, &basis);
        assert_eq!(history.checkpoints().count(), 2, "a take at the end she already keeps replaces it: no previous view end, no rung");
        assert!(view_holds(&history, 3), "the later take is the one she keeps");

        // a refused take: its room was reserved and written, then dropped without a commit; nothing of hers was told
        {
            let mut refused = slab.reserve(rows, align).expect("room beside the point it would replace");
            refused.bytes_mut().fill(9);
        }
        assert_eq!(history.view_end(), Some(40), "the point a refused take would have replaced still stands");
        assert!(view_holds(&history, 3), "with its rows as they were");

        let expected: Vec<Option<usize>> = (0..100).step_by(7).map(|changed| history.deepest_at_or_below(changed)).collect(); // cold: test bookkeeping
        let leaving = history.leaving_checkpoints(&basis);
        let mut places: Vec<(usize, u32)> = leaving.iter().map(|kept| (kept.end, kept.slot.index())).collect(); // cold: test bookkeeping
        places.sort_unstable();
        assert_eq!(places, vec![(20, preserve::CheckpointSlot::Settled.index()), (40, preserve::CheckpointSlot::View.index())], "each boundary leaves in its own place");
        assert!(leaving.iter().all(|kept| matches!(kept.body, CheckpointBody::Sealed { .. })), "as its extent, never a copy");
        let restored = leaving.into_iter().map(|kept| preserve::RestoredCheckpoint { end: kept.end, slot: kept.slot, body: kept.body });
        let back = History::from(vec![0; 100]).with_checkpoints(restored, &basis);
        assert_eq!(back.view_end(), Some(40), "her view end comes back as her view end");
        assert!(view_holds(&back, 3), "holding the rows it left with");
        for (changed, before) in (0..100).step_by(7).zip(expected) {
            assert_eq!(back.deepest_at_or_below(changed), before, "a change at {changed} rewinds as before the stop");
        }
        drop(back);
        assert!(slab.empty(), "every point returned its run: nothing outlives her ladder");
    }
}
