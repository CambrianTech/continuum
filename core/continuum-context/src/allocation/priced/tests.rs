use super::*;
use crate::allocation::{allocate, ActNeed, Head, Leveled, NeedWindow, Newest, NewestShown, Rungs, Span, TrainedContext, ViewClaim};
use crate::flex::FlexClaim;
use crate::price::{Curve, Line};

/// The M5's measured contexts (`replay --act-price`, 2026-11-06T13Z..2026-11-07T13Z).
const MEASURED: (u32, u32) = (10_840, 145_858);

fn line(intercept: f64, slope: f64, context: (u32, u32)) -> Line {
    Line { intercept, slope, slope_se: 0.0, intercept_se: 0.0, acts: 1_124, context }
}

/// The M5's measured act time (Qwen3.6-35B-A3B, 1,124 acts): ~3.5 s per 1k tokens held at 30k,
/// measured over `context`.
fn m5_over(context: (u32, u32)) -> ActTime {
    ActTime {
        decode: line(0.06432, 6.5677e-7, context),
        prefill: line(0.00697, 2.1139e-7, context),
        fresh: line(5_421.0, 0.13209, context),
        observed: line(28.97, 3.7327e-3, context),
        output: 276.0,
        curve: Curve::Composed,
    }
}

fn m5() -> ContextPrice {
    ContextPrice::Measured(m5_over(MEASURED))
}

fn item(levels: &[u32]) -> Rungs {
    Rungs::new(levels.iter().copied()).expect("test: levels") // JUSTIFIED: test fixture
}

const VERBS: u32 = 20;
/// Each verb whole, at its summary (name and description), at its name.
const VERB: [u32; 3] = [450, 120, 15];

fn source(name: &str, priority: u8, floor: u32, want: u32, consumer: Consumer) -> ViewClaim {
    let claim = FlexClaim { source_id: format!("{}{name}", id::VIEW), priority, floor_tokens: floor, min_tokens: floor, max_tokens: want, required: true };
    ViewClaim { claim, consumer, arrived: 0 }
}

/// An act whose view wants far more than it needs (a conversation of 300k, results of 100k),
/// with twenty verbs she acts through and her held card.
fn act(newest: Newest, price: ContextPrice) -> ActClaims {
    ActClaims { reads: None,
        framing: Head::free(Leveled::one(Rungs::whole(4_000))),
        required: Leveled::one(Rungs::whole(500)),
        newest,
        tools: Head { consumer: Consumer::Actionable, ..Head::free(Leveled::new((0..VERBS).map(|_| item(&VERB)).collect())) },
        grounding: Leveled::one(item(&[3_000, 400])),
        last_move: Leveled::one(Rungs::whole(1_200)),
        history: Span { floor: 0, min: 0, want: 8_000 },
        reply: FlexClaim { source_id: id::REPLY.to_owned(), priority: 10, floor_tokens: 2_000, min_tokens: 2_000, max_tokens: 8_000, required: true },
        view: vec![
            source("held", 6, 80, 900, Consumer::Actionable),
            source("conversation", 5, 1_000, 300_000, Consumer::Context),
            source("results", 5, 800, 100_000, Consumer::Context),
        ],
        view_held: 80 + 1_000 + 800, // a view started at its floors
        price,
        trained: TrainedContext::Unreported,
    }
}

/// `claims` with her view's source `index` having sent `sent` above its floor: its share and her view's total.
fn holding(claims: &mut ActClaims, index: usize, sent: u32) {
    let view = &mut claims.view[index].claim;
    view.min_tokens = view.floor_tokens + sent;
    view.max_tokens = view.max_tokens.max(view.min_tokens);
    claims.view_held += sent;
}

fn held(plan: &ActPlan) -> u32 {
    plan.window - plan.granted(id::REPLY)
}

// what this catches (the M5, 2026-11-07: the pool regrew to 755,456 and her prompts went 30k ->
// 75k, median act 50 s -> 104 s): a plan that fills whatever window it is served. Priced, a large
// window holds only what pays for its seconds, inside the contexts her act time was measured over,
// while the unpriced plan still fills it.
#[test]
fn a_large_window_is_not_filled_when_its_tokens_cost_more_than_they_add() {
    let window = 755_456;
    let filled = allocate(window, act(Newest::Pageable { whole: 6_000, least: 600 }, ContextPrice::Unmeasured));
    assert_eq!(filled.priced, Priced::Unmeasured);
    assert!(held(&filled) > 400_000, "unpriced, the view takes the window: {}", held(&filled));
    let priced = allocate(window, act(Newest::Pageable { whole: 6_000, least: 600 }, m5()));
    let Priced::Held { held: kept, at_window, measured, .. } = priced.priced else {
        panic!("a measured act time on a large window holds a priced window: {:?}", priced.priced)
    };
    assert!(kept < 60_000, "held {kept} of {window}");
    assert!(held(&priced) >= MEASURED.0 && measured == MEASURED, "inside the measured contexts: {}", held(&priced));
    assert_eq!(at_window, None, "the served window holds far past the measured contexts: never priced by extrapolation");
    assert!(priced.view_granted() + priced.room() < filled.view_granted() + filled.room());
    assert!(priced.view_granted() >= 3_600, "her view well above its floors (1,880): {}", priced.view_granted());
}

// what this catches (the dyno on #5822: four in five priced windows fell below the smallest context
// ever measured, where the fresh-tokens line clamps): a price chosen where the curve says nothing.
// A curve measured only over larger contexts never holds below them; one measured only below what
// she must hold says nothing: the window grows by a bounded step past them (the measured top plus its
// spread, at least her reply's want, never below what she must hold), never filling the window (the
// M5, 2026-11-25 23:30Z: given the whole 262,144, unpriced contexts went to 180k and 230k tokens).
#[test]
fn the_price_never_chooses_outside_the_measured_contexts() {
    let window = 755_456;
    let high = (60_000, 145_858);
    let priced = allocate(window, act(Newest::Pageable { whole: 6_000, least: 600 }, ContextPrice::Measured(m5_over(high))));
    assert!(matches!(priced.priced, Priced::Held { .. }), "{:?}", priced.priced);
    assert!(held(&priced) >= high.0, "never below the measured contexts: {}", held(&priced));
    let low = (5_000, 9_000);
    let before = allocate(window, act(Newest::Pageable { whole: 6_000, least: 600 }, ContextPrice::Unmeasured));
    let unmeasured_there = allocate(window, act(Newest::Pageable { whole: 6_000, least: 600 }, ContextPrice::Measured(m5_over(low))));
    assert_eq!(unmeasured_there.priced, Priced::OutsideMeasured { measured: low });
    assert!(unmeasured_there.window < before.window, "never the whole window: {} of {}", unmeasured_there.window, before.window);
}

// what this catches (the dyno on #5822: the price took her tool schemas to their names, a help
// call and an extra act each, which no value the allocation weighs can see): a price choice that
// shows what she acts through below its summary. Priced, every verb keeps at least its summary and
// her held card stays whole; a window too small for that still reaches their pointers through the
// hard-limit path.
#[test]
fn what_she_acts_through_is_never_priced_below_its_summary() {
    let priced = allocate(755_456, act(Newest::Pageable { whole: 6_000, least: 600 }, m5()));
    let tools = priced.chosen(id::TOOLS).map_or(0, |choice| choice.cost); // map_or: tools are always chosen
    assert!(tools >= VERBS * VERB[1], "every verb at least its summary: {tools}");
    assert_eq!(priced.granted("view/held"), 900, "her held card whole");
    assert_eq!(priced.hard_limit(id::TOOLS), Some(VERBS * VERB[2]), "her need reads the tools' own hard limit, never the price's floor");
    // Every hard limit (verbs at their names), her newest result whole and her reply's need: 15,880;
    // with every verb at its summary and her held card whole: 18,800. A window between the two
    // plans as before, names and all.
    let tight = 18_500;
    let before = allocate(tight, act(Newest::Pageable { whole: 6_000, least: 600 }, ContextPrice::Unmeasured));
    let binds = allocate(tight, act(Newest::Pageable { whole: 6_000, least: 600 }, m5()));
    assert_eq!(binds.priced, Priced::WindowBinds);
    assert_eq!(ActPlan { priced: Priced::Unmeasured, need: ActNeed::Unpriced, price: ContextPrice::Unmeasured, ..binds }, before);
}

// what this catches: the price changing a plan whose window binds first. A window no larger than
// what she must hold plans exactly as before; so does a window the price would fill anyway.
#[test]
fn a_small_window_plans_as_before() {
    let at_least = least(&choosable(&act(Newest::Pageable { whole: 6_000, least: 600 }, m5())), NewestShown::Whole);
    for window in [at_least / 2, at_least - 1, at_least] {
        let before = allocate(window, act(Newest::Pageable { whole: 6_000, least: 600 }, ContextPrice::Unmeasured));
        let priced = allocate(window, act(Newest::Pageable { whole: 6_000, least: 600 }, m5()));
        assert_eq!(priced.priced, Priced::WindowBinds, "{window}");
        assert_eq!(ActPlan { priced: Priced::Unmeasured, need: ActNeed::Unpriced, price: ContextPrice::Unmeasured, ..priced }, before, "{window}");
    }
}

// what this catches (goal 7: never clip the newest end): the price shrinking her newest result,
// her last move or her reply's need to buy seconds. Her newest result is whole whenever the served
// window holds it whole, beside her last move whole and her reply's need.
#[test]
fn her_newest_result_is_never_priced_out() {
    let newest = Newest::Pageable { whole: 40_000, least: 400 };
    for window in [70_000, 200_000, 755_456] {
        let plan = allocate(window, act(newest, m5()));
        assert_eq!((plan.newest_shown(), plan.granted(id::NEWEST)), (NewestShown::Whole, 40_000), "{window}: {:?}", plan.priced);
        assert_eq!(plan.granted(id::LAST_MOVE), 1_200, "{window}");
        assert!(plan.granted(id::REPLY) >= 2_000, "{window}: her reply's need");
        assert!(plan.irreducible_shortfall().is_none(), "{window}");
    }
}

// what this catches (the M5, 2026-12-03 13:53Z, Aiko): a result too large for her window counted whole in the price's
// floor, so the floor passed the window, the price said nothing, and its "first page" filled the whole served window
// (382,313 tokens shown as a 246,913-token page: a 789,089-char prompt and 230 s of prefill, every act it was newest).
// A result the window cannot hold whole pages at the size the price holds, inside the contexts her act time measured;
// one the window holds whole is still whole.
#[test]
fn a_result_too_large_for_her_window_pages_at_the_priced_size_not_the_whole_window() {
    let window = 262_144;
    let huge = Newest::Pageable { whole: 382_313, least: 254 };
    let plan = allocate(window, act(huge, m5()));
    let NewestShown::Page { tokens } = plan.newest_shown() else {
        panic!("a result past her window pages: {:?}", plan.newest_shown()) // JUSTIFIED: test assertion
    };
    assert!(!matches!(plan.priced, Priced::WindowBinds), "priced, not bound by the window: {:?}", plan.priced);
    assert!(held(&plan) <= MEASURED.1 + 8_000, "held {} inside the measured contexts plus her reply", held(&plan));
    assert!(tokens < window / 2, "its page is a page, not the served window: {tokens}");
    assert!(tokens >= 254, "and never below its least");
    let unpriced = allocate(window, act(huge, ContextPrice::Unmeasured));
    assert!(matches!(unpriced.newest_shown(), NewestShown::Page { tokens } if tokens > window / 2), "unpriced fills as before");
}

// what this catches (both ways, never a ratchet down): a price that only ever shrinks her window.
// The same act on a node where context costs a tenth as much holds more of it.
#[test]
fn a_cheaper_context_holds_more() {
    let held_at = |price: ContextPrice| match allocate(755_456, act(Newest::Pageable { whole: 6_000, least: 600 }, price)).priced {
        Priced::Held { held, .. } => held,
        other => panic!("{other:?}"),
    };
    let m5_time = m5_over(MEASURED);
    let tenth = |l: Line| Line { slope: l.slope / 10.0, ..l };
    let cheap = ContextPrice::Measured(ActTime { decode: tenth(m5_time.decode), prefill: tenth(m5_time.prefill), fresh: tenth(m5_time.fresh), ..m5_time });
    let (dear, cheaper) = (held_at(m5()), held_at(cheap));
    assert!(cheaper > dear, "a tenth of the price holds {cheaper}, the M5's {dear}");
}

/// Qwen3.6-35B-A3B's trained context, the model the M5 serves.
fn trained() -> TrainedContext {
    TrainedContext::Reported(std::num::NonZeroU32::new(262_144).expect("test: nonzero")) // JUSTIFIED: test fixture
}

/// The act above on the M5's model, her view's conversation wanting `overflow` uncollapsed.
fn overflowing(overflow: u32, price: ContextPrice) -> ActClaims {
    let mut claims = act(Newest::Pageable { whole: 6_000, least: 600 }, price);
    claims.trained = trained();
    for view in claims.view.iter_mut().filter(|view| view.claim.source_id == format!("{}conversation", id::VIEW)) {
        view.claim.max_tokens = overflow;
    }
    claims
}

fn need_tokens(need: ActNeed) -> Option<u32> {
    match need {
        ActNeed::Chosen(window) | ActNeed::Censored(window) => Some(window.tokens()),
        ActNeed::Unpriced | ActNeed::BeyondTrained(_) => None,
    }
}

// what this catches (the M5, 2026-11-07 16:21Z, `grid.mind.unservable`: Aiko's need read 902,158 on
// a 262,144-token model and the grid's demand 23.6M): her need recorded as the window plus what her
// view lacked UNCOLLAPSED (whole files, folded navigation). A view whose uncollapsed overflow is
// 900k records her need at the priced point, the window her act held, never above the trained
// context.
#[test]
fn a_900k_overflow_records_her_need_at_the_priced_point_never_above_the_trained_context() {
    let window = 262_144;
    let plan = allocate(window, overflowing(900_000, m5()));
    let wanted: u32 = plan.claims().iter().map(|claim| claim.max_tokens).fold(0, u32::saturating_add);
    assert!(wanted > 900_000, "the uncollapsed view the old need recorded: {wanted}");
    let Priced::Held { held, .. } = plan.priced else { panic!("a measured act time holds a priced window: {:?}", plan.priced) };
    assert_eq!(plan.need, ActNeed::Chosen(NeedWindow::within(held, trained()).expect("test: within")), "her need is the window the price chose"); // JUSTIFIED: test fixture
    assert!(held < window, "the priced point is inside her grant: {held}");
}

// what this catches: a grant that censors her need recording the grant (her need could then never
// rise past it) or the uncollapsed overflow (900k). When the priced point lies past her grant, her
// need is that point as a lower bound: past the grant, never past the trained context.
#[test]
fn a_grant_below_the_priced_point_records_that_point_censored() {
    let free = allocate(262_144, overflowing(900_000, m5()));
    let point = need_tokens(free.need).expect("the free act has a priced need"); // JUSTIFIED: test fixture
    // Between what she must hold and the priced point: the price wants more than her grant.
    let window = (least(&choosable(&overflowing(900_000, m5())), NewestShown::Whole) + point) / 2;
    let censored = allocate(window, overflowing(900_000, m5()));
    let ActNeed::Censored(need) = censored.need else { panic!("a grant below the priced point censors her need: {:?}", censored.need) };
    assert!(need.tokens() > window && need.tokens() <= 262_144, "past her grant of {window}, inside the trained context: {}", need.tokens());
    assert!(need.tokens().abs_diff(point) <= point / 50, "the same peak the free act chose ({point}): {}", need.tokens());
    let mut unreported = overflowing(900_000, m5());
    unreported.trained = TrainedContext::Unreported;
    assert_eq!(allocate(window, unreported).need, ActNeed::Censored(NeedWindow::within(window, TrainedContext::Unreported).expect("test: within")), "an unreported model leaves her grant as the bound"); // JUSTIFIED: test fixture
}

// what this catches: a need that no lane of the model can hold being recorded as a size, or a
// need invented where no price was measured. What she must hold past the trained context is the
// typed defect; an unmeasured act time records no need at all.
#[test]
fn a_need_past_the_trained_context_is_a_defect_and_an_unmeasured_price_records_none() {
    let mut small = act(Newest::Pageable { whole: 6_000, least: 600 }, m5());
    small.trained = TrainedContext::Reported(std::num::NonZeroU32::new(12_000).expect("test: nonzero")); // JUSTIFIED: test fixture
    let binds = allocate(12_000, small);
    assert_eq!(binds.priced, Priced::WindowBinds);
    assert!(matches!(binds.need, ActNeed::BeyondTrained(beyond) if beyond.needed > 12_000), "{:?}", binds.need);
    assert_eq!(allocate(262_144, overflowing(900_000, ContextPrice::Unmeasured)).need, ActNeed::Unpriced);
}

// what this catches (the M5, 2026-11-10): the price holding a window below what her live view
// already sent, so her epoch turned over every second act and re-prefilled what the engine held.
// A view source whose flex basis (what the engine received) sits above its floor is part of what
// she must hold: the priced window never drops below it.
#[test]
fn the_price_never_holds_less_than_her_view_already_sent() {
    let window = 755_456;
    let free = allocate(window, act(Newest::Pageable { whole: 6_000, least: 600 }, m5()));
    let Priced::Held { held: free_held, .. } = free.priced else { panic!("fixture: priced {:?}", free.priced) };
    let mut claims = act(Newest::Pageable { whole: 6_000, least: 600 }, m5());
    let sent = free_held + 20_000;
    let above_floor = sent - claims.view[1].claim.floor_tokens;
    holding(&mut claims, 1, above_floor); // her conversation: what the engine already holds
    let plan = allocate(window, claims);
    assert!(held(&plan) >= sent, "the price holds what she sent: {} < {sent}", held(&plan));
}

// what this catches (the M5, 2026-11-10): her need recording only what this act holds, so her grant
// matched it, her view grew into it and turned over every second act. Her need carries a growth
// reserve as large as what her view already sent.
#[test]
fn her_need_carries_her_views_growth() {
    let window = 755_456;
    let bare = allocate(window, act(Newest::Pageable { whole: 6_000, least: 600 }, m5()));
    let mut claims = act(Newest::Pageable { whole: 6_000, least: 600 }, m5());
    let sent = 30_000;
    holding(&mut claims, 1, sent);
    let grown = allocate(window, claims);
    let tokens = |need: ActNeed| match need {
        ActNeed::Chosen(n) | ActNeed::Censored(n) => Some(n.tokens()),
        _ => None,
    };
    let (Some(before), Some(after)) = (tokens(bare.need), tokens(grown.need)) else { panic!("fixture: priced needs {:?} {:?}", bare.need, grown.need) };
    assert!(after >= before + sent, "her need grows by what she sent: {before} -> {after}");
}

// what this catches (the M5, 2026-11-11): a view whose held basis lies past every measured context
// left the act unpriced and served it the whole window, so her view grew to the window's ceiling and
// her acts were refused there. Released, the act is priced inside the measured contexts, and her view
// is held below what it sent: it turns over into them.
#[test]
fn a_view_held_past_the_measured_contexts_turns_over_into_them() {
    let window = 755_456;
    let measured = (10_000, 60_000);
    let mut claims = act(Newest::Pageable { whole: 6_000, least: 600 }, ContextPrice::Measured(m5_over(measured)));
    let sent = 100_000;
    holding(&mut claims, 1, sent);
    let plan = allocate(window, claims);
    assert!(matches!(plan.priced, Priced::Held { .. }), "priced, never served the whole window: {:?}", plan.priced);
    assert!(held(&plan) < sent, "held inside the measured contexts, below what she sent: {}", held(&plan));
}

// what this catches (Eitan and Delia, the Intel Mac, 2026-12-26 16:49Z to 22:33Z): an act interrupted while its prompt was
// read, sized again as if she had read none of it. The same view that is let go above when it is priced keeps all it sent
// while its prompt waits for an answer; a window that cannot hold it still lets it go.
#[test]
fn a_prompt_sent_and_not_answered_keeps_all_it_holds() {
    let sent = 100_000;
    let act = |price| {
        let mut claims = act(Newest::Pageable { whole: 6_000, least: 600 }, price);
        holding(&mut claims, 1, sent);
        claims
    };
    let view = |plan: &ActPlan| plan.view_granted();
    let priced = allocate(262_144, act(ContextPrice::Measured(m5_over((10_000, 60_000)))));
    assert!(view(&priced) < sent, "priced, it is let go: the case this is for");
    let going_on = allocate(262_144, act(ContextPrice::Sent));
    assert_eq!(going_on.priced, Priced::Sent);
    assert!(view(&going_on) >= sent, "granted {} of the {sent} she holds", view(&going_on));
    assert!(view(&allocate(60_000, act(ContextPrice::Sent))) < sent, "never past the window");
}

// what this catches (Aris on the M5, 2026-11-25 22:30Z: measured over 12,264..18,030 tokens, held
// 19,218 of a 66,209 window, her view granted 5 to 7k and turned over every act or two): a price that
// only ever chooses inside what it measured, so a window held small is never measured larger and can
// only step down. A choice at the top of the measured contexts, with window above it, holds an upward
// trial past them, never past the window; a choice inside them is held as before.
#[test]
fn a_choice_at_the_top_of_what_was_measured_tries_above_it() {
    let narrow = (12_264, 18_030);
    let tried = allocate(66_209, act(Newest::Pageable { whole: 6_000, least: 600 }, ContextPrice::Measured(m5_over(narrow))));
    let Priced::Trial { held: trial, measured } = tried.priced else { panic!("test: a choice at the top of 12k..18k tries above it, priced {:?}", tried.priced) };
    assert_eq!(measured, narrow);
    assert!(trial > narrow.1 && trial <= 66_209, "past what was measured, within the window: {trial}");
    assert_eq!(tried.window, trial, "the act holds the trial window");
    // Benchy, the M5, 2026-11-26 01:48Z: measured 9,952..159,015 in a 262,144 window: a trial is one
    // step of her growth past the top, never the whole window
    let benchy = allocate(262_144, act(Newest::Pageable { whole: 6_000, least: 600 }, ContextPrice::Measured(m5_over((9_952, 159_015)))));
    if let Priced::Trial { held: step, .. } = benchy.priced {
        assert!(step < 262_144, "one step of growth past 159,015, not the whole window: {step}");
    }
    let wide = allocate(755_456, act(Newest::Pageable { whole: 6_000, least: 600 }, m5()));
    assert!(matches!(wide.priced, Priced::Held { .. }), "a peak inside a wide measured range is held as before: {:?}", wide.priced);
}

// what this catches (the M5, 2026-12-03 on 3944a710d6: Aiko measured over 10,872..17,416 tokens, her
// view 7,345 granted 4,862, turned over and re-prefilled 17,012 tokens with no restart; Aris 16,734):
// her own growth one act past the top of what a forgetting fit measured released her view. Within one
// step of the top (what her acts add there, at least her reply's want) her view is held and her next
// act measures the larger context; only past a step is it released (the test above).
#[test]
fn her_own_growth_past_the_measured_top_is_held_not_turned_over() {
    let measured = (12_264, 18_030);
    let price = ContextPrice::Measured(m5_over(measured));
    let small_reply = |mut claims: ActClaims| {
        claims.reply = FlexClaim { source_id: id::REPLY.to_owned(), priority: 10, floor_tokens: 600, min_tokens: 600, max_tokens: 700, required: true };
        claims
    };
    let ContextPrice::Measured(time) = price else { unreachable!("test: measured above") };
    let step = measured.1 + (time.fresh.at(f64::from(measured.1)).max(0.0) as u32).max(700);
    let hi = measured.1 + 700;
    let base = least(&choosable(&small_reply(act(Newest::Pageable { whole: 6_000, least: 600 }, price))), NewestShown::Whole);
    let sent = (hi + step) / 2 - base; // her held context between the top plus her reply and one step past it
    let mut claims = small_reply(act(Newest::Pageable { whole: 6_000, least: 600 }, price));
    holding(&mut claims, 1, sent);
    let floor = least(&choosable(&claims), NewestShown::Whole);
    let view_held = claims.view[1].claim.min_tokens;
    assert!(floor > hi && floor <= step, "fixture: {hi} < {floor} <= {step}");
    let plan = allocate(66_209, claims);
    assert!(matches!(plan.priced, Priced::OutsideMeasured { measured: m } if m == measured), "held one step out, never released: {:?}", plan.priced);
    assert!(held(&plan) >= floor, "her window holds what she must: {} < {floor}", held(&plan));
    let granted = plan.granted(&format!("{}conversation", id::VIEW));
    assert!(granted >= view_held, "her view is granted what it sent, so it appends instead of turning over: {granted} < {view_held}");
}

// what this catches (Aiko on the M5, 2026-12-05 02:05:52Z: measured 29,077..66,018, her view 59,525 sent, a 4,114-token
// result arrived): a release past one step of the measured top regardless of cost, so a view 902 tokens past the step
// was granted 58,623 and re-prefilled everything it had sent. Held, her view keeps what it sent and has room for one
// act of her growth; a view far past what was measured still turns over (the 2026-11-11 test above).
#[test]
fn a_view_just_past_one_step_is_held_when_the_turnover_costs_more() {
    let measured = (29_077, 66_018);
    let mut claims = act(Newest::Pageable { whole: 4_114, least: 600 }, ContextPrice::Measured(m5_over(measured)));
    let sent = 59_525;
    holding(&mut claims, 1, sent);
    let view_held = claims.view[1].claim.min_tokens;
    let floor = least(&choosable(&claims), NewestShown::Whole);
    let plan = allocate(262_144, claims);
    assert!(matches!(plan.priced, Priced::OutsideMeasured { measured: m } if m == measured), "held outside, never released: {:?}", plan.priced);
    let granted = plan.granted(&format!("{}conversation", id::VIEW));
    assert!(granted >= view_held, "her view keeps what it sent: {granted} < {view_held}");
    assert!(held(&plan) > floor, "room above what she must hold for her next append: {} <= {floor}", held(&plan));
}

// what this catches (the M5, 2026-12-05, Atlas: her claims' shares summed to 3.6k of a ~72k-token epoch): the price
// summed what her view holds from its claims, so every sent event no source still offers (acts her tail joined that her
// actions no longer list, her own turns) was missing from what she must hold and sat in no claim, and her view was granted
// less than it rendered with no price having chosen a turnover. The price reads the view's one total and the allocation
// seats it in a view claim. (Her 03:28:43Z turnover itself was priced: a 121,700-token result made a fresh epoch cheaper.)
#[test]
fn what_her_view_holds_is_its_total_not_its_claims_shares() {
    let measured = (29_077, 76_421);
    let mut claims = act(Newest::Pageable { whole: 4_114, least: 600 }, ContextPrice::Measured(m5_over(measured)));
    claims.view_held += 55_000; // held by her epoch, in no claim's share
    let plan = allocate(262_144, claims.clone());
    let view: u32 = claims.view.iter().map(|view| plan.granted(&view.claim.source_id)).sum();
    assert!(view >= claims.view_held, "her view keeps what her epoch holds: granted {view} < held {}: {:?}", claims.view_held, plan.priced);
}
