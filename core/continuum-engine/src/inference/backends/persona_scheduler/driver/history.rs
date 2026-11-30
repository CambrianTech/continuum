use super::{preserve, reuse, Basis, Footprint, Held};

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
    kept: [Option<KeptCheckpoint>; 4],
}

/// Her checkpoint and what makes it valid: she held exactly `held[..end]` under `basis` when it was
/// taken, and nothing she holds below `end` has changed since (a cut below it drops it).
struct KeptCheckpoint {
    blocks: llama::PersonaCheckpoint,
    end: usize,
    basis: Basis,
}

/// Her checkpoint holds her recurrent rows in host memory.
impl Footprint for KeptCheckpoint {
    fn held(&self) -> Held {
        Held::host(self.blocks.bytes() as u64)
    }
}

/// Her token history and her checkpoint. Her blocks in the context are reported by the tier that
/// binds them; [`Bound`] is that child's view.
impl Footprint for History {
    fn held(&self) -> Held {
        self.kept
            .iter()
            .fold(self.held.held(), |bytes, kept| bytes + kept.held())
    }
}

impl History {
    /// The tokens her blocks hold.
    pub(super) fn tokens(&self) -> &[i32] {
        &self.held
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
        for slot in &mut self.kept {
            if slot.as_ref().is_some_and(|kept| kept.end > len) {
                *slot = None;
            }
        }
    }

    /// Where `prompt` under `basis` would start for her, whose blocks were computed under `under`
    /// (`reuse::choose`), deciding nothing and moving nothing: the bind uses it to resume her, the
    /// frame to size her turn's prefill.
    pub(super) fn reuse(&self, under: &Basis, prompt: &[i32], basis: &Basis) -> reuse::Decision {
        let kept = self.kept.iter().flatten().map(|kept| reuse::Kept {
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
    Learned,
}

pub(super) struct Boundaries {
    pub(super) view: Option<usize>,
    pub(super) learned: Option<usize>,
}
impl Boundaries {
    fn entries(&self) -> impl Iterator<Item = (Boundary, usize)> {
        [
            (Boundary::View, self.view),
            (Boundary::Learned, self.learned),
        ]
        .into_iter()
        .filter_map(|(kind, end)| Some((kind, end?)))
    }
    pub(super) fn next_end(&self, pos: usize, prompt_end: usize) -> usize {
        self.entries()
            .map(|(_, end)| end)
            .filter(|end| *end > pos)
            .min()
            .unwrap_or(prompt_end) // unwrap_or: the prompt ends the final frame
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
    /// Her view-end checkpoint as a stop hands it over, when it was taken under `under`, the genes her
    /// blocks were computed under (the only genes her resumed blocks carry).
    pub(super) fn view_checkpoint(&self, under: &Basis) -> Option<preserve::LeavingCheckpoint<'_>> {
        let [view, ..] = &self.kept;
        view.as_ref()
            .filter(|kept| &kept.basis == under)
            .map(|kept| preserve::LeavingCheckpoint { blocks: &kept.blocks, end: kept.end })
    }

    /// Her history back from a restart with her view-end checkpoint, when it came back
    /// with her blocks, under `basis`, the genes they resume under.
    pub(super) fn with_view(mut self, view: Option<preserve::RestoredCheckpoint>, basis: &Basis) -> Self {
        if let Some(view) = view {
            self.save(Boundary::View, view.blocks, view.end, basis);
        }
        self
    }

    /// Her deepest checkpoint at or below `end`, the furthest she can be rewound without passing it.
    pub(super) fn deepest_at_or_below(&self, end: usize) -> Option<usize> {
        self.kept.iter().flatten().map(|kept| kept.end).filter(|&at| at <= end).max()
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
    pub(super) fn deepest(&self) -> Option<usize> {
        self.kept.iter().flatten().map(|s| s.end).max()
    }
    pub(super) fn take_at(&mut self, end: usize) -> Option<Snapshot> {
        let (slot, entry) = self
            .kept
            .iter_mut()
            .enumerate()
            .find(|(_, entry)| entry.as_ref().is_some_and(|s| s.end == end))?;
        Some(Snapshot {
            slot,
            checkpoint: entry.take()?,
        })
    }
    pub(super) fn put_back(&mut self, snapshot: Snapshot) {
        self.kept[snapshot.slot] = Some(snapshot.checkpoint);
    }
    fn slot(&mut self, kind: Boundary) -> &mut Option<KeptCheckpoint> {
        let [view, _, learned, _] = &mut self.kept;
        match kind {
            Boundary::View => view,
            Boundary::Learned => learned,
        }
    }
    /// The buffer her next `kind` checkpoint at `end` is taken into. A view end past her current one keeps the current
    /// one as her previous view end and reuses the one before it; a learned prefix past the latest keeps the latest
    /// as the earliest while it is the earlier of the two.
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
                }
            }
            Boundary::Learned => {
                let [_, _, latest, earliest] = &mut self.kept;
                if latest.as_ref().is_some_and(|prior| {
                    prior.end < end && earliest.as_ref().is_none_or(|s| prior.end < s.end)
                }) {
                    std::mem::swap(latest, earliest);
                }
            }
        }
        self.slot(kind)
            .take()
            .map(|s| s.blocks)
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
            blocks,
            end,
            basis: basis.clone(),
        });
    }
}
pub(super) struct Snapshot {
    slot: usize,
    checkpoint: KeptCheckpoint,
}
impl Snapshot {
    pub(super) fn blocks(&self) -> &llama::PersonaCheckpoint {
        &self.checkpoint.blocks
    }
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

    // what this catches (the M5, 2026-11-30 03:15:35Z): a rewrite just before her newest view end rewinding her past
    // every act to her head, because only the newest view end was kept (Atlas: 991 tokens rewritten, 168k re-prefilled).
    // Two view ends are kept: a change between them rewinds to the earlier, a cut below both keeps neither, and a third
    // view end reuses the oldest buffer, so she never holds more than two.
    #[test]
    fn a_rewrite_before_her_newest_view_end_rewinds_one_act_not_to_her_head() {
        let basis = Basis::default();
        let mut history = History::from((0..100).collect::<Vec<i32>>());
        let mut view_at = |history: &mut History, end: usize| {
            let captured = history.capture_buffer(Boundary::View, end);
            assert!(captured.is_some(), "a checkpoint buffer for her view end at {end}");
            if let Some(blocks) = captured {
                history.save(Boundary::View, blocks, end, &basis);
            }
        };
        view_at(&mut history, 40);
        view_at(&mut history, 80);
        assert_eq!(history.deepest(), Some(80));
        assert_eq!(history.deepest_at_or_below(60), Some(40), "a rewrite at 60 rewinds to her previous view end");
        view_at(&mut history, 90);
        let views: Vec<usize> = history.kept[..2].iter().flatten().map(|kept| kept.end).collect();
        assert_eq!(views, [90, 80], "the newest and the one before it, the oldest's buffer reused");
        history.withdraw_view(85);
        assert_eq!(history.view_end(), Some(90), "another turn's view end is left as it is");
        history.withdraw_view(90);
        assert_eq!(history.view_end(), Some(80), "an unanswered turn's view end goes; her last answered one is her view end");
        history.cut(70);
        assert_eq!(history.deepest(), None, "a cut below both drops both");
    }
}
