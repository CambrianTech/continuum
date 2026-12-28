//! An act's output room: what she may write, as ONE claim of think plus answer, priced against her
//! prompt at its measured density behind the engine's exact count.
//!
//! The live defect this owns (the M5, 2026-11-04 21:31Z-01:09Z, build a95afe3d1, 414 acts): 302
//! acts ended at `max_tokens` exactly, caps of 72-89 tokens while her window less the engine's
//! prompt count left a median 2,517 free (min 1,662). Every cut was reasoning only, so her thought
//! was cut at its first sentence and she looped (83 consecutive cuts). Three causes, each with its
//! owner now: the prompt was charged at its raw estimate while the engine counted 0.83 of it
//! ([`PromptCalibration::charge`], now below the estimate only behind the engine's count); the
//! reply's floor was her answer alone, clipped to what the other floors left ([`reply_claim`], now
//! her think plus answer, refused as the typed `IrreducibleShortfall` when it does not fit); and the
//! think shared `max_tokens` under a fixed 1,024 budget that never applied below a 1,024 cap (now
//! no think budget at all: she thinks until she is done, inside her room).

use super::*;

/// The `max_tokens` a turn's request carries, for the view it is sent with. Pure.
///
/// The two output channels share the room. Her THINK is hers: no budget is sent for it, so it is
/// never cut or closed for her; it ends when she ends it, inside the room. The ANSWER of an act is payload: a tool
/// call carrying a file ends by itself, and its size is the file's, not her past answers'. So an
/// act's cap is the room this view's window physically leaves after its charged prompt, less the
/// one token the strict `prompt + reply < window` admission needs (`serving_guard`, and the
/// request's own `admission`, re-checked against her grant at dispatch); the slot's
/// window grant bounds the KV, and nothing is reserved by the cap. A pass keeps its measured grant.
///
/// Why (the M5, 2026-11-04): an act's cap was her measured reply grant, sized from read-sized
/// acts (Aiko 676-701 tokens, Aris 809, Benchy 518-690 on 31-43k windows), so every write-shaped
/// call arrived truncated (`__malformed_tool_arguments`, finish `length`, 22 since 11:00Z): a
/// downward measurement with no upward test. The reply's claim still sizes her view (the
/// allocation reserves `reserve`); only the request's cap changes, and never below that reserve.
///
/// `window` is already the smaller of her LEASED window and the physical sequence window (her
/// grant never exceeds what one sequence holds, `window_grant::PoolGrants::per_sequence_cap`; off
/// the pool it is the lane's own). The protocol margin is the fork's, not a guess: the engine's
/// count (`/input_tokens`, `handle_count_tokens`) already includes the template's generation
/// prompt and BOS (`tokenize_mixed(.., add_special = true, ..)`), and its admission refuses a
/// sequence that leaves no free cell (`server-context.cpp`: `n_tokens() >= n_ctx`), so the margin
/// is that one cell. The reply's grant is the MINIMUM room to keep, never a second maximum: when
/// the room is below it the act is refused typed ([`ShortRoom`]) and re-rendered, never sent with
/// a cap past either bound (the old `.max(reserve)` sent 80 tokens past a prompt that already
/// overflowed, the M5 2026-11-04).
/// A pass with a measured need carries its grant; one on a node where nothing is measured yet
/// carries the room its prompt leaves, as an act does, once: its landing is the first measurement.
/// The cells the engine keeps free past any prompt (its admission refuses `n_tokens() >= n_ctx`,
/// above): one owner, so the view she is sized to and the request's room count it alike. The view
/// once sized to `window - reserve` and this check to `window - reserve - 1`, so a view that filled
/// her window was always one token short here and parked on an unchanged window for good (Soren on
/// the MacBookPro, 2026-12-12: prompt capacity 34049 > 34048 at context 34048, 0 of 1 completed).
pub(in super::super) const ENGINE_FREE_CELLS: u32 = 1;

pub(super) fn request_allowance(kind: TurnKind, measured: bool, reserve: u32, window: u32, charged_prompt: usize) -> Result<u32, ShortRoom> {
    let reserve = reserve.max(1);
    match (kind, measured) {
        (TurnKind::Pass, true) => Ok(reserve),
        (TurnKind::Act, _) | (TurnKind::Pass, false) => {
            // The prompt is clamped to the window before the cast, so the cast cannot truncate.
            let prompt = charged_prompt.min(window as usize) as u32;
            let room = window.saturating_sub(prompt).saturating_sub(ENGINE_FREE_CELLS);
            match room >= reserve {
                true => Ok(room),
                false => Err(ShortRoom { room, reserve, window, prompt }),
            }
        }
    }
}

/// The room an act's prompt leaves is below the reply's grant: refused, re-rendered, never sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ShortRoom {
    pub(super) room: u32,
    pub(super) reserve: u32,
    pub(super) window: u32,
    pub(super) prompt: u32,
}

impl LlmDeliberationFaculty {
    /// The terms a turn is dispatched under (`DispatchTerms`): the admission it was rendered under
    /// (its window, the grant it was priced against, how its prompt was priced: the engine enforces
    /// all three at dispatch, after any lane wait) and the think's bound inside its cap. With an
    /// act's output-room receipt, which its allocation carries.
    pub(super) fn dispatch_terms(
        &self,
        kind: TurnKind,
        view: &DeliberationPromptView,
        calibration: PromptCalibration,
        (window, lease): (u32, Option<crate::capacity::window_grant::GrantLease>),
        request: &TextGenerationRequest,
    ) -> (crate::ai::types::DispatchTerms, Option<crate::ai::provenance::OutputRoom>) {
        let terms = crate::ai::types::DispatchTerms {
            admission: Some(crate::ai::types::RequestAdmission { window, lease, priced: calibration.admission }),
            // Her thinking is never cut and never closed for her: no think budget is sent, so she
            // thinks until she decides she is done, inside the room her window has. A budget sized
            // from her past thinks held her at a median 536 tokens and forced her to act mid-thought
            // (the M5, 2026-11-09; Joel: "If you cut off thoughts it totally ruins their mind").
            think: crate::ai::types::Think::ModelDefault,
            after: None,
            // said where her request leaves, from her view as it stands then (`generate_for_workspace`)
            privacy: crate::inference::kept_turns::Privacy::Private,
        };
        let Some(cap) = request.max_tokens.filter(|_| kind == TurnKind::Act) else {
            return (terms, None);
        };
        let (density_estimated, density_measured) = calibration.density();
        let room = crate::ai::provenance::OutputRoom {
            model: request.model.clone().unwrap_or_default(), // unwrap_or_default: a request naming no model is the adapter's default, said as empty
            cap,
            reasoning_budget: terms.think.budget().map(|think| think.0),
            need: view.act_room.needed(),
            density_estimated,
            density_measured,
            admission: calibration.admission,
        };
        continuum_base::probe!(
            class = "delib.act.output_room",
            persona = %self.persona_name,
            model = %room.model,
            build = env!("CONTINUUM_BUILD_GIT_SHA"),
            window,
            cap,
            reasoning_budget = room.reasoning_budget.map_or(0, u64::from), // map_or: 0 on the receipt = no bound on the think
            need = room.need.map_or(0, u64::from), // map_or: 0 on the receipt = unmeasured
            density_estimated,
            density_measured,
            admission = ?room.admission,
            "an act's output room as sent: think plus answer in one cap, priced at her measured density"
        );
        (terms, Some(room))
    }

    /// An act whose prompt leaves less room than her reply's grant: refused typed and parked (the
    /// next render sizes against what she has), never sent with a cap past either bound.
    pub(super) fn room_short_refused(
        &self,
        short: ShortRoom,
        readiness: crate::cognition::workspace::CapacityReadiness,
    ) -> Contribution {
        continuum_base::probe!(
            class = "delib.act.room_short",
            persona = %self.persona_name,
            room = short.room,
            reserve = short.reserve,
            window = short.window,
            prompt = short.prompt,
            "her prompt leaves less than her reply's grant: refused, never a cap past her window"
        );
        let error = crate::cognition::workspace::PromptCapacityError {
            required_tokens: (short.prompt as usize).saturating_add(short.reserve as usize).saturating_add(1),
            budget_tokens: short.window as usize,
        };
        self.capacity_short(error, Arc::new(readiness))
    }

    /// A prompt that does not fit her window, never sent: her need goes UP to the orchestrator first. Recorded in the
    /// demand ledger as at least what this prompt required, which wakes the grants publisher at once
    /// (`working_set::record_need`), and her turn parks on her window's readiness, so it resumes on the publisher's
    /// answer: a larger grant, or a fit the start case collapses her view to. Never a give-up the orchestrator does not
    /// hear (Joel, 2026-12-13: "the orchestrator helps adjust/fit to accommodate").
    pub(super) fn capacity_short(
        &self,
        error: crate::cognition::workspace::PromptCapacityError,
        readiness: Arc<crate::cognition::workspace::CapacityReadiness>,
    ) -> Contribution {
        if let Some(reg) = &self.working_set {
            let required = u32::try_from(error.required_tokens).unwrap_or(u32::MAX); // unwrap_or: a requirement past u32 is past every trained context, refused below
            match continuum_context::allocation::NeedWindow::within(required, self.binding.load().trained_context()) {
                Ok(need) => reg.record_need(
                    self.persona_id,
                    crate::cognition::working_set::NeedSample::AtLeast { at_least: need.tokens() },
                    continuum_base::time::EpochMs::now_or_latest().millis(),
                ),
                Err(beyond) => continuum_base::probe!(
                    class = "persona.need.beyond_trained",
                    persona = %self.persona_name,
                    what = "capacity_short",
                    needed = beyond.needed,
                    trained = beyond.trained.get(),
                    "her prompt requires more than the model's trained context: no need recorded"
                ),
            }
        }
        continuum_base::probe!(
            class = "delib.prompt.capacity_short",
            persona = %self.persona_name,
            required_tokens = error.required_tokens,
            budget_tokens = error.budget_tokens,
            "her prompt does not fit her window: her need is reported to the orchestrator and her turn waits on its answer"
        );
        Contribution::prompt_capacity_refused(error).with_capacity_readiness(readiness)
    }

    /// Her grant moved again (or was withdrawn) after one re-render: she parks until it settles.
    pub(super) fn grant_moved_refused(
        &self,
        rendered: u32,
        current: Option<u32>,
        readiness: crate::cognition::workspace::CapacityReadiness,
    ) -> Contribution {
        let error = crate::cognition::workspace::PromptCapacityError {
            required_tokens: rendered as usize,
            budget_tokens: current.map_or(0, |c| c as usize), // map_or: a withdrawn grant holds nothing
        };
        Contribution::prompt_capacity_refused(error).with_capacity_readiness(Arc::new(readiness))
    }

    /// An act refused because her measured output need does not fit her window: never sent, her
    /// need already recorded with her window's floor (`prompt/view.rs`), parked on readiness so the
    /// same window is never retried unchanged.
    pub(super) fn output_room_refused(
        &self,
        short: crate::cognition::workspace::IrreducibleShortfall,
        readiness: Arc<crate::cognition::workspace::CapacityReadiness>,
    ) -> Contribution {
        continuum_base::probe!(
            class = "delib.act.output_shortfall",
            persona = %self.persona_name,
            needed = short.needed,
            window = short.window,
            "her required floors and measured output need do not fit her window: the act is not sent"
        );
        Contribution::output_room_refused(short).with_capacity_readiness(readiness)
    }
}
