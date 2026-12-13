//! The grant of each source at a start ([`start_grants`]), deep as her measured re-reads choose (`crate::depth`).
//! Whether her view keeps appending or collapses is her cache decision (`view/cache.rs`). Moved here from the
//! deliberation faculty, which only renders what the view decides.

use super::Claim;

/// A size as a claim says it: one past 4G is granted the most a claim can say.
/// Each source's grant at a start, and the depth her measured re-reads chose for it, when they decided it.
#[derive(Debug, Clone, PartialEq)]
pub struct StartGrants {
    /// One per claim, in the claims' order.
    pub grants: Vec<usize>,
    pub depth: Option<StartDepth>,
}

/// A start her measured re-reads sized (`crate::depth::choose`).
#[derive(Debug, Clone, PartialEq)]
pub struct StartDepth {
    /// The growing start the lowered grants hold.
    pub start: usize,
    /// The amortization's half it replaced.
    pub half: usize,
    pub chosen: crate::depth::Chosen,
}

fn clamp_u32(size: usize) -> u32 {
    size.min(u32::MAX as usize) as u32 // saturating: a source past 4G is granted the most a claim can say
}

/// Each view source's grant at a turnover, in the allocation's tokens (the unit her view's claims
/// are priced in, the caller's allocation estimate): the start the next epoch re-prefills, leaving a growth reserve for
/// the acts that follow to append into. The view keeps within each grant as her allocation estimate prices what
/// it renders; no grant is converted into characters.
///
/// `available` is what the window's one allocation leaves her view (its sources' grants plus
/// the room no claim took), in the allocation's tokens; `per_act_tokens` what one act of the epoch
/// being replaced appended, in the same tokens (the caller's measured appends). The higher-priority sources (the
/// grounding blocks: identity, tools, policy) start whole at their grant, `grounding` in all;
/// they change least and only supersede. The lowest-priority sources (her conversation,
/// results and thoughts), which grow by appends, start at `growing` and the reserve is what
/// is left. The reserve is derived, not picked: an epoch whose growing sources start at
/// `growing` and reserve `reserve` lives `reserve / per_act` acts (`per_act` = the median an
/// act appended, [`View::appended_per_act`]), so their re-prefill amortizes to
/// `growing * per_act / reserve` per act. Holding that to at most one act's own appends gives
/// `reserve >= growing`: the measured rate cancels, and `growing` is at most half of
/// `available - grounding`. (The grounding's own re-prefill adds `grounding / life` per act
/// on top, the price of keeping it whole.) The reserve must also hold one act's appends, so
/// `growing` is at most `available - grounding - per_act` as well, which binds only when an
/// act appends more than half of what the growing sources may hold. Before the epoch being
/// replaced appended anything (`None`) the first bound stands alone. Both are the derivation's,
/// on every machine: no share learned on one box decides how much of what she read she keeps
/// (a quarter, replayed on M5 captures, collapsed every read but her newest on 2026-10-30,
/// ONE-BUDGET.md slice 6).
///
/// That half is the rule only until her re-reads are measured: then each growing source whose
/// items are acts starts at the depth `crate::depth::choose` picks, keeping an item
/// whole exactly when collapsing it would cost more in expected re-reads than it saves in
/// turnover misses (the M5 captures, 2026-11-06: on misses alone, Aiko's best start was 23.9k
/// tokens to the half's 62.6k).
///
/// The one plan's grants are shared by arithmetic, never a second allocation
/// (`allocation::start_shares`): a higher-priority source starts at its whole grant, in priority
/// order, and the lowest priority shares what is left in proportion to what each lacks. The newest end is never cut: a source keeps its newest items whole
/// and collapses its oldest first, at the start only ([`View::turn_over`]).
pub fn start_grants(
    claims: &[Claim],
    plan: &crate::flex::FlexAllocation,
    available: usize,
    per_act: Option<usize>,
    hold: crate::depth::Hold,
) -> Result<StartGrants, crate::allocation::StartRefused> {
    let grants: Vec<Option<&crate::flex::SourceAllocation>> = claims
        .iter()
        .map(|claim| plan.allocations.iter().find(|a| a.source_id == format!("{}{}", crate::allocation::id::VIEW, claim.source)))
        .collect();
    // the lowest priority shares what is left; every source above it is grounding
    let Some(lowest) = claims.iter().map(|claim| claim.priority).min() else {
        // no claims: nothing to grant
        return Ok(StartGrants { grants: Vec::new(), depth: None });
    };
    let grounding: usize = claims
        .iter()
        .zip(&grants)
        .filter(|(claim, _)| claim.priority > lowest)
        .filter_map(|(_, grant)| grant.map(|a| a.allocated_tokens as usize))
        .sum::<usize>()
        .min(available);
    let growable = available - grounding;
    // An act that appended more than the growing sources can hold at all cannot be reserved
    // for at any start, and subtracting it started them at zero: every item collapsed, her
    // newest end with them. A re-home back into a 160-turn room measured 331,230 tokens
    // appended in one act against a 20,693 grant, and her view rendered empty
    // (`provider_context_feedback_bounds_replay_and_scales_next_turn`, 2026-10-23). Such an
    // epoch turns over on the next act whatever its start, so a reserve held for its growth is
    // never used: it starts with the whole growable room. Halved, a 5,204-token start held 1,887
    // chars and her history rendered empty after a scaled calibration
    // (a_scaled_calibration_after_turnovers).
    // `reserve >= growing` with `growing + reserve = growable`: half, from the amortization.
    let growing = match per_act {
        Some(tokens) if tokens >= growable => growable,
        Some(tokens) => (growable / 2).min(growable - tokens),
        // No act measured yet: the half bound alone.
        None => growable / 2,
    };
    // The newest end is never collapsed by the growth reserve (goal 7): halved, a 5,204-token
    // growable start converted to 1,885 chars, less than her one newest turn of 2,040, so her
    // history rendered empty after a scaled calibration (a_scaled_calibration_after_turnovers).
    // The start covers each growing source's newest item whole when the growable room can, at
    // its own price (`Claim::newest`).
    let newest: usize = claims
        .iter()
        .zip(&grants)
        .filter(|(claim, grant)| claim.priority == lowest && grant.is_some())
        .map(|(claim, _)| claim.newest)
        .sum();
    let growing = growing.max(newest.min(growable));
    // Each source's share of the start: arithmetic on the one plan's grants, never a second
    // allocation (`crate::allocation::start_shares`). A REQUIRED floor (her view's
    // collapsed minimum on an act) is never shared away: the start holds every one of them.
    // Each growing source carries its newest item's cost, so the room raised above for it reaches
    // it whatever the shares (`StartSource::newest`).
    let mut sources: Vec<crate::allocation::StartSource> = claims
        .iter()
        .zip(&grants)
        .map(|(claim, grant)| {
            let (floor, max, required, newest) = grant.map_or((0, 0, false, 0), |a| {
                let newest = if claim.priority == lowest { clamp_u32(claim.newest) } else { 0 };
                (a.requested_floor, a.allocated_tokens, a.required, newest)
            }); // map_or: a source the window granted nothing starts collapsed
            crate::allocation::StartSource { priority: claim.priority, fixed: claim.priority > lowest, required, floor, grant: max, newest }
        })
        .collect();
    // The start holds the required floors when the room the plan gave it can (raised toward them,
    // never past `available`: required means refuse if underfunded, never mint budget, Codex on
    // #5779). An underfunded floor or required floors past the room are the typed `StartRefused`,
    // carried to the turn's capacity refusal by the caller.
    let required_floors: usize = sources.iter().filter(|s| s.required).map(|s| s.floor as usize).sum();
    let share = |growing: usize, sources: &[crate::allocation::StartSource]| {
        let start = (grounding + growing).max(required_floors).min(available);
        crate::allocation::start_shares(clamp_u32(start), sources)
    };
    let mut shares = share(growing, &sources)?;
    let mut depth = None;
    // How deep the start collapses, from her measured re-reads and growth
    // (`crate::depth`): each growing source's share where the measurement decides it,
    // the half above where it does not. Every size is already in the allocation's tokens.
    let growing_at: Vec<usize> = (0..claims.len()).filter(|&index| claims[index].priority == lowest && grants[index].is_some()).collect();
    let weighed: Vec<crate::depth::Growing<'_>> = growing_at.iter().map(|&index| claims[index].growing(shares[index] as usize)).collect();
    let room = crate::depth::Room { growable, per_act, hold };
    if let crate::depth::Depth::Chosen(chosen) = crate::depth::choose(room, &weighed) {
        // The growing start is what the lowered grants hold, never the depth's own sum: that sum
        // prices her newest item rounded, so it can fall a token under it.
        let mut start = 0usize;
        for (&index, &chosen_share) in growing_at.iter().zip(&chosen.shares) {
            let source = &mut sources[index];
            source.grant = depth_grant(chosen_share, source);
            start += source.grant as usize;
        }
        shares = share(start.min(growable), &sources)?;
        depth = Some(StartDepth { start, half: growing, chosen });
    }
    let grants: Vec<usize> = claims
        .iter()
        .zip(&grants)
        .zip(&shares)
        .map(|((claim, grant), &share)| match grant {
            // Granted all it asked: the start renders it whole.
            Some(a) if share >= a.requested_max => claim.full,
            // The share itself: the view keeps within it as her allocation estimate prices each item.
            Some(_) => share as usize,
            None => 0,
        })
        .collect();
    Ok(StartGrants { grants, depth })
}

/// How a measured depth lowers one growing source's grant: to the share it chose, never below its
/// floor or her newest item whole (the depth prices that item rounded, `StartSource::newest` ceiled;
/// goal 7), and never above the grant the plan gave it.
fn depth_grant(chosen_share: usize, source: &crate::allocation::StartSource) -> u32 {
    clamp_u32(chosen_share).max(source.floor).max(source.newest).min(source.grant)
}


#[cfg(test)]
mod tests {
    use super::*;

    /// One growing source, priced in the allocation's tokens (her view's allocation estimate), whose one older item
    /// is measured as never asked for again, so the depth collapses it and starts the source at its
    /// base: her 1-token floor with her 6-token newest item whole.
    fn depth_one_token_under_her_newest() -> (Vec<crate::view::Claim>, crate::flex::FlexAllocation) {
        use crate::depth::Collapsible;
        use crate::rereads::{Hazard, Tally};
        let claim = crate::view::Claim {
            source: "results".to_owned(),
            priority: 0,
            floor: 1,
            full: 10,
            newest: 6,
            logged: 0,
            held: 0,
            instrumented: true,
            collapsible: vec![Collapsible { whole: 4, saves: 4, age: 1, hazard: Hazard::Measured { tally: Tally { exposure: 1_000.0, events: 0.0 }, prior: 1.0 } }],
        };
        let grant = crate::flex::SourceAllocation {
            source_id: format!("{}results", crate::allocation::id::VIEW),
            allocated_tokens: 10,
            requested_floor: 1,
            requested_min: 1,
            requested_max: 10,
            required: false,
            state: crate::flex::AllocationState::Satisfied,
        };
        let plan = crate::flex::FlexAllocation { allocations: vec![grant], unallocated: 0, escalation_needed: false };
        (vec![claim], plan)
    }

    // what this catches: #5807's failure again, through the measured depth: her newest turn collapsed
    // by a char (`reply_priority_grows_the_reply_not_at_history_or_required_input`, 2026-11-06). The
    // depth priced her newest item in rounded tokens (chars times an average) and `StartSource::newest`
    // in ceiled ones, so a depth that lowered her grant, or sized her start, to its own sum started her
    // a token under her newest item whole. Priced by her allocation estimate both are one number; the depth's lowered
    // grant still never falls under it.
    #[test]
    fn a_measured_depth_never_starts_her_under_her_newest_item() {
        let (claims, plan) = depth_one_token_under_her_newest();
        let grants = start_grants(&claims, &plan, 100, Some(1), crate::depth::Hold::Unpriced).expect("an optional source is never refused").grants; // JUSTIFIED: test fixture
        assert!(grants[0] >= claims[0].newest, "her newest item whole: granted {} of {} tokens", grants[0], claims[0].newest);
        // The lowered grant itself, at the fixture's tokens: the depth chose 5, her newest needs 6.
        let source = crate::allocation::StartSource { priority: 0, fixed: false, required: false, floor: 1, grant: 10, newest: 6 };
        assert_eq!(depth_grant(5, &source), 6, "never below her newest item");
        assert_eq!(depth_grant(0, &crate::allocation::StartSource { floor: 7, ..source }), 7, "never below its floor");
        assert_eq!(depth_grant(40, &source), 10, "never above the plan's grant");
    }
}
