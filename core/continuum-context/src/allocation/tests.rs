use super::*;

pub(crate) fn reply(floor: u32, want: u32, priority: u8) -> FlexClaim {
    FlexClaim { source_id: id::REPLY.to_owned(), priority, floor_tokens: floor, min_tokens: floor, max_tokens: want, required: true }
}

pub(crate) fn view_source(name: &str, priority: u8, floor: u32, want: u32) -> FlexClaim {
    FlexClaim {
        source_id: format!("{}{name}", id::VIEW),
        priority,
        floor_tokens: floor,
        min_tokens: floor,
        max_tokens: want,
        required: false,
    }
}

/// One item at `levels`, most detail first.
fn item(levels: &[u32]) -> Rungs {
    Rungs::new(levels.iter().copied()).expect("test: levels") // JUSTIFIED: test fixture
}

/// Her saved newest result: `whole`, and its least page.
fn pageable(whole: u32, least: u32) -> Newest {
    Newest::Pageable { whole, least }
}

fn claims(window_newest: Newest, view: Vec<FlexClaim>, reply_priority: u8) -> ActClaims {
    ActClaims { reads: None,
        framing: Head::free(Leveled::one(Rungs::whole(4_000))),
        required: Leveled::one(Rungs::whole(500)),
        newest: window_newest,
        tools: Head::free(Leveled::one(item(&[3_000, 1_000]))),
        grounding: Leveled::one(item(&[1_200, 300])),
        last_move: Leveled::one(Rungs::whole(200)),
        history: Span { floor: 0, min: 0, want: 600 },
        reply: reply(800, 2_400, reply_priority),
        view_held: view.iter().map(|claim| claim.min_tokens.max(claim.floor_tokens)).fold(0u32, u32::saturating_add), // what each claim holds
        view: view.into_iter().map(ViewClaim::from).collect(),
        price: ContextPrice::Unmeasured,
        trained: TrainedContext::Unreported,
    }
}

// what this catches (#5917, capacity_and_wire:166): her grounding offered the empty choice whenever
// anything wanted its room, so a reply wanting more than the window (or a view holding what it held)
// took the activity's wall away entirely. It leaves only when its handles cannot fit beside every
// hard limit, her newest result as shown and her reply's floor.
#[test]
fn her_grounding_leaves_only_when_its_handles_cannot_fit_beside_the_hard_limits() {
    let mut greedy = claims(Newest::Absent, Vec::new(), 9);
    greedy.reply = reply(800, 10_000, 9);
    let plan = allocate(8_000, greedy);
    assert!(plan.granted(id::GROUNDING) >= 300, "its handles stay: {}", plan.granted(id::GROUNDING));
}

// what this catches (#5917, capacity_and_wire:137): a room message that reached her during this act
// dropped to its index beside a page of her older newest result, because her conversation's floor
// on an act never counted it. Her newest interaction is held whole before the result is paged, when
// the window holds it beside every hard limit; one larger than that leaves the floor as it was
// (the index names where it is) and is never a floor past the window.
#[test]
fn a_turn_that_arrived_this_act_is_held_whole_before_her_result_pages_when_it_fits() {
    let with_arrived = |arrived: u32| {
        let mut source = view_source("conversation", 4, 600, 20_000);
        source.required = true;
        let mut claims = claims(pageable(30_000, 900), Vec::new(), 8);
        claims.view = vec![ViewClaim { claim: source, consumer: Consumer::Context, arrived }];
        claims
    };
    let held = allocate(20_000, with_arrived(400));
    assert!(held.granted(&format!("{}conversation", id::VIEW)) >= 1_000, "its floor and the arrived turn: {}", held.granted(&format!("{}conversation", id::VIEW)));
    assert!(matches!(held.newest_shown(), NewestShown::Page { .. }), "her older result pages around it");
    let unheld = allocate(20_000, with_arrived(50_000));
    assert!(unheld.granted(&format!("{}conversation", id::VIEW)) >= 600, "an arrived turn past the window leaves the floor as it was");
    assert!(unheld.searched.is_some(), "and never makes the act short");
}

// what this catches: the side budget her newest result was sized against, beside the
// allocation (Kimi on the windows 5090, 2026-10-28, refusal 1eef970d), and a newest result shown
// as a summary and a handle she must page (the M5, 2026-11-07: 159 times in a day, 52 of the
// re-reads themselves too large). Whole whenever the window holds it beside every hard limit;
// past that, its first page cut to the room left beside her reply's whole want, never below its
// least page.
#[test]
fn the_newest_result_is_whole_when_it_fits_else_a_page_of_exactly_the_room_left() {
    let newest = || pageable(9_000, 900);
    let view = || vec![view_source("conversation", 4, 600, 20_000)];
    let roomy = allocate(40_000, claims(newest(), view(), 8));
    assert_eq!((roomy.newest_shown(), roomy.granted(id::NEWEST)), (NewestShown::Whole, 9_000), "whole");
    assert!(roomy.view_granted() > 600, "what it leaves reaches her view: {}", roomy.view_granted());
    // Hard limits: framing 4,000 + required 500 + tools 1,000 + last move 200 + reply 800 =
    // 6,500; 12,000 leaves 5,500: the whole does not fit, so a page of what is left beside her
    // reply's whole want (2,400): 12,000 - 5,700 - 2,400 = 3,900.
    // Her grounding keeps its handles (300) beside it: 3,600.
    let tight = allocate(12_000, claims(newest(), view(), 8));
    assert_eq!((tight.newest_shown(), tight.granted(id::NEWEST)), (NewestShown::Page { tokens: 3_600 }, 3_600), "a page of the room left");
    assert!(tight.granted(id::REPLY) >= 800, "her reply keeps its need: {}", tight.granted(id::REPLY));
    assert_eq!(tight.chosen(id::GROUNDING).map(|c| c.cost), Some(300), "grounding at its handles while her result pages");
    assert_eq!(tight.chosen(id::TOOLS).map(|c| c.cost), Some(1_000), "her tools at their pointers before the page shrinks");
    assert!(tight.irreducible_shortfall().is_none(), "reducible: no growth asked");
    let floor_only = allocate(7_000, claims(newest(), view(), 8));
    assert_eq!(floor_only.newest_shown(), NewestShown::Page { tokens: 900 }, "never below its least page");
}

// what this catches (Cormac on #5840): a page forcing her held head to its hard limit when the
// held level fits beside her least page. A page needs no particular size, a head level change
// re-prefills her whole prompt (context is a FIFO with a stable head): the held level stays and
// the page takes what it leaves. Only a held level that cannot fit beside her least page drops,
// loudly.
#[test]
fn a_page_keeps_a_held_head_level_that_fits_beside_its_least_page() {
    let act = || ActClaims { tools: Head { held: Some(vec![0]), ..Head::free(Leveled::one(item(&[3_000, 1_000]))) }, ..claims(pageable(9_000, 900), Vec::new(), 8) };
    // Hard limits 5,700, reply need 800, least page 900, held tools 2,000 above their pointer:
    // 9,400 fits in 12,000. The page: 12,000 - 5,700 - reply want 2,400 - grounding handles 300
    // - the held 2,000 = 1,600.
    let kept = allocate(12_000, act());
    assert!(!kept.lost(id::TOOLS), "her held tools stay: the prefix is unchanged");
    assert_eq!(kept.chosen(id::TOOLS).map(|c| c.cost), Some(3_000));
    assert_eq!(kept.newest_shown(), NewestShown::Page { tokens: 1_600 }, "the page takes what the held level leaves");
    assert!(kept.irreducible_shortfall().is_none());
    // 9,000 cannot hold the held level beside her least page (9,400): it drops, said, and the page
    // is its least.
    let dropped = allocate(9_000, act());
    assert!(dropped.lost(id::TOOLS), "a held level that cannot fit beside her least page drops, loudly");
    assert_eq!(dropped.chosen(id::TOOLS).map(|c| c.cost), Some(1_000), "to its hard limit");
    assert_eq!(dropped.newest_shown(), NewestShown::Page { tokens: 900 });
}

// what this catches (card 8a12dcd1, Aiko on the M5, 2026-11-07 17:04Z: her newest result granted
// 326 tokens while her tools held 3,278; a median result is ~4,230): her hands, grounding or view
// holding detail while her newest result is shown smaller. Her newest result is irreducible at its
// whole: on a window that holds it only with her tools at their pointers, her tools collapse and
// the result is whole.
#[test]
fn aikos_newest_result_is_whole_and_her_tools_collapse_around_it() {
    // context-budget-exempt: Aiko's measured parts (the M5, 2026-11-07), the fixture this test runs.
    const NEWEST: u32 = 4_230;
    const TOOLS_HELD: u32 = 3_278;
    // Her verbs: twenty-two whole, at their summaries, at their names (pointers 23 each).
    let verbs = || Leveled::new((0..22).map(|_| item(&[TOOLS_HELD / 22, 60, 23])).collect());
    let tools_whole = verbs().want();
    let act = || ActClaims { reads: None,
        framing: Head::free(Leveled::one(Rungs::whole(2_391))),
        required: Leveled::one(Rungs::whole(427)),
        newest: pageable(NEWEST, 120),
        tools: Head { held: Some(vec![0; 22]), consumer: Consumer::Actionable, ..Head::free(verbs()) },
        grounding: Leveled::one(item(&[1_500, 200])),
        last_move: Leveled::one(Rungs::whole(39)),
        history: Span { floor: 0, min: 0, want: 2_000 },
        reply: reply(574, 574, 8),
        view: vec![FlexClaim { required: true, ..view_source("conversation", 4, 1_200, 30_000) }.into()],
        view_held: 1_200, // started at its floor
        price: ContextPrice::Unmeasured,
        trained: TrainedContext::Unreported,
    };
    let hard = 2_391 + 427 + 22 * 23 + 39 + 1_200 + 574;
    // Room for her result whole beside every hard limit, not beside her tools held whole.
    let window = hard + NEWEST + 100;
    assert!(window < hard - 22 * 23 + tools_whole + NEWEST, "fixture: her held tools and her result whole do not both fit");
    let plan = allocate(window, act());
    assert_eq!((plan.newest_shown(), plan.granted(id::NEWEST)), (NewestShown::Whole, NEWEST), "her newest result whole");
    assert!(plan.lost(id::TOOLS), "her held tools give way, loudly");
    assert!(plan.chosen(id::TOOLS).map(|c| c.cost).unwrap_or(u32::MAX) < tools_whole, "her tools collapsed: {:?}", plan.chosen(id::TOOLS)); // unwrap_or: an unchosen part fails the assertion
    assert!(plan.irreducible_shortfall().is_none());
}

// what this catches (Cormac on #5779, goal 7: never clip the newest end, shrink oldest-first):
// her newest result's level chosen against EVERY floor, optional ones included, so enrichment and
// older history pushed it to a summary on a window that held it whole (allocate(15_500): level 1,
// 2,000 granted, with the required floors and the whole within 15,500). It is chosen against the
// required floors (her last move among them, now required) and the reply's; older history,
// grounding and her view shed in the floor pass.
#[test]
fn optional_claims_shed_before_her_newest_result_is_shown_smaller() {
    let view = vec![view_source("conversation", 4, 600, 20_000)];
    let plan = allocate(15_500, claims(pageable(9_000, 900), view, 8));
    assert_eq!((plan.newest_shown(), plan.granted(id::NEWEST)), (NewestShown::Whole, 9_000), "whole: it fits beside every required floor");
    assert_eq!(plan.granted(id::LAST_MOVE), 200, "her last move whole");
    let optional = plan.granted(id::HISTORY) + plan.view_granted() + plan.granted(id::GROUNDING);
    assert_eq!(optional, 0, "older history, grounding and her view shed first: the required parts fill 15,500");
    assert!(plan.irreducible_shortfall().is_none());
}

// what this catches (Cormac on #5779, capacity_and_wire's 8,192 case): a reply whose measured need
// exceeds the window displacing her view, so her view was shed (or dropped from the prompt and
// re-prefilled whole the act after, breaking append-only). On an act her view's floor is required:
// it keeps at least its floor, the reply gets exactly what the required floors leave, and the
// excess is the typed IrreducibleShortfall (needed, window) for admission, while this act proceeds.
#[test]
fn a_reply_need_past_the_window_keeps_her_view_floor_and_reports_the_shortfall() {
    let mut view = view_source("conversation", 4, 600, 20_000);
    view.required = true; // an act: her view at its collapsed minimum is required
    let mut act = claims(Newest::Absent, vec![view], 8);
    act.reply = reply(9_000, 9_000, 8);
    let window = 8_192;
    let plan = allocate(window, act);
    assert!(plan.view_granted() >= 600, "her view keeps its floor: {}", plan.view_granted());
    // Required floors: framing 4,000 + required 500 + tools 1,000 + last move 200 + view 600 = 6,300.
    assert_eq!(plan.granted(id::REPLY), window - 6_300, "the reply gets what the required floors leave");
    assert_eq!(
        plan.irreducible_shortfall(),
        Some(IrreducibleShortfall { needed: 6_300 + 9_000, window, binding: id::REPLY.to_owned(), binding_limit: 9_000 }),
        "the reply's measured need is the binding hard limit"
    );
    // At an epoch START (Codex on #5779): the reply's want beyond its grant left a start room of 0,
    // so `start_shares` could drop the required 600. The start holds every required view floor.
    let start = plan.start_room();
    assert!(start >= 600, "a start holds her required view floor: {start}");
    let source = plan.plan.of("view/conversation").expect("test: the view claim was made"); // JUSTIFIED: test fixture
    let shares = start_shares(start, &[StartSource { priority: 4, fixed: false, required: source.required, floor: source.requested_floor, grant: source.allocated_tokens, newest: 0 }])
        .expect("test: the start holds the required floor"); // JUSTIFIED: test fixture
    assert!(shares[0] >= 600, "her view starts at least at its required floor: {shares:?}");
}

// what this catches (Codex on #5779): a start too small for a required floor silently dropping it.
// It is a typed refusal the view surfaces, never a source started empty.
#[test]
fn a_start_too_small_for_a_required_floor_is_refused_typed() {
    let sources = [
        StartSource { priority: 4, fixed: false, required: true, floor: 600, grant: 600, newest: 0 },
        StartSource { priority: 6, fixed: true, required: false, floor: 50, grant: 400, newest: 0 },
    ];
    assert_eq!(start_shares(500, &sources), Err(StartRefused::OverRoom { required: 600, start: 500 }));
    let shares = start_shares(700, &sources).expect("test: the required floor fits"); // JUSTIFIED: test fixture
    assert_eq!(shares[0], 600, "the required floor first");
    assert!(shares[1] <= 100, "the optional source shares what is left: {shares:?}");
}

// what this catches (Codex on #5779: "required means refuse if underfunded, not mint budget"): a
// required floor its grant did not cover being started anyway, at more than the plan gave it. A
// floor of 600 granted 500 is refused typed even when the start itself could hold 600.
#[test]
fn an_underfunded_required_floor_is_refused_never_minted() {
    let sources = [StartSource { priority: 4, fixed: false, required: true, floor: 600, grant: 500, newest: 0 }];
    assert_eq!(start_shares(600, &sources), Err(StartRefused::Underfunded { floor: 600, grant: 500 }));
    let funded = [StartSource { grant: 600, ..sources[0] }];
    let shares = start_shares(600, &funded).expect("test: a funded floor starts"); // JUSTIFIED: test fixture
    assert!(shares.iter().zip(&funded).all(|(share, s)| *share <= s.grant), "no share past its grant: {shares:?}");
}

// what this catches (Codex on Cormac's finding, #5779, goal 7): an off-by-one at the exact
// required-floor boundary. When the required floors, the reply's floor and the whole newest result
// equal the window exactly, the whole is chosen; one token less and a page of the room is.
#[test]
fn the_newest_result_is_whole_at_the_exact_boundary_and_a_page_one_token_under() {
    let newest = || pageable(9_000, 900);
    let view = || vec![view_source("conversation", 4, 600, 20_000)];
    // Required: framing 4,000 + required 500 + tools 1,000 + last move 200 + reply 800 = 6,500.
    let exact = 6_500 + 9_000;
    let at = allocate(exact, claims(newest(), view(), 8));
    assert_eq!((at.newest_shown(), at.granted(id::NEWEST)), (NewestShown::Whole, 9_000), "exactly the window: whole");
    assert!(at.irreducible_shortfall().is_none());
    let under = allocate(exact - 1, claims(newest(), view(), 8));
    // One token under: a page of the room beside her reply's whole want (2,400) and her
    // grounding's handles (300).
    let page = exact - 1 - 5_700 - 2_400 - 300;
    assert_eq!((under.newest_shown(), under.granted(id::NEWEST)), (NewestShown::Page { tokens: page }, page), "one token under: a page of the room");
}

// what this catches (goal 7: the newest complete interaction is whole; ONE-ACT stage 2; Cormac on
// #5779): her last move was the floor of an OPTIONAL history claim, so on a tight window the
// reply's cap (or any optional claim's floor) could take it. It is its own required claim: on a
// tight window her last move survives whole while older history and her optional view shed, and
// her reply keeps its measured floor.
#[test]
fn on_a_tight_window_her_last_move_and_reply_floor_survive_and_optional_claims_shed() {
    let view = vec![view_source("conversation", 4, 600, 20_000)];
    // Required: framing 4,000 + required 500 + tools 1,000 + last move 200 + reply 800 = 6,500.
    let plan = allocate(6_600, claims(Newest::Absent, view, 8));
    assert_eq!(plan.granted(id::LAST_MOVE), 200, "her last move whole");
    assert!(plan.granted(id::REPLY) >= 800, "her reply keeps its floor: {}", plan.granted(id::REPLY));
    assert!(plan.view_granted() < 600, "the optional view source shed below its floor: {}", plan.view_granted());
    assert!(plan.granted(id::HISTORY) <= 100, "older history sheds: {}", plan.granted(id::HISTORY));
    assert!(plan.irreducible_shortfall().is_none());
}

// what this catches: required floors past the window answered by collapsing history (or by a
// bigger grant on a reducible overflow). Irreducible growth is typed apart.
#[test]
fn required_floors_past_the_window_are_an_irreducible_shortfall() {
    let plan = allocate(5_000, claims(pageable(9_000, 900), Vec::new(), 8));
    let short = plan.irreducible_shortfall().expect("test: the floors exceed 5,000"); // JUSTIFIED: test fixture
    assert_eq!(short.window, 5_000);
    assert!(short.needed > 5_000, "{short:?}");
}

// what this catches: her view's start moving with the reply's priority (one 16,384 window started
// her conversation at 4,005 tokens on a pass and 2,402 on the act, so her prefix moved), which a
// second allocation with the reply seated at its want used to prevent. One plan, the same start.
#[test]
fn a_pass_and_the_act_after_it_start_her_view_alike() {
    let newest = || Newest::Absent;
    let view = || vec![view_source("conversation", 4, 600, 30_000)];
    let pass = allocate(16_384, claims(newest(), view(), 4));
    let act = allocate(16_384, claims(newest(), view(), 10));
    let (pass_start, act_start) = (pass.start_room(), act.start_room());
    assert!(pass_start.abs_diff(act_start) <= 1, "pass {pass_start}, act {act_start}");
}

// what this catches: the start's second allocation (a flex run inside the start) replaced by
// arithmetic that loses a floor or overspends: fixed sources start at their grant, growing ones
// share what is left by what each lacks, nothing past its grant or past the start.
#[test]
fn start_shares_keep_floors_fill_fixed_sources_and_share_the_rest() {
    let sources = [
        StartSource { priority: 9, fixed: true, required: false, floor: 100, grant: 2_000, newest: 0 },
        StartSource { priority: 4, fixed: false, required: false, floor: 200, grant: 6_000, newest: 0 },
        StartSource { priority: 4, fixed: false, required: false, floor: 200, grant: 2_000, newest: 0 },
    ];
    let shares = start_shares(5_000, &sources).expect("test: no required floor"); // JUSTIFIED: test fixture
    assert_eq!(shares[0], 2_000, "the fixed source starts at its grant");
    assert!(shares[1] >= 200 && shares[2] >= 200, "every floor kept: {shares:?}");
    assert!(shares.iter().zip(&sources).all(|(share, s)| *share <= s.grant), "{shares:?}");
    assert!(shares.iter().sum::<u32>() <= 5_000, "{shares:?}");
    assert!(shares[1] > shares[2], "a source that lacks more gets more: {shares:?}");
}

// what this catches: her newest turn collapsing on an act and not on the pass before it. The
// growing sources shared the start by what each lacks of its grant, and the reply's priority moves
// the grants (her conversation 3,197 tokens on a pass, 2,003 on the act, one 16,384 window), so the
// same start left the conversation 449 tokens on the pass and 437 on the act, 1 char short of her
// newest turn (#5807's CI, 2026-11-06). Each growing source's newest item comes first, so the
// start holds it on both turns whatever the grants.
#[test]
fn a_growing_source_holds_its_newest_item_whatever_the_grants_divide() {
    let start = |conversation_grant| {
        let sources = [
            StartSource { priority: 5, fixed: false, required: false, floor: 120, grant: 120, newest: 0 },
            StartSource { priority: 5, fixed: false, required: false, floor: 0, grant: conversation_grant, newest: 438 },
            StartSource { priority: 6, fixed: true, required: false, floor: 196, grant: 196, newest: 0 },
            StartSource { priority: 5, fixed: false, required: false, floor: 0, grant: 57, newest: 57 },
        ];
        start_shares(766, &sources).expect("test: no required floor") // JUSTIFIED: test fixture
    };
    let (pass, act) = (start(3_197), start(2_003));
    assert!(pass[1] >= 438 && act[1] >= 438, "the newest turn is held on both: pass {pass:?}, act {act:?}");
    assert!(pass.iter().sum::<u32>() <= 766 && act.iter().sum::<u32>() <= 766);
}

// what this catches (Joel, 2026-11-07: "It should know how each budgeted item reduces or
// collapses"): a budgeted part whose floor is declared beside its items instead of derived from
// them, so a small window refuses a turn its items could have collapsed into. Every leveled
// part's claim is at least its items' hard limit, the plan's irreducible sum is exactly those
// limits, and on a window that holds only the limits each part sits at them and nothing refuses.
#[test]
fn every_leveled_claims_floor_is_its_items_hard_limit() {
    let act = || ActClaims { reads: None,
        framing: Head::free(Leveled::new(vec![Rungs::whole(1_900), item(&[40, 11]), item(&[60, 12])])),
        required: Leveled::one(Rungs::whole(300)),
        newest: pageable(2_000, 781),
        tools: Head::free(Leveled::new((0..23).map(|_| item(&[480, 120, 25])).collect())),
        grounding: Leveled::new(vec![item(&[900, 200, 30]), item(&[400, 40])]),
        last_move: Leveled::one(Rungs::whole(38)),
        history: Span { floor: 0, min: 0, want: 4_000 },
        reply: reply(446, 2_000, 10),
        view: vec![FlexClaim { required: true, ..view_source("conversation", 4, 1_500, 9_000) }.into()],
        view_held: 1_500, // started at its floor
        price: ContextPrice::Unmeasured,
        trained: TrainedContext::Unreported,
    };
    let limits = 1_900 + 11 + 12 + 300 + 23 * 25 + 38 + 1_500;
    let roomy = allocate(60_000, act());
    for (id, limit) in [(id::FRAMING, 1_923), (id::TOOLS, 23 * 25)] {
        let claim = roomy.claims().iter().find(|c| c.source_id == id).expect("test: claimed"); // JUSTIFIED: test fixture
        assert!(claim.floor_tokens >= limit, "{id}: floor {} below its hard limit {limit}", claim.floor_tokens);
    }
    assert_eq!(roomy.chosen(id::TOOLS).map(|c| c.cost), Some(23 * 480), "a roomy window shows every verb whole");
    assert_eq!(roomy.irreducible(), limits + 2_000, "the irreducible sum is the items' hard limits, her newest whole");
    let tight = allocate(limits + 781 + 446, act());
    assert!(tight.irreducible_shortfall().is_none(), "every part at its hard limit fits: nothing refuses");
    assert_eq!(tight.chosen(id::TOOLS).map(|c| c.cost), Some(23 * 25), "every verb at its pointer");
    assert_eq!(tight.chosen(id::GROUNDING).map(|c| c.cost), Some(0), "grounding leaves rather than refusing");
    let over = allocate(limits + 781 + 445, act());
    let short = over.irreducible_shortfall().expect("test: one token under every hard limit"); // JUSTIFIED: test fixture
    assert_eq!((short.binding.as_str(), short.binding_limit), (id::FRAMING, 1_923), "the binding hard limit is named");
}

// what this catches: her head's levels moving mid-epoch (every level change at the head re-prefills
// the whole prompt), held levels kept on a window that can no longer hold them (refusing instead of
// re-choosing), or a collapse that never rises again (both ways). Held levels stay while they fit;
// a window that cannot hold them re-chooses and says so; a held level below what the window now
// buys is reported as the rise for the next start of her head's epoch.
#[test]
fn held_head_levels_stay_while_they_fit_are_lost_loudly_and_rise_at_the_next_epoch() {
    let tools = || Leveled::new((0..4).map(|_| item(&[500, 100, 20])).collect());
    let act = |held: Vec<usize>| ActClaims {
        tools: Head { held: Some(held), ..Head::free(tools()) },
        ..claims(Newest::Absent, Vec::new(), 8)
    };
    let collapsed = allocate(40_000, act(vec![2, 2, 1, 1]));
    assert_eq!(collapsed.chosen(id::TOOLS).map(|c| c.rungs.as_slice()), Some(&[2, 2, 1, 1][..]), "held while it fits");
    assert!(!collapsed.lost(id::TOOLS));
    assert_eq!(collapsed.rise(id::TOOLS).map(|c| c.rungs.as_slice()), Some(&[0, 0, 0, 0][..]), "the room now holds every verb whole");
    let whole = allocate(5_800, act(vec![0, 0, 0, 0]));
    assert!(whole.lost(id::TOOLS), "2,000 of whole verbs beside 5,500 of other hard limits cannot fit 5,800");
    assert!(whole.chosen(id::TOOLS).is_some_and(|c| c.cost <= 300), "re-chosen within the window: {:?}", whole.chosen(id::TOOLS));
}

/// Delia's newest result on the IntelMac, 2026-12-26 11:14Z, in tokens.
const DELIAS: Newest = Newest::Pageable { whole: 86_000, least: 600 };

// what this catches (Delia, the IntelMac, 2026-12-26 11:14Z): a result her window holds and her engine needs over
// two hours to read, shown whole; the page she gets is what she can read; and a fast engine's act changed by it.
#[test]
fn a_result_she_cannot_read_in_an_act_is_its_first_page_and_a_fast_engines_is_whole() {
    let at = |reads: Option<u32>| allocate(262_144, ActClaims { reads, ..claims(DELIAS, Vec::new(), 9) });
    let seconds = 4_500.0;
    let slow = at(Some((9.5 * seconds) as u32));
    let NewestShown::Page { tokens } = slow.newest_shown() else { panic!("test: paged, not {:?}", slow.newest_shown()) };
    // beside it this act reads its input 500, her last move 200, grounding's handles 300 and an unheld head 5,000
    assert_eq!(tokens, 42_750 - 6_000);
    let whole = at(None);
    assert_eq!((whole.newest_shown(), whole.granted(id::NEWEST)), (NewestShown::Whole, 86_000), "unmeasured: the window alone");
    assert_eq!(at(Some((175.0 * seconds) as u32)), whole, "a fast engine's plan is the plan it was");
}

// what this catches: tokens the engine has already read charged against her time, so a mind with a long view could
// read nothing new; or a page below its least when time leaves none.
#[test]
fn only_what_is_new_to_the_engine_spends_her_time_and_a_page_keeps_its_least() {
    let mut held = claims(DELIAS, Vec::new(), 9);
    held.view_held = 150_000;
    held.framing.held = Some(vec![0]);
    held.tools.held = Some(vec![0]);
    held.reads = Some(10_000);
    assert_eq!(reading::left_for_newest(&held), reading::TimeLeft::Tokens(9_000), "her view and her held head are read already");
    held.reads = Some(100);
    assert_eq!(allocate(262_144, held).newest_shown(), NewestShown::Page { tokens: 600 });
}
