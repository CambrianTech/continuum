//! Her view as a cache, each act it fits (CONTINUUM-ENGINE section 6; `continuum_context::view::cache`): the one
//! decision (`continuum_sage::decide::cases::start`) whether her view keeps appending or collapses what she stopped
//! using from one cut, every block before the cut laid down again as the engine holds it. It replaces the eviction
//! rule that started her whole view over from grants (Aiko, the M5, 2026-12-13: a 458k view started at 74,792 tokens,
//! the prefix kept only to message 44). A view over what she may hold still starts from grants (`fit_view`), where each
//! source keeps its newest first.

use continuum_context::view::Pricing;
use continuum_sage::decide::cases::start::{Action, Start};

use super::*;

impl LlmDeliberationFaculty {
    /// Decide her view this act against `pricing` (`View::cached`), and carry the decision out. The `shed` sources (the
    /// plan could not fund their floor) leave her view at a re-lay and wait for a start that funds them
    /// (`View::withhold`). `Some` is her re-laid view; `None` keeps it appending.
    pub(in super::super::super) fn cache_view(
        &self,
        cost: AllocationEstimate,
        streams: &Streams,
        pricing: Pricing,
        shed: &[&str],
    ) -> Result<Option<Vec<ChatMessage>>, continuum_context::view::GrantMismatch> {
        // Unpriced or with no measured life, nothing is shown worth collapsing in a view that fits: it keeps appending,
        // and her items are never cloned to price them.
        if pricing.hold.is_none() || pricing.life.is_none() {
            return Ok(None);
        }
        let memory = self.working_memory.as_deref();
        let memory_streams = memory.map(|memory| MemoryStreams::of(memory, self.persona_id, streams.activity));
        let (withheld, sources): (Vec<_>, Vec<_>) =
            Self::view_sources(streams, memory_streams.as_ref()).into_iter().partition(|source| shed.contains(&source.name()));
        let activity = streams.activity;
        self.views.with_mut(activity, |held| {
            let Some(view) = held.as_mut() else { return Ok(None) };
            let cached = view.cached(&cost, &sources, pricing);
            let action = Start::priced(&cached.situation);
            let situation = &cached.situation;
            let (from, predicted) = match action {
                Action::Keep => return Ok(None),
                Action::Collapse { from } => (from, situation.priced(from)),
                Action::Fit => (0, situation.priced(0)),
            };
            let lowered = cached.lowered(action);
            let relaid = view.relay(&cost, &sources, &lowered)?;
            view.withhold(&withheld);
            continuum_base::probe!(
                class = "delib.view.cache",
                persona = %self.persona_name,
                action = ?action,
                from,
                lowered = lowered.len(),
                held_tokens = situation.held(),
                allowed = pricing.allowed,
                predicted_frees = predicted.frees,
                predicted_reprefills = predicted.reprefills,
                relaid_from = situation.relaid_from,
                kept_blocks = relaid.kept_blocks,
                epoch = relaid.start.epoch,
                start_chars = relaid.start.chars,
                hold = ?pricing.hold,
                life = ?pricing.life,
                "her view collapsed what she stopped using from one cut, every block before it laid down again as the \
                 engine holds it"
            );
            if let Some(memory) = memory {
                memory.keep_view(activity, held.as_ref());
            }
            Ok(Some(Self::render(held.as_ref())))
        })
    }
}
