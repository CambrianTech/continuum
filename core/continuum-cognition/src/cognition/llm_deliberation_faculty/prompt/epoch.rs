//! Her context view across acts ([`continuum_context::view::View`]): her conversation, her
//! actions, her standing blocks and her thoughts, as one epoch that only appends.
//!
//! Every act appends the items that changed, so the engine reuses the previous prompt whole
//! and prefills only what is new (replayed on the M5's captures, 2026-10-21: mean prefill
//! per act 70,296 -> 27,815 chars for Aiko, 51,505 -> 15,998 for Aris; continuum-context
//! `examples/replay.rs`). When the epoch outgrows what the window grants her history, it
//! turns over ([`LlmDeliberationFaculty::fit_view`]): the one flexbox grants each source a
//! budget between its pointers and its whole, and the view keeps each source's newest items
//! whole and collapses the older ones. That is the only place anything collapses; nothing is
//! cut in the middle of an epoch.
//!
//! The prompt assembly calls two things: [`LlmDeliberationFaculty::place_view`] to lead the
//! history with the view, and [`LlmDeliberationFaculty::fit_view`] once the window's
//! allocation has granted the history its budget.

use continuum_context::cost::Estimate as _;
use continuum_context::source::Source;
use continuum_context::view::{Claim, View};

mod allocation_estimate;
mod cache;
pub(in super::super) use allocation_estimate::AllocationEstimate;

use super::*;
use crate::cognition::context_streams::{ContextMessage, MemoryStreams};

/// The prefix of a view source's claim id in the window's one allocation.
const VIEW_CLAIM: &str = continuum_context::allocation::id::VIEW;

/// What fitting her view decided: whether a start funded her head's next epoch. What her view lacked
/// past its grant is collapsed at the next start, never her need (`allocation::need`).
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct ViewFitted {
    pub(in super::super) head_funded: bool,
}

/// Her view as rendered into a prompt, with what in it is hers alone read in the same pass (`Hers::of`). Its messages
/// enter a prompt only by [`PromptMessages::lay_view`], which takes both.
pub(in super::super) struct Rendered {
    messages: Vec<ChatMessage>,
    hers: super::private_capture::Hers,
}

impl Rendered {
    pub(in super::super) fn messages(&self) -> &[ChatMessage] {
        &self.messages
    }

    pub(in super::super) fn into_parts(self) -> (Vec<ChatMessage>, super::private_capture::Hers) {
        (self.messages, self.hers)
    }
}

/// Where her view sits in this act's history: its leading `len` messages, and whether this
/// act started it.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct ViewPlacement {
    len: usize,
    started: bool,
}

impl ViewPlacement {
    /// How many leading messages of the history are her view.
    pub(in super::super) fn len(&self) -> usize {
        self.len
    }

}

impl LlmDeliberationFaculty {
    /// Lead `prompt.history` with her view, advanced by this act. What follows it (standing
    /// grounding, facts, the clock) is this act's fresh tail.
    pub(in super::super) fn place_view(&self, prompt: &mut PromptMessages, reads: Option<u32>) -> ViewPlacement {
        let (rendered, started) = self.advance_view(&prompt.streams, reads);
        let len = rendered.messages().len();
        prompt.lay_view(0, rendered);
        ViewPlacement { len, started }
    }

    /// How many leading messages of her view in `activity` are its settled front: what her next start renders
    /// again (`View::settled_front`); none before her view starts.
    pub(in super::super) fn view_settled(&self, activity: continuum_persona_engine::protocol::ActivityId) -> usize {
        self.views.with(activity, |held| match held {
            Some(view) => view.settled_front(),
            None => 0,
        })
    }

    /// The cache decision `prompt` carries (`View::decided`): the messages that are served history it laid down
    /// again, and where what arrived since begins. `None` before her view starts and when her epoch carries none.
    pub(in super::super) fn view_decided(&self, activity: continuum_persona_engine::protocol::ActivityId, prompt: &DeliberationPromptView) -> Option<continuum_context::view::Decided> {
        self.views.with(activity, |held| held.as_ref()?.decided(prompt.refit.view_len))
    }

    /// The feedback `prompt` shows her, placed (`View::attributed`). `None` before her view starts.
    pub(in super::super) fn view_attributed(&self, activity: continuum_persona_engine::protocol::ActivityId, prompt: &DeliberationPromptView) -> Option<continuum_context::view::Attributed> {
        self.views.with(activity, |held| Some(held.as_ref()?.attributed(prompt.refit.view_len)))
    }

    /// What `prompt` shows her for the first time (`View::shown`): her view's blocks the engine never served, then
    /// her act's tail as sent. `None` before her view starts.
    pub(in super::super) fn view_shown(&self, activity: continuum_persona_engine::protocol::ActivityId, prompt: &DeliberationPromptView) -> Option<continuum_context::view::Shown> {
        self.views.with(activity, |held| {
            let view = held.as_ref()?;
            let mut shown = view.shown(prompt.refit.view_len);
            let start = prompt.refit.grounding_at.min(prompt.messages.len());
            for (at, (judged, exact)) in prompt.sent_tail().into_iter().enumerate() {
                shown.tail(start + at, judged, exact);
            }
            Some(shown)
        })
    }

    /// Her view's sources as claims in the window's one allocation, each `view/<source>`, priced by
    /// the view's own claims ([`continuum_context::view::claims`]) at `cost`, the allocation estimate her view
    /// starts by ([`AllocationEstimate`]): floor = the source folded or collapsed, want = the source whole
    /// (a stored body at its measured size), at the source's priority. There is no separate
    /// history claim for the view, so the allocation that weighs her reply also decides, once, how
    /// much of her context she reads, in the very prices the start keeps within.
    /// Everything her live view's epoch holds in the engine, charged (`View::held_total`): the one figure the price
    /// reads for what a turnover releases. Before her first view there is none, and none is held.
    pub(in super::super) fn view_held(&self, activity: continuum_persona_engine::protocol::ActivityId, cost: AllocationEstimate) -> u32 {
        self.views.with(activity, |view| match view {
            Some(view) => Self::clamp_u32(view.held_total(&cost)),
            None => 0,
        })
    }

    /// Whether this act goes on with the prompt her view was last sent in: it still waits for its answer
    /// (`View::unanswered`), and the engine says it holds blocks of hers in this activity. What her view remembers is not
    /// that evidence (Codex on #6629): over a restart that could not restore her, or in an engine that never saw her, the
    /// same prompt would be read whole again, so it is priced as any new one.
    pub(in super::super) fn goes_on(&self, activity: continuum_persona_engine::protocol::ActivityId, room: uuid::Uuid) -> bool {
        let stream = continuum_base::mind_room::Stream::of(self.persona_id, room);
        let held = crate::inference::applied_basis::of(stream.id()) != crate::inference::applied_basis::Applied::Unobserved;
        held && self.views.with(activity, |view| view.is_some_and(continuum_context::view::View::unanswered))
    }

    pub(in super::super) fn view_claims(&self, streams: &Streams, cost: AllocationEstimate) -> Vec<continuum_context::allocation::ViewClaim> {
        let memory = self.working_memory.as_deref();
        let memory_streams = memory.map(|memory| MemoryStreams::of(memory, self.persona_id, streams.activity));
        let sources = Self::view_sources(streams, memory_streams.as_ref());
        // Her live view knows her re-read rates; before her first view there are none.
        let claims = match self.views.with(streams.activity, |view| view.map(|view| view.claims(&cost, &sources))) {
            Some(claims) => claims,
            None => continuum_context::view::claims(&cost, &sources),
        };
        claims
            .into_iter()
            .zip(&sources)
            .map(|(claim, source)| {
                // What her live epoch already holds is computed once and resident: it is the
                // claim's flex basis, topped up before any other claim grows, so the act's other
                // wants never take back what a re-prefill would cost. Never its floor: a window that
                // cannot hold it turns the epoch over, never refuses her turn.
                let held = claim.floor.max(claim.held);
                continuum_context::allocation::ViewClaim {
                claim: continuum_context::flex::FlexClaim {
                    source_id: format!("{VIEW_CLAIM}{}", claim.source),
                    priority: claim.weight(),
                    floor_tokens: Self::clamp_u32(claim.floor),
                    min_tokens: Self::clamp_u32(held),
                    max_tokens: Self::clamp_u32(claim.full.max(claim.held)),
                    required: source.required(),
                },
                consumer: source.consumer(),
                // Her conversation's turn that arrived during this act, at this act's price.
                arrived: if claim.source == crate::cognition::context_streams::conversation::NAME {
                    streams.conversation.arrived().map_or(0, |message| Self::clamp_u32(cost.block(&message))) // map_or: no turn arrived during this act
                } else {
                    0
                },
            }
            })
            .collect()
    }

    /// What her live view's collapses took away, at `cost` (the allocation estimate, so in the
    /// allocation's tokens): added to her view as rendered, it is what she holds at full detail
    /// (`View::collapsed_growth`). Her demand is measured from that, never from a render her last
    /// grant collapsed. `None`: no live view yet, so nothing collapsed.
    pub(in super::super) fn view_collapsed_growth(&self, streams: &Streams, cost: AllocationEstimate) -> Option<usize> {
        let memory = self.working_memory.as_deref();
        let memory_streams = memory.map(|memory| MemoryStreams::of(memory, self.persona_id, streams.activity));
        let sources = Self::view_sources(streams, memory_streams.as_ref());
        self.views.with(streams.activity, |view| view.map(|view| view.collapsed_growth(&cost, &sources)))
    }

    /// Keep her view within what the window's one allocation granted its sources, plus `room`
    /// (what no claim took beyond the reply's runaway headroom). While the epoch fits that it
    /// only appends. When it outgrows them a new epoch starts, sized by [`start_grants`] to
    /// leave a growth reserve, so the next acts append instead of turning over again.
    ///
    /// Measured on the M5, 2026-10-21: sized to the 30 s latency target, Aiko's epoch started
    /// at 6,956 of 86,233 tokens and collapsed 40 items (18:20Z), the starvation the view
    /// exists to end. Measured again 2026-10-23: a source granted all it wants restarted
    /// whole, so the start filled its grant; in a room whose window slides, the next act
    /// kept the scrolled-out turns, appended the new ones and turned over again, every act
    /// (Atlas in 11c1a7ac: starts of ~259k chars, 1,902 tokens of room, ~9.4k chars appended
    /// per act; 3-11% of consecutive prompts shared).
    ///
    /// Returns whether a start in this act funded `head_growth` (what her head's next epoch adds, charged),
    /// taken from the start's room beside every required floor, so the next head can be adopted.
    pub(in super::super) fn fit_view(
        &self,
        prompt: &mut PromptMessages,
        view: ViewPlacement,
        act: &continuum_context::allocation::ActPlan,
        calibration: super::types::PromptCalibration,
        head_growth: usize,
    ) -> Result<ViewFitted, ViewSizing> {
        let kept = || Ok(ViewFitted { head_funded: false });
        if view.len == 0 {
            return kept();
        }
        let room = act.room() as usize;
        // A start the plan did not fund (`StartRefused`) is carried out typed: the view's closure
        // contract answers grants only, so the cause is held here and returned in place of the
        // mismatch the empty answer raises.
        let refused: std::cell::Cell<Option<continuum_context::allocation::StartRefused>> = std::cell::Cell::new(None);
        let typed = |mismatch: continuum_context::view::GrantMismatch| match refused.take() {
            Some(start) => ViewSizing::Start(start),
            None => ViewSizing::Mismatch(mismatch),
        };
        // In the allocation's unit: grants and room are charged tokens (`calibration.charge`),
        // so the view is charged too. Compared raw, a view near its grant passed here and the
        // final fit, which converts its budget back to raw, cut 96-99 of its oldest messages
        // from the front with no turnover (Benchy, the M5, 2026-10-23: a head clip, goal 7).
        // Her view's allocation estimate: each block as this prompt is priced, the unit of every grant.
        let cost = AllocationEstimate(calibration);
        let view_tokens = calibration.charge(calibration.estimate_all(&prompt.history[..view.len]));
        let granted = act.view_granted() as usize;
        // The epoch keeps appending into window no claim took: its rendering carries the
        // versions it superseded, which no claim counts, so measured against its grants alone
        // it read as over with 74k of the window unallocated (Atlas, the M5, 2026-10-22).
        // What the epoch being replaced appended per act: the growth the next one reserves.
        let (appended_per_act, view_chars) = self
            .views
            .with(prompt.streams.activity, |view| view.map_or((None, 0), |view| (view.appended_per_act(), view.chars()))); // map_or: no view yet, nothing appended
        // One act's measured appends, priced at this view's own tokens per character.
        let next_act_tokens = appended_per_act.map(|chars| (chars as u64 * view_tokens as u64).div_ceil(view_chars.max(1) as u64) as usize);
        // An allocator that answered for the wrong number of sources refuses the turn: the held
        // view stays as state, but a prompt built on a broken contract is never sent (Codex on #5564).
        // A start is sized from the same one plan as if the reply held its whole want
        // (`ActPlan::start_room`), so a pass and the act after it start her view alike; whether
        // this act keeps or turns over is judged against what this act was granted.
        // A start funds her head's next epoch from its room only while every required floor still
        // fits beside it; else the head keeps its levels and the start keeps its room.
        let required_floors: usize = act.plan.allocations.iter().filter(|a| a.required && a.source_id.starts_with(VIEW_CLAIM)).map(|a| a.requested_floor as usize).sum();
        let room_all = act.start_room() as usize;
        let funds_head = room_all >= head_growth.saturating_add(required_floors);
        let start_room = if funds_head { room_all - head_growth } else { room_all };
        // What holding costs her every act, at the context her view holds (her act-time lines): her
        // working memory is a cache, so what she stopped using is evicted when holding it costs more.
        let hold = continuum_context::depth::Hold::of(&act.price, view_tokens, next_act_tokens);
        let sized = |claims: &[Claim]| match continuum_context::view::start_grants(claims, &act.plan, start_room, next_act_tokens, hold) {
            // Test seam (Codex on #5564): an allocator answering for one fewer source than asked, so a
            // test drives the real prompt and contribute boundary with a mismatch.
            Ok(continuum_context::view::StartGrants { grants, depth }) => {
                if let Some(depth) = depth {
                    continuum_base::probe!(
                        class = "delib.view.depth",
                        start_tokens = depth.start,
                        chosen_tokens = depth.chosen.start,
                        half_tokens = depth.half,
                        kept_items = depth.chosen.kept,
                        collapsed_items = depth.chosen.collapsed,
                        miss_per_act = depth.chosen.miss_per_act,
                        rereads_per_act = depth.chosen.rereads_per_act,
                        reread_tokens_per_act = depth.chosen.reread_per_act,
                        "her start collapses to the depth her measured re-reads and growth choose"
                    );
                }
                #[cfg(test)]
                let grants = {
                    let mut grants = grants;
                    if SHORT_GRANTS.with(std::cell::Cell::get) {
                        grants.pop();
                    }
                    grants
                };
                grants
            }
            Err(start) => {
                let (needed, had) = start.needed_and_had();
                continuum_base::probe!(
                    class = "delib.view.start_refused",
                    required_tokens = needed,
                    start_tokens = had,
                    "a view start whose required floors the plan did not fund: refused typed, never a floor dropped or budget minted"
                );
                refused.set(Some(start));
                Vec::new()
            }
        };
        let allowed = granted + room;
        // NO GRANT, NO DECISION: a turn sized before her served window is known allows her view nothing; a start
        // against it emptied her view and the next act re-appended every item her sources hold (~2,000 items, 20-56M
        // chars on the M5, 2026-11-02). Her held view is kept.
        if allowed == 0 {
            return kept();
        }
        let shed = act.shed_view_sources();
        if view_tokens > allowed {
            // Admission before an overflow: redo this act's append within what the act granted her view, an arrival
            // too large for it reduced to its outline or pointer (`View::readmit`). An act that started the view has
            // nothing to redo.
            if !view.started {
                if let Some(admitted) = self.admit_view(cost, &prompt.streams, allowed) {
                    let admitted_tokens = calibration.charge(calibration.estimate_all(admitted.messages()));
                    if admitted_tokens <= allowed {
                        continuum_base::probe!(
                            class = "delib.view.admitted",
                            persona = %self.persona_name,
                            view_tokens,
                            admitted_tokens,
                            granted,
                            room,
                            "an arrival too large for what the act granted her view came in reduced; \
                             the epoch keeps appending instead of turning over"
                        );
                        prompt.lay_view(view.len, admitted);
                        return kept();
                    }
                }
            }
        } else if act.price == continuum_context::price::ContextPrice::Sent {
            return kept(); // it goes on with the prompt it sent: nothing already sent is ever moved
        } else {
            // A view that fits is her cache: keep appending, or collapse what she stopped using from one cut once
            // holding it has paid for the cut's re-prefill (`epoch/cache.rs`).
            // By the context held, never the one rate at what she holds now: a cut is priced at the context it leaves.
            let hold = continuum_context::depth::Hold::by_context(&act.price, next_act_tokens);
            let pricing = continuum_context::view::Pricing { allowed, hold };
            if let Some(relaid) = self.cache_view(cost, &prompt.streams, pricing, &shed).map_err(&typed)? {
                prompt.lay_view(view.len, relaid);
                return Ok(ViewFitted { head_funded: funds_head && view.started });
            }
            // A view that fits never starts over to give a collapsed item back: what she asks for again arrives whole
            // at her tail (`rereads`), and a start her growth forces gives each item the most that fits then. Starting
            // early on a predicted overflow re-prefilled 54,701 tokens to restore 1,195 chars (Atlas, the M5,
            // 2026-12-24 21:16:57Z; the prediction was one act's append, 96,862 chars).
            return kept();
        }
        // A source the allocation could not grant its floor is shed from this epoch: its
        // floor is what it renders collapsed, so starting it anyway put the view over its
        // grant and left the fit to cut it (an atomic standing block, its minimum the whole
        // block, 21,857 tokens on an 8,192 window). Its items wait for a later start that funds it
        // (`View::withhold`), never arriving whole on the next act: Atlas's 287 shed thoughts did
        // (270,351 chars), turning her epoch over every other act (the M5, 2026-11-07).
        // A required source is never shed: it got its floor first, or it is under-provisioned
        // and kept anyway, so the view runs over its grant and the turn is refused
        // (`budget_fault` / `capacity_error`, view.rs), never sent without it.
        // (`escalation_needed` is only probed; it refuses nothing.)
        let started = self.turn_over_view_with(cost, &prompt.streams, &shed, &sized).map_err(&typed)?;
        prompt.lay_view(view.len, started);
        // Her view re-prefills from here, so a gene set the composer proposed rides this start
        // (`genome_slot`, card c4905d7f): one prefill for both, never one per set change.
        if let Some(genes) = self.genome.adopt_at_start() {
            continuum_base::probe!(class = "genome.select.adopted_at_start", persona = %self.persona_name,
                genes = genes.len() as u64, "her view started: the gene set the composer proposed rides this start's prefill");
        }
        // The act's whole allocation as it decided her view's room: each claim's grant, its min (a view
        // source's held basis) and its max, so a turnover with window to spare names the claim that took it.
        let allocations = act.plan.allocations.iter().map(|a| format!("{}:{}/{}/{}", a.source_id, a.allocated_tokens, a.requested_min, a.requested_max)).collect::<Vec<_>>().join(",");
        continuum_base::probe!(
            class = "delib.view.sized",
            persona = %self.persona_name,
            view_tokens,
            granted,
            room,
            allocations = %allocations,
            appended_per_act = ?appended_per_act, // None: no act yet in the epoch it replaced
            restart = view.started,
            hold = ?hold,
            shed_sources = shed.len(),
            "her view outgrew what the window granted its sources and started a new epoch"
        );
        // Her head changes only where nothing of hers is cached: the act that started her view (the
        // first after a start or restart). A growth turnover keeps the head the engine holds and
        // re-prefills only her view; adopting a new head there recomputed everything (Benchy, the
        // M5, 2026-11-10 21:52Z: her tools changed at a turnover, 0 of 25,228 tokens cached). New
        // verbs ride her tail until then.
        Ok(ViewFitted { head_funded: funds_head && view.started })
    }

    /// Append this act's changes to her view and return its messages, and whether this act
    /// started the view (the first act after a start or a restart renders it whole, for the
    /// caller to size).
    fn advance_view(&self, streams: &Streams, reads: Option<u32>) -> (Rendered, bool) {
        let memory = self.working_memory.as_deref();
        let memory_streams = memory.map(|memory| MemoryStreams::of(memory, self.persona_id, streams.activity));
        let sources = Self::view_sources(streams, memory_streams.as_ref());
        let activity = streams.activity;
        self.views.with_mut(activity, |held| {
        // A restart resumes the view her checkpoint kept, the same bytes the engine's saved
        // page holds, instead of starting a new epoch cold.
        if held.is_none() {
            *held = memory.and_then(|memory| memory.take_view(activity));
        }
        let started = held.is_none();
        if let Some(view) = held.as_mut() {
            // the tail her last act handed the engine and never got answered is hers first, in the order it was sent:
            // what arrived since lands after it, so the engine resumes where it stopped. One she could not read in an
            // act is offered again instead, sized by what she can
            let released = view.release_unreadable(reads, &AllocationEstimate::uncalibrated());
            let held_tail = view.hold_offered();
            if released.is_some() || held_tail.is_some() {
                continuum_base::probe!(class = "delib.view.offered_resumed", persona = %self.persona_name, epoch = view.epoch_id(),
                    held_items = ?held_tail.as_ref().map(|held| held.items), held_chars = ?held_tail.as_ref().map(|held| held.chars),
                    released_tokens = ?released, reads = ?reads,
                    "her last act's tail was sent and never answered: held as sent, so this act extends that prompt, or let go to be shown as a page");
            }
            let advance = view.advance(&sources);
            // What the engine holds of her view going into this act: all but this act's appends.
            let (held_events, events) = view.held_events();
            continuum_base::probe!(
                class = "delib.view.advance",
                persona = %self.persona_name,
                epoch = view.epoch_id(),
                held_events = held_events,
                events = events,
                appended_items = advance.items,
                appended_chars = advance.chars,
                view_chars = view.chars(),
                superseded_chars = view.superseded_chars(),
                by_source = %view
                    .last_advance_by_source()
                    .iter()
                    .map(|s| format!("{}:{}/{}", s.source, s.items, s.chars))
                    .collect::<Vec<_>>()
                    .join(","),
                "her view appended this act's changes; the prompt before them is unchanged"
            );
        } else {
            let whole = |claims: &[Claim]| claims.iter().map(|claim| claim.full).collect();
            match View::start(&AllocationEstimate::uncalibrated(), Vec::new(), &sources, whole) {
                Ok((view, _)) => {
                    let view = held.insert(view);
                    self.tool_head_turned_over(activity);
                    if let Some(memory) = memory {
                        memory.reclaim_ended_notices();
                        // What this start folded leaves RAM for her archive.
                        memory.release_folded(self.persona_id, activity, view);
                    }
                }
                Err(mismatch) => continuum_base::probe!(
                    class = "delib.view.refused",
                    persona = %self.persona_name,
                    mismatch = %mismatch,
                    "her view could not start"
                ),
            }
        }
        if let Some(memory) = memory {
            memory.keep_view(activity, held.as_ref());
        }
        (Self::render(held.as_ref()), started)
        })
    }

    /// Redo this act's append to her view within `budget_tokens`, every block priced by her view's
    /// allocation estimate (`cost`), the unit of the budget (the caller re-checks the result in tokens). `None`
    /// when there is no unsent act to redo.
    fn admit_view(&self, cost: AllocationEstimate, streams: &Streams, budget_tokens: usize) -> Option<Rendered> {
        let memory = self.working_memory.as_deref();
        let memory_streams = memory.map(|memory| MemoryStreams::of(memory, self.persona_id, streams.activity));
        let sources = Self::view_sources(streams, memory_streams.as_ref());
        let activity = streams.activity;
        self.views.with_mut(activity, |held| {
        let view = held.as_mut()?;
        // What a start would grant one arrival at most: `start_grants` gives her growing
        // sources at most half of what the view may hold, so an item larger than half of it is
        // reduced by a turnover too. Only such an arrival is reduced here; any other stays
        // whole and the caller turns over, shrinking the oldest (goal 7).
        view.readmit(&cost, &sources, budget_tokens, budget_tokens / 2)?;
        if let Some(memory) = memory {
            memory.keep_view(activity, held.as_ref());
        }
        Some(Self::render(held.as_ref()))
        })
    }

    /// Her act's tail as her view judges it now (`View::judge_tail`), placed in `prompt`'s slots
    /// (`PromptMessages::place_tail`): a repeat of an act whose whole she holds is its repeat block,
    /// an item her view already shows (the same ask, clock line or statement, her act once held) is
    /// not sent again, and her newest result is at its page when the act's allocation `paged` it.
    /// Pure: every render judges afresh (a refit, a moved grant, a turnover), and nothing joins her
    /// view until the prompt is served (`view_served`).
    pub(in super::super) fn judge_tail(&self, prompt: &mut PromptMessages, paged: bool) {
        let mut judged = {
            let tail = &prompt.streams.tail;
            let result = tail.result();
            let level = |item: &continuum_context::source::Item<ContextMessage>| {
                if paged && Some(item.id()) == result { continuum_context::level::Level::Page } else { continuum_context::level::Level::Full }
            };
            let memory = self.working_memory.as_deref();
            let actions = memory.map(|memory| crate::cognition::context_streams::actions::Actions { memory, persona: self.persona_id, activity: prompt.streams.activity });
            // Her earlier acts are what a repeat points at; with no memory she has none.
            let none = crate::cognition::context_streams::tail::Tail::default();
            let history: &dyn Source<ContextMessage> = match &actions {
                Some(actions) => actions,
                None => &none,
            };
            self.views.with(prompt.streams.activity, |view| match view {
                Some(view) => view.judge_tail(tail, history, level),
                // No view placed or none could start: a view that holds nothing judges it.
                None => continuum_context::view::Judged::unheld(tail, level),
            })
        };
        self.without_generated_call(prompt.streams.activity, &mut judged); // in her view already, as her turn
        prompt.place_tail(judged);
    }

    /// Her working-context `block` as her view judges it (an identical block she already holds is
    /// not sent again): the item to send ahead of her framing, or nothing.
    pub(in super::super) fn judge_context(&self, activity: continuum_persona_engine::protocol::ActivityId, block: &str) -> Vec<continuum_context::view::Judged<ContextMessage>> {
        let context = crate::cognition::context_streams::tail::Tail::context(self.persona_id, crate::cognition::context_streams::visibility_in(self.persona_id, Some(activity.0)), block);
        let none = crate::cognition::context_streams::tail::Tail::default();
        self.views.with(activity, |view| match view {
            Some(view) => view.judge_tail(&context, &none, |_| continuum_context::level::Level::Full),
            None => continuum_context::view::Judged::unheld(&context, |_| continuum_context::level::Level::Full),
        })
    }

    /// The prompt built on `view` was served: its tail (what follows her view: her working context,
    /// the clock, the ask, her call and its result) joins her view as her view judged it
    /// ([`View::append_tail`]), only what was sent and in its order, so her next act's prompt is this
    /// one plus what is new and the engine resumes where it stops matching
    /// (`DeliberationPromptView::resumes_at`); then nothing may rewind this act ([`View::sent`]).
    /// Her result's attachments are never held: the next act shows it as text.
    pub(in super::super) fn view_served(&self, activity: continuum_persona_engine::protocol::ActivityId, view: &mut DeliberationPromptView) {
        let _whole = self.working_memory.as_deref().map(|memory| memory.together());
        // an act served without being offered first holds the head it was sent behind now
        if let Some(held) = view.pending_tools.take() {
            self.commit_tools(held);
        }
        self.tools_answered(activity);
        let sent: Vec<_> = view.sent_tail().into_iter().map(|(item, _)| item.clone()).collect();
        let memory = self.working_memory.as_deref();
        self.views.with_mut(activity, |held| {
        let Some(context) = held.as_mut() else {
            return; // no view (none could start): nothing holds the tail
        };
        let appended = context.append_tail(sent);
        context.sent();
        continuum_base::probe!(
            class = "delib.view.tail_kept",
            persona = %self.persona_name,
            epoch = context.epoch_id(),
            items = appended.items,
            chars = appended.chars,
            repeats = appended.repeats,
            "her served tail joined her view as judged: her next prompt extends this one"
        );
        if let Some(memory) = memory {
            memory.keep_view(activity, held.as_ref());
        }
        })
    }

    /// Her prompt is handed to the engine now: its tail as sent is offered to her view (`View::offer_tail`) and kept
    /// with her working memory, so an act that ends unanswered, or a restart, is followed by one extending it. The head
    /// it is sent behind is hers from now too (`offer_tools`): the act that follows asks for the same first bytes.
    /// Head and tail reach her checkpoint as one change (`WorkingMemory::together`): one written meanwhile keeps
    /// both or neither, never a head beside the tail of another (Codex on #6636).
    pub(in super::super) fn view_offered(&self, activity: continuum_persona_engine::protocol::ActivityId, view: &mut DeliberationPromptView) {
        let _whole = self.working_memory.as_deref().map(|memory| memory.together());
        if let Some(head) = view.pending_tools.take() {
            self.offer_tools(head);
        }
        let sent: Vec<_> = view.sent_tail().into_iter().map(|(item, _)| item.clone()).collect();
        self.offer_view(activity, |context| context.offer_tail(sent));
    }

    /// The engine refused her prompt before holding any of it: her next render judges her tail afresh.
    pub(in super::super) fn view_withdrawn(&self, activity: continuum_persona_engine::protocol::ActivityId) {
        let _whole = self.working_memory.as_deref().map(|memory| memory.together());
        self.withdraw_tools(activity);
        self.offer_view(activity, continuum_context::view::View::withdraw_tail);
    }

    fn offer_view(
        &self,
        activity: continuum_persona_engine::protocol::ActivityId,
        change: impl FnOnce(&mut continuum_context::view::View<crate::cognition::context_streams::ContextMessage>),
    ) {
        let memory = self.working_memory.as_deref();
        self.views.with_mut(activity, |held| {
        let Some(context) = held.as_mut() else {
            return; // no view (none could start): nothing holds the tail
        };
        change(context);
        if let Some(memory) = memory {
            memory.keep_view(activity, held.as_ref());
        }
        })
    }

    /// Start a new epoch of her view under `allocate`'s grants, each kept as `cost` prices what it
    /// renders, without the `shed` sources, whose items wait for a later start that funds them
    /// ([`View::withhold`]).
    fn turn_over_view_with(
        &self,
        cost: AllocationEstimate,
        streams: &Streams,
        shed: &[&str],
        allocate: impl FnOnce(&[Claim]) -> Vec<usize>,
    ) -> Result<Rendered, continuum_context::view::GrantMismatch> {
        let memory = self.working_memory.as_deref();
        let memory_streams = memory.map(|memory| MemoryStreams::of(memory, self.persona_id, streams.activity));
        let (withheld, sources): (Vec<_>, Vec<_>) =
            Self::view_sources(streams, memory_streams.as_ref()).into_iter().partition(|source| shed.contains(&source.name()));
        let activity = streams.activity;
        self.views.with_mut(activity, |held| {
        let started = if let Some(view) = held.as_mut() {
            view.turn_over(&cost, Vec::new(), &sources, allocate)
        } else {
            match View::start(&cost, Vec::new(), &sources, allocate) {
                Ok((view, start)) => {
                    *held = Some(view);
                    Ok(start)
                }
                Err(mismatch) => Err(mismatch),
            }
        };
        match started {
            Ok(start) => {
                if let Some(view) = held.as_mut() {
                    view.withhold(&withheld);
                    // What this start folded leaves RAM for her archive: her resident log is
                    // bounded by her view's measured fold edge, once per start.
                    if let Some(memory) = memory {
                        memory.release_folded(self.persona_id, activity, view);
                    }
                }
                continuum_base::probe!(
                    class = "delib.view.turnover",
                    persona = %self.persona_name,
                    epoch = start.epoch,
                    start_chars = start.chars,
                    collapsed_items = start.collapsed,
                    folded_items = start.folded,
                    restored_items = start.restored_items,
                    restored_chars = start.restored_chars,
                    log_kept_chars = start.log_kept_chars,
                    log_folded = start.log_folded,
                    log_dropped_chars = start.log_dropped_chars,
                    "her view started a new epoch: the one re-prefill an epoch costs, collapsed \
                     by the flexbox at its start"
                );
                self.tool_head_turned_over(activity);
                if let Some(memory) = memory {
                    memory.reclaim_ended_notices();
                }
            }
            // The held view stays as state; the turn built on it is refused (Codex on #5564).
            Err(mismatch) => {
                continuum_base::probe!(
                    class = "delib.view.refused",
                    persona = %self.persona_name,
                    mismatch = %mismatch,
                    "her view could not turn over"
                );
                return Err(mismatch);
            }
        }
        if let Some(memory) = memory {
            memory.keep_view(activity, held.as_ref());
        }
        Ok(Self::render(held.as_ref()))
        })
    }

    /// Every source whole, outside her view's state, folded items included: a test fixture's
    /// uncollapsed history. Never her demand: that is her view as rendered plus what its
    /// collapses took away ([`Self::view_collapsed_growth`]), folded navigation excluded.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub(in super::super) fn whole_view(&self, streams: &Streams) -> Vec<ChatMessage> {
        let memory = self.working_memory.as_deref();
        let memory_streams = memory.map(|memory| MemoryStreams::of(memory, self.persona_id, streams.activity));
        let sources = Self::view_sources(streams, memory_streams.as_ref());
        let whole = |claims: &[Claim]| claims.iter().map(|claim| claim.full).collect();
        match View::start(&AllocationEstimate::uncalibrated(), Vec::new(), &sources, whole) {
            Ok((view, _)) => Self::render(Some(&view)).messages,
            Err(mismatch) => {
                continuum_base::probe!(
                    class = "delib.view.refused",
                    persona = %self.persona_name,
                    mismatch = %mismatch,
                    "her whole view could not be rendered for its demand"
                );
                Vec::new()
            }
        }
    }

    /// Her sources in the order handed to her view. Within an epoch the order cannot matter
    /// (every act appends) beyond being the same on every act. At a start her view orders them
    /// by their measured motion (`continuum_context::motion`, `View::start`): the source whose
    /// front never changed leads, so a turnover keeps the prefix up to the first source whose
    /// front changed. This order is only the tie her view keeps among sources it has not yet
    /// measured, a new mind's first start: her grounding blocks by name, her held work, her
    /// actions, her conversation, her thoughts, her tasks, her open views, her notices, the facts.
    ///
    /// It replaced a hand-written split by churn label (standing and board blocks ahead of her
    /// history, the kanban and recall after it): the label guessed per faculty id what motion
    /// now measures per mind (the kanban changed on 30% of turns on the M5, card 5b09111e;
    /// a growing conversation's front changes at nearly every turnover, Benchy 2026-10-24).
    fn view_sources<'a>(
        streams: &'a Streams,
        memory: Option<&'a MemoryStreams<'a>>,
    ) -> Vec<&'a dyn Source<ContextMessage>> {
        let mut sources: Vec<&dyn Source<ContextMessage>> =
            streams.blocks.iter().map(|block| block as &dyn Source<ContextMessage>).collect();
        sources.push(&streams.held);
        sources.extend(memory.map(|m| &m.actions as &dyn Source<ContextMessage>));
        sources.push(&streams.conversation);
        sources.extend(streams.recall.as_ref().map(|recall| recall as &dyn Source<ContextMessage>));
        sources.extend(memory.map(|m| &m.thoughts as &dyn Source<ContextMessage>));
        // A task's state changes within an epoch (running, then its end), so it rides with the
        // sources that change, where her dispatched list rendered before.
        sources.extend(memory.map(|m| &m.tasks as &dyn Source<ContextMessage>));
        sources.extend(memory.map(|m| &m.open_views as &dyn Source<ContextMessage>));
        sources.extend(memory.map(|m| &m.notices as &dyn Source<ContextMessage>));
        // What her situation shows now: appended after everything else an act changed, so the
        // facts stand right before this act's tail (the clock, the ask), never ahead of what she
        // already read.
        sources.push(&streams.facts);
        sources
    }

    /// Her view's messages, and in the same pass under the same hold on it, what among them is hers alone.
    fn render(view: Option<&View<ContextMessage>>) -> Rendered {
        Rendered {
            messages: view.map_or_else(Vec::new, |view| view.render().map(ContextMessage::to_chat).collect()), // map_or_else: no view yet renders nothing
            hers: super::private_capture::Hers::of(view),
        }
    }

    fn clamp_u32(chars: usize) -> u32 {
        u32::try_from(chars).unwrap_or(u32::MAX) // unwrap_or: a source past 4G chars is granted the most a claim can say
    }
}

/// Why her view could not be sized this act: the turn is refused either way, typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) enum ViewSizing {
    /// The allocator answered for a different number of sources than it was asked (a broken
    /// contract: a budget fault).
    Mismatch(continuum_context::view::GrantMismatch),
    /// A start the plan did not fund: a required floor underfunded or past the room (a capacity
    /// refusal, distinct from the reply-only `IrreducibleShortfall`, with which an act proceeds).
    Start(continuum_context::allocation::StartRefused),
}

impl std::fmt::Display for ViewSizing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Mismatch(mismatch) => write!(f, "{mismatch}"),
            Self::Start(start) => write!(f, "her view's start was not funded: {start:?}"),
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Set by a test: [`start_grants`] answers for one fewer source than it was asked.
    pub(in super::super) static SHORT_GRANTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
mod tests;
