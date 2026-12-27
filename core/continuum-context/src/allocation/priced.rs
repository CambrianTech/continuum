//! Context has a price (card 7b7a696a): every token she holds slows every act (her measured
//! [`ActTime`]), so the allocation holds the window where her act's value per second peaks, never
//! simply the whole window it was served. Joel, 2026-11-07: the allocation is "an optimizer too. It
//! sort of searches to fit"; "constants never"; "a mind gets what she needs, never a division".
//!
//! What is maximized: `R(W) = (V(W) - V(least)) / T(W)`, the value her context above her least plan
//! adds per second of her act at a held window `W`: `V` is the search's own value
//! (`Σ priority x ln(1 + tokens shown)`, [`super::search`]) and `T(W)` her measured seconds per act
//! holding `W` less her reply's grant ([`ActTime::seconds`]).
//!
//! The exchange rate between value and seconds is no constant: at the peak `dV/dW = R x dT/dW`, so
//! the rate is `R` itself, her optional context's value per second at the plan she holds
//! (Dinkelbach's form: the peak of `V/T` is the plan maximizing `V - R x T` at that `R`); the one
//! measured quantity it comes from is her act time. Her least plan's value stands in every plan the
//! price can choose and buys nothing it trades, so the rate counts the value above it. Holding `W`
//! instead of a smaller window is a lower price on every token: allocating at the peak's window
//! reproduces the priced optimum up to the levels' steps, so every reader downstream (her view's
//! start, its room, the depth of a turnover) sees one consistent window.
//!
//! What a price choice never does:
//! - extrapolate: it chooses only windows whose held context lies inside the contexts her act time
//!   was measured over ([`ActTime::measured`]); where none does the price says nothing
//!   ([`Priced::OutsideMeasured`]) and the window is planned as before (the dyno on #5822: four in
//!   five priced windows fell below the smallest context ever measured, where the curve is a
//!   clamp, not a measurement);
//! - show what she acts through below its summary ([`Consumer::Actionable`]: her tools, her held
//!   card whole); a pointer stays reachable only through the hard-limit path, a window too small;
//! - price out what she must hold ([`least`]): every hard limit, her held head levels (a head
//!   changed mid-epoch re-prefills her whole prompt), her newest result WHOLE when the window holds it (goal 7; one
//!   that cannot be held whole pages, and past its least page how much one act reads is priced), her
//!   reply's measured need, and what her live view already sent (resident: it costs no prefill). A window no larger than that is the window as before
//!   ([`Priced::WindowBinds`]); an unmeasured act time prices nothing ([`Priced::Unmeasured`]).
//!
//! How it searches: ternary on the held window over the measured part of `[least, window]`, to the
//! token, each probe one plan ([`super::plan_at`]: microseconds; ~2 ms an act). The served window
//! is a candidate too wherever it is measured, so the answer is never below the window as before
//! in value per second there.
//!
//! The same search names her need ([`super::need`]): the window it chose. When the choice is the
//! top of the served window, the peak may lie past it, so the search continues above the window up
//! to the model's trained context (inside the measured contexts): a peak found there is her need,
//! censored by her grant. A window no larger than what she must hold is censored at that least.

use super::{hard_limits, id, plan_at, ActClaims, ActNeed, ActPlan, Consumer, Head, NewestShown, TrainedContext};
use crate::price::{ActTime, ContextPrice};

/// What the time price of context decided for one act.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Priced {
    /// No measured act time: no cost term, the window filled as before (said in her receipt).
    #[default]
    Unmeasured,
    /// Her act goes on with the prompt it sent ([`ContextPrice::Sent`]): the window planned with all her view holds.
    Sent,
    /// What she must hold (every hard limit, her newest result whole, her reply's need, what she
    /// acts through at its summary) already fills the window: nothing to price.
    WindowBinds,
    /// No window the price could hold lies inside the contexts her act time was measured over
    /// (`measured`, prompt tokens): no extrapolation, the window planned as before.
    OutsideMeasured { measured: (u32, u32) },
    /// The window her act holds, where her value per second peaks inside the measured contexts.
    Held {
        /// The window the plan shares (at most the served one).
        held: u32,
        /// Her predicted seconds per act holding it.
        seconds: f64,
        /// Her optional context's value per second at it: the exchange rate.
        value_per_second: f64,
        /// Seconds and value per second holding the whole served window, when that window is
        /// inside the measured contexts.
        at_window: Option<(f64, f64)>,
        measured: (u32, u32),
    },
    /// Her choice sat at the top of the contexts measured, with window above it: this act holds a
    /// window past them (the top plus what her acts add there), so the next choice is made over a range
    /// that includes it.
    Trial { held: u32, measured: (u32, u32) },
}

/// `claims` as a price choice may show them: each actionable head no epoch holds without its
/// pointers ([`Consumer::choosable`]), each actionable view source whole and required. A held
/// head keeps its held levels: they change only at its epoch's start.
fn choosable(claims: &ActClaims) -> ActClaims {
    let head = |head: &Head| match head.held {
        Some(_) => head.clone(),
        None => Head { leveled: head.consumer.choosable(&head.leveled), ..head.clone() },
    };
    let mut priced = claims.clone();
    priced.framing = head(&claims.framing);
    priced.tools = head(&claims.tools);
    for view in priced.view.iter_mut().filter(|view| view.consumer == Consumer::Actionable) {
        view.claim.floor_tokens = view.claim.max_tokens.max(view.claim.floor_tokens);
        view.claim.min_tokens = view.claim.floor_tokens;
        view.claim.required = true;
    }
    priced
}

/// The least window the price may hold: every hard limit (of the choosable claims) with her held
/// head levels in place of her head's hard limits, her newest result as `shown` (whole when the
/// served plan holds it whole, else its least page), and her reply's measured need.
fn least(claims: &ActClaims, shown: NewestShown) -> u32 {
    let held_above = |head: &Head| head.holding().map_or(0, |held| held.cost.saturating_sub(head.leveled.hard_limit())); // map_or: a head no epoch holds adds nothing above its hard limit
    // Her live view's sent content (each source's flex basis above its floor): computed once and
    // resident, so it adds no prefill to her act; a price that held less turned her epoch over and
    // re-prefilled all of it (the M5, 2026-11-10: views granted 7.5k-13.5k of 41k-49k windows, an
    // epoch every second act, her act time measured on those re-prefills priced the window down).
    let view_held = view_sent(claims);
    let rest = hard_limits(claims)
        .saturating_add(held_above(&claims.framing))
        .saturating_add(held_above(&claims.tools))
        .saturating_add(claims.reply.floor_tokens)
        .saturating_add(view_held);
    // Her newest result is held whole whenever the served plan holds it whole (goal 7; that plan is the one owner of
    // whole-or-page). One it pages is her result read on, not her result: past its least page, how much of it one act
    // shows is context like any other, priced. Counted whole here, a too-large result put the floor past the window, so
    // the price said nothing and its page filled the whole served window (the M5, 2026-12-03 13:53Z, Aiko: a
    // 382,313-token result shown as a 246,913-token "first page", a 789,089-char prompt and 230 s of prefill).
    let newest = match shown {
        NewestShown::Page { .. } => claims.newest.least(),
        NewestShown::Whole | NewestShown::Absent => claims.newest.whole(),
    };
    rest.saturating_add(newest)
}

/// `claims` with her view's held basis released to its floors: what a turnover would start from.
fn released(claims: &ActClaims) -> ActClaims {
    let mut released = claims.clone();
    for view in &mut released.view {
        view.claim.min_tokens = view.claim.floor_tokens;
    }
    released.view_held = view_floors(&released.view, |_| true);
    released
}

/// What her live view already sent above the floors her hard limits count (its required sources'): resident in the
/// engine, so holding it adds no prefill. Read from the view's one total, never summed from its claims.
fn view_sent(claims: &ActClaims) -> u32 {
    claims.view_held.saturating_sub(view_floors(&claims.view, |view| view.claim.required))
}

/// The floors of the view sources `counted` selects.
fn view_floors(view: &[crate::allocation::ViewClaim], counted: impl Fn(&crate::allocation::ViewClaim) -> bool) -> u32 {
    view.iter().filter(|view| counted(view)).map(|view| view.claim.floor_tokens).fold(0u32, u32::saturating_add)
}

/// Whether turning her view over to `released` tokens costs her less than holding `held`, over the acts the turnover
/// buys: it shrinks her acts only until her `growth` per act refills the gap, `k` acts, so it pays one whole re-prefill
/// and `k - 1` smaller acts against `k` acts held whole and warm.
fn turnover_is_cheaper(time: &ActTime, held: u32, released: u32, growth: u32) -> bool {
    let gap = held.saturating_sub(released);
    if gap == 0 {
        return false;
    }
    let acts = f64::from(gap.div_ceil(growth.max(1)));
    let (held, released) = (f64::from(held), f64::from(released));
    time.seconds_prefilling(released, released) + (acts - 1.0) * time.seconds(released) < acts * time.seconds(held)
}

/// The context `plan` holds: its window less her reply's grant.
fn held_context(plan: &ActPlan) -> u32 {
    plan.window.saturating_sub(plan.granted(id::REPLY))
}

/// The value her context above her least plan adds per second of her act, for `plan`: `None` when
/// it has no search answer, its held context lies outside the measured contexts, or its predicted
/// seconds are not positive.
fn rate(plan: &ActPlan, least_value: f64, time: &ActTime) -> Option<f64> {
    let value = plan.searched.as_ref()?.value;
    let (low, high) = time.measured();
    let held = held_context(plan);
    if held < low || held > high {
        return None;
    }
    let seconds = time.seconds(f64::from(held));
    (seconds > 0.0).then(|| (value - least_value) / seconds)
}

/// The window in `[low, high]` where `probe`'s rate peaks, by ternary search to within two tokens
/// and then every window left: its rate and plan (`NEG_INFINITY` and `None` when no window there
/// has a rate).
fn peak(low: u32, high: u32, probe: impl Fn(u32) -> (f64, ActPlan)) -> (f64, Option<ActPlan>) {
    let (mut low, mut high) = (low, high);
    while high - low > 2 {
        let third = (high - low) / 3;
        let (m1, m2) = (low + third, high - third);
        if probe(m1).0 < probe(m2).0 {
            low = m1;
        } else {
            high = m2;
        }
    }
    let mut best = (f64::NEG_INFINITY, None);
    for (rate, candidate) in (low..=high).map(&probe) {
        if rate > best.0 {
            best = (rate, Some(candidate));
        }
    }
    best
}

/// The plan of one act: at the window where her value per second peaks within `window`, with her
/// need the window that peak chose ([`ActNeed`]).
pub(super) fn hold(window: u32, claims: ActClaims) -> ActPlan {
    let time = match claims.price {
        ContextPrice::Measured(time) => time,
        ContextPrice::Unmeasured => return plan_at(window, claims),
        ContextPrice::Sent => return ActPlan { priced: Priced::Sent, ..plan_at(window, claims) },
    };
    let trained = claims.trained;
    let priced_claims = choosable(&claims);
    let served = plan_at(window, claims.clone());
    let floor = least(&priced_claims, served.newest_shown());
    if floor >= window {
        // What she must hold fills her grant: her need is at least it.
        let need = ActNeed::at(floor, true, trained).grown(view_sent(&claims), trained);
        return ActPlan { priced: Priced::WindowBinds, need, ..served };
    }
    let measured = time.measured();
    // The windows whose held context can lie inside the measured contexts: at least the smallest
    // measured context, at most the largest plus her reply's whole want.
    let lo = floor.max(measured.0);
    let hi = window.min(measured.1.saturating_add(claims.reply.max_tokens));
    // Outside what was measured the price says nothing, and nothing says fill: her window grows by
    // the same bounded step an upward trial takes (the top measured plus the spread measured, at
    // least her reply's want), never to the whole window at once. Filling it was bounded only by
    // windows being small; given the whole 262,144, two minds' contexts went to 180k and 230k tokens
    // and their acts took most of the Core (the M5, 2026-11-25 23:30Z to 00:10Z, throughput down 3x).
    // One step past the measured top: what her acts add there (her fresh tokens per act at that context,
    // fitted on warm acts), at least her reply's want, so a step advances at the pace she grows. The
    // spread of everything measured was a step that could jump to the whole window (Benchy, the M5,
    // 2026-11-26 01:48Z: measured 9,952..159,015, a trial of 262,144).
    let grows = time.fresh.at(f64::from(measured.1)).max(0.0) as u32;
    let growth = grows.max(claims.reply.max_tokens);
    let step = measured.1.saturating_add(growth);
    // Held outside: at least one act of her growth above what she must hold, so her next append fits without a turnover.
    let outside = ActPlan { priced: Priced::OutsideMeasured { measured }, ..plan_at(window.min(step.max(floor.saturating_add(growth))), claims.clone()) };
    if lo > hi {
        // What she must hold lies past every context measured. Within one step of the top it is her
        // own growth, the step an upward trial takes: held, her next act measures it. Releasing it
        // turned her view over and re-prefilled her whole prompt every act or two, since a fit that
        // forgets measures only her recent contexts, which her growing view leaves behind on most
        // acts (the M5, 2026-12-03 on 3944a710d6: Aiko measured 10,872..17,416, her view 7,345 granted
        // 4,862; Aiko and Aris re-prefilled 17,012 and 16,734 tokens, no restart).
        if floor <= step {
            return outside;
        }
        // Past a step her view is released only when the turnover is the cheaper of the two: holding past the
        // measured top was a wall here, so a view 902 tokens past one step re-prefilled all 59,525 it had sent (Aiko,
        // the M5, 2026-12-05 02:05:52Z, measured 29,077..66,018). Serving the whole window let her grow to the ceiling
        // (the M5, 2026-11-11), so a hold is her floor plus one act of her growth, never the window, and the trade
        // turns to a release as she grows past what the turnover saves.
        let released = released(&claims);
        let released_floor = least(&choosable(&released), served.newest_shown());
        if released_floor < floor && turnover_is_cheaper(&time, floor.saturating_add(growth), step.max(released_floor), growth) {
            return hold(window, released);
        }
        return outside;
    }
    let Some(least_value) = plan_at(floor, priced_claims.clone()).searched.map(|found| found.value) else {
        return outside;
    };
    let probe = |w: u32| {
        let plan = plan_at(w, priced_claims.clone());
        (rate(&plan, least_value, &time).unwrap_or(f64::NEG_INFINITY), plan) // unwrap_or: a window with no rate (outside the measured contexts) is never the peak
    };
    // The served window is a candidate too wherever it is measured: the answer is then never
    // below the window as before.
    let at_window = rate(&served, least_value, &time);
    let (mut best, mut plan) = (at_window.unwrap_or(f64::NEG_INFINITY), served.clone()); // unwrap_or: an unmeasured served window competes with nothing
    if let (rate, Some(candidate)) = peak(lo, hi, probe) {
        if rate > best {
            (best, plan) = (rate, candidate);
        }
    }
    if !best.is_finite() {
        return outside;
    }
    // A peak at the top of what was measured is not a peak: the measurement is censored there, and
    // holding it forever is a control that can only step down (CLAUDE.md, "Control both ways"). Aris
    // on the M5, 2026-11-25 22:30Z: measured over 12,264..18,030 tokens, held 19,218 of a 66,209
    // window, her view granted 5 to 7k, a turnover every act or two, 50k of her window unused. So an
    // act whose choice sits at that top, with window above it, holds an upward trial: the top plus
    // the spread measured so far (at least her reply's want), never past the window. Its act
    // measures that context; the next choice is made over the wider range, and comes back down if
    // the larger window priced worse.
    if held_context(&plan).saturating_add(2) >= measured.1 && window > plan.window {
        let trial = window.min(step);
        if trial > plan.window {
            let need = need_past(window, &plan, best, beyond(window, &time, &claims), &probe, trained).grown(view_sent(&claims), trained);
            let tried = plan_at(trial, priced_claims);
            return ActPlan { priced: Priced::Trial { held: trial, measured }, need, limits: served.limits, hard_limits: served.hard_limits, ..tried };
        }
    }
    // Her need carries her view's growth: a reserve as large as what it already sent, as her
    // view's start leaves one, so her next acts append into a granted window instead of turning
    // her epoch over (the M5, 2026-11-10: Aris granted ~45k with her view at its edge, an epoch
    // every second act, while the grants used 109k-168k of a 524k pool).
    let need = need_past(window, &plan, best, beyond(window, &time, &claims), &probe, trained).grown(view_sent(&claims), trained);
    let priced = Priced::Held {
        held: plan.window,
        seconds: time.seconds(f64::from(held_context(&plan))),
        value_per_second: best,
        at_window: at_window.map(|rate| (time.seconds(f64::from(held_context(&served))), rate)),
        measured,
    };
    // The hard limits a receipt and her irreducible window read are her claims' own, never the
    // price's floor.
    ActPlan { priced, need, limits: served.limits, hard_limits: served.hard_limits, ..plan }
}

/// The windows past `window` her need may reach: above the served window, up to the largest
/// measured context with her reply's want and never past the model's trained context. `None` when
/// that range is empty, or the trained context is unreported (her need then stops at her grant,
/// censored).
fn beyond(window: u32, time: &ActTime, claims: &ActClaims) -> Option<(u32, u32)> {
    let TrainedContext::Reported(trained) = claims.trained else {
        return None;
    };
    let high = trained.get().min(time.measured().1.saturating_add(claims.reply.max_tokens));
    (high > window).then_some((window.saturating_add(1), high))
}

/// Her need from the plan the price chose (`plan`, at rate `best`): that window, unless the choice
/// is the top of her grant, where the peak may lie past it. Then the search continues over
/// `beyond` (the windows past her grant): a higher rate there is her need, censored by the grant;
/// none is the grant itself. An unreported trained context leaves the grant as a lower bound.
fn need_past(
    window: u32,
    plan: &ActPlan,
    best: f64,
    beyond: Option<(u32, u32)>,
    probe: &impl Fn(u32) -> (f64, ActPlan),
    trained: TrainedContext,
) -> ActNeed {
    // Within the ternary search's resolution of the top: the peak may lie at or past the grant.
    let at_top = plan.window.saturating_add(2) >= window;
    if !at_top {
        return ActNeed::at(plan.window, false, trained);
    }
    if trained == TrainedContext::Unreported {
        return ActNeed::at(window, true, trained);
    }
    match beyond.map(|(low, high)| peak(low, high, probe)) {
        Some((rate, Some(past))) if rate > best => ActNeed::at(past.window, true, trained),
        _ => ActNeed::at(plan.window, false, trained),
    }
}

#[cfg(test)]
mod tests;
