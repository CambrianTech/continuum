//! Her view as a cache, each act it fits (CONTINUUM-ENGINE section 6; `continuum_context::view::cache`): the one
//! decision (`continuum_sage::decide::cases::start`) whether her view keeps appending or collapses what she stopped
//! using from one cut, every block before the cut laid down again as the engine holds it. It replaces the eviction
//! rule that started her whole view over from grants (Aiko, the M5, 2026-12-13: a 458k view started at 74,792 tokens,
//! the prefix kept only to message 44). A view over what she may hold still starts from grants (`fit_view`), where each
//! source keeps its newest first.

use std::collections::HashMap;

use continuum_context::view::Pricing;
use continuum_sage::decide::cases::start::{Action, Guard};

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
    ) -> Result<Option<Rendered>, continuum_context::view::GrantMismatch> {
        // Unpriced, nothing is shown worth collapsing in a view that fits: it keeps appending, and her items are never
        // cloned to price them.
        if pricing.hold.is_none() {
            return Ok(None);
        }
        self.relay_view(cost, streams, pricing, shed)
    }

    /// Her view gives way, in this act, to required input the served window cannot hold beside it (`window_budget`,
    /// in estimate tokens), her newest result counted at its least page: collapsed from one cut, oldest first, until
    /// both fit (goal 7: her newest end goes last, and her newest result pages before her view gives way for it). Never a parked turn: the
    /// shortfall is fitted here, in milliseconds, where it was a capacity refusal that waited on a window that could
    /// not change (Soren, the MacBookPro, 2026-12-13: 34,049 > 34,048 at context 34,048, parked).
    pub(in super::super::super) fn fit_beside_required(
        &self,
        prompt: &mut PromptMessages,
        window_budget: usize,
        calibration: super::super::types::PromptCalibration,
        shed: &[&str],
    ) -> Result<(), continuum_context::view::GrantMismatch> {
        let view_len = prompt.grounding_at;
        // Her newest result at its least page: what pages is never a reason for her view to give way.
        let pages = match self.newest_result_claim(prompt) {
            continuum_context::allocation::Newest::Pageable { whole, least } => whole.saturating_sub(least) as usize, // a page larger than its whole saves nothing
            continuum_context::allocation::Newest::Whole(_) | continuum_context::allocation::Newest::Absent => 0,
        };
        let required = prompt.required_tokens().saturating_sub(pages);
        let room = window_budget.saturating_sub(required);
        let view_tokens = calibration.estimate_all(&prompt.history[..view_len]);
        if view_len == 0 || view_tokens <= room {
            return Ok(());
        }
        let pricing = Pricing { allowed: calibration.charge(room), hold: None };
        if let Some(fitted) = self.relay_view(AllocationEstimate(calibration), &prompt.streams, pricing, shed)? {
            continuum_base::probe!(
                class = "delib.view.gave_way",
                persona = %self.persona_name,
                view_tokens,
                fitted_tokens = calibration.estimate_all(fitted.messages()),
                required_tokens = required,
                window_budget,
                "required input the window could not hold beside her view: her view collapsed oldest first in this act"
            );
            prompt.lay_view(view_len, fitted);
        }
        Ok(())
    }

    /// Decide her view against `pricing` and carry the decision out, priced or not (`cache_view`).
    fn relay_view(
        &self,
        cost: AllocationEstimate,
        streams: &Streams,
        pricing: Pricing,
        shed: &[&str],
    ) -> Result<Option<Rendered>, continuum_context::view::GrantMismatch> {
        let memory = self.working_memory.as_deref();
        let memory_streams = memory.map(|memory| MemoryStreams::of(memory, self.persona_id, streams.activity));
        let (withheld, sources): (Vec<_>, Vec<_>) =
            Self::view_sources(streams, memory_streams.as_ref()).into_iter().partition(|source| shed.contains(&source.name()));
        let activity = streams.activity;
        self.views.with_mut(activity, |held| {
            let Some(view) = held.as_mut() else { return Ok(None) };
            let decided_at = std::time::Instant::now();
            let cached = continuum_base::time_sync!("delib.view.cache.price", view.cached(&cost, &sources, pricing))?;
            // Carried to its end here, before anything is sent: one cut, one re-prefill (`Cached::settled`).
            let settled = cached.settled();
            let situation = &cached.situation;
            let (action, predicted) = (settled.action, settled.cost);
            let (from, lowered) = match action {
                Action::Keep => return Ok(None),
                Action::Relay => (situation.relaid_from, HashMap::new()),
                Action::Collapse { from } => (from, cached.lowers(&settled.lowered)),
                Action::Fit => (0, cached.lowers(&settled.lowered)),
            };
            let priced_us = decided_at.elapsed().as_micros();
            let relaid = continuum_base::time_sync!("delib.view.cache.relay", view.relay(&cost, &sources, &lowered))?;
            let decided_us = decided_at.elapsed().as_micros();
            view.withhold(&withheld);
            continuum_base::probe!(
                class = "delib.view.cache",
                persona = %self.persona_name,
                mind = %self.persona_id,
                activity = %streams.activity.0,
                action = ?action,
                from,
                lowered = lowered.len(),
                deeper = settled.lowered.iter().filter(|lowered| lowered.rungs > 1).count(),
                held_tokens = situation.held(),
                relaid_tokens = situation.relaid(),
                predicted_holds = predicted.holds,
                allowed = pricing.allowed,
                predicted_frees = predicted.frees,
                predicted_reprefills = predicted.reprefills,
                relaid_from = situation.relaid_from,
                kept_blocks = relaid.kept_blocks,
                priced_us,
                decided_us,
                epoch = relaid.start.epoch,
                start_chars = relaid.start.chars,
                held_after = view.render().map(|block| continuum_context::cost::Estimate::block(&cost, block)).sum::<usize>(),
                hold = ?pricing.hold.and_then(|hold| hold.at(situation.held())),
                hold_after = ?pricing.hold.and_then(|hold| hold.at(predicted.holds)),
                lines = ?pricing.hold,
                held_acts = situation.acts,
                unmeasured = situation.items.iter().filter(|item| item.guard == Guard::Open && item.hazard.is_none()).count(),
                unmeasured_tokens = situation.items.iter().filter(|item| item.guard == Guard::Open && item.hazard.is_none()).map(|item| u64::from(item.tokens)).sum::<u64>(),
                "her view collapsed from one cut, every block before it laid down again as the engine holds it"
            );
            if let Some(memory) = memory {
                memory.keep_view(activity, held.as_ref());
            }
            Ok(Some(Self::render(held.as_ref())))
        })
    }
}
