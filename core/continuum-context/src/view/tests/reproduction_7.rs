//! Reproduction 7 (the dyno, the M5 2026-11-04): her recorded items driven through the act's one allocation and her
//! view. It drives a whole `View`, so it lives with the view: the allocation below it never imports the view.

use crate::allocation::tests::{reply, view_source};
use crate::allocation::{allocate, id, start_shares, ActClaims, Head, Leveled, Newest, Rungs, Span, StartSource, TrainedContext, ViewClaim};
use crate::fixtures::Fake;
use crate::price::ContextPrice;
use crate::source::Source;
use crate::view::{claims as view_claims, Claim, View};

/// One recorded fact and its receipt, the dyno's shape (fable/dyno `capacity/dyno/2026-11-04.json`).
#[derive(serde::Deserialize)]
struct Fact<T> {
    value: T,
    receipt: String,
}

/// Aris's view that day, as the dyno records it.
#[derive(serde::Deserialize)]
struct ArisView {
    view_tokens: usize,
    append_chars_per_act: [usize; 2],
    prompt_tokens: usize,
}

/// The 2026-11-04 recorded inputs reproduction 7 is driven by (`2026-11-04.json` beside this file).
#[derive(serde::Deserialize)]
struct Recorded {
    aris_view: Fact<ArisView>,
    aris_acts: Fact<usize>,
    aris_window: Fact<u32>,
    head_chars: Fact<usize>,
    reply_tokens: Fact<u32>,
    m5_prefill_tok_per_s_large: Fact<usize>,
}

/// The day's recording; every fact carries its receipt.
fn recorded() -> Recorded {
    let day: Recorded = serde_json::from_str(include_str!("2026-11-04.json")).expect("test: the recording parses"); // JUSTIFIED: test fixture
    for receipt in [
        &day.aris_view.receipt,
        &day.aris_acts.receipt,
        &day.aris_window.receipt,
        &day.head_chars.receipt,
        &day.reply_tokens.receipt,
        &day.m5_prefill_tok_per_s_large.receipt,
    ] {
        assert!(!receipt.is_empty(), "a recorded number without a receipt is not a receipt");
    }
    day
}


/// Prompt tokens of ASCII text, in the faculty's estimate unit (`token_estimate`).
fn tokens(chars: usize) -> usize {
    chars / continuum_base::token_estimate::GUARD_CHARS_PER_TOKEN
}

/// A read's output of `chars` characters, in lines (so it has an output summary level).
fn output(act: usize, chars: usize) -> String {
    let line = format!("act {act}: a line of the file she read, as long as source lines run\n");
    line.repeat(chars / line.len() + 1)
}

/// One act of the epoch policy over recorded items: the act's one allocation, then her view kept,
/// or turned over at the start the plan's arithmetic sizes. Answers (prompt tokens, prefill tokens,
/// turned over).
fn act_through_the_view(day: &Recorded, view: &mut View<String>, sources: &[&dyn Source<String>], appended_tokens: usize) -> (usize, usize, bool) {
    let source_claims = view_claims(&crate::cost::Chars, sources);
    let as_claim = |claim: &Claim| view_source(&claim.source, claim.priority, tokens(claim.floor) as u32, tokens(claim.full) as u32);
    let act_claims = ActClaims { reads: None,
        framing: Head::free(Leveled::one(Rungs::whole(tokens(day.head_chars.value) as u32))),
        required: Leveled::default(),
        newest: Newest::Absent,
        tools: Head::default(),
        grounding: Leveled::default(),
        last_move: Leveled::default(),
        history: Span::default(),
        reply: reply(day.reply_tokens.value, day.reply_tokens.value, 8),
        view: source_claims.iter().map(as_claim).map(ViewClaim::from).collect(),
        view_held: tokens(view.held_total(&crate::cost::Chars)) as u32,
        price: ContextPrice::Unmeasured,
        trained: TrainedContext::Unreported,
    };
    let plan = allocate(day.aris_window.value, act_claims);
    assert!(plan.irreducible_shortfall().is_none(), "her working set fits her window: no grant growth");
    let view_tokens = tokens(view.chars());
    if view_tokens <= (plan.view_granted() + plan.room()) as usize {
        return (tokens(day.head_chars.value) + view_tokens, appended_tokens, false);
    }
    let start = plan.start_room();
    let grant_of = |claim: &Claim| plan.plan.of(&format!("{}{}", id::VIEW, claim.source)).cloned();
    view.turn_over(&crate::cost::Chars, Vec::new(), sources, |claims: &[Claim]| {
        let starts: Vec<StartSource> = claims
            .iter()
            .map(|claim| {
                let grant = match grant_of(claim) {
                    Some(granted) => granted.allocated_tokens,
                    None => 0, // an unclaimed source starts collapsed: no tokens granted
                };
                StartSource { priority: claim.priority, fixed: false, required: false, floor: tokens(claim.floor) as u32, grant, newest: 0 }
            })
            .collect();
        start_shares(start, &starts)
            .expect("test: no required floor in this start") // JUSTIFIED: test fixture
            .iter()
            .zip(claims)
            .map(|(&share, claim)| (share as usize * claim.full) / tokens(claim.full).max(1))
            .collect()
    })
    .expect("test: the grants answer every claim"); // JUSTIFIED: test fixture
    let prompt = tokens(day.head_chars.value) + tokens(view.chars());
    (prompt, prompt, true)
}

// what this catches (the dyno's reproduction 7; the M5, 2026-11-04 18:49-19:22Z): history kept
// verbatim. Aris appended 17-43k chars an act on a ~44k-token view, her prompts reached ~89k
// tokens and turned over on most acts (at 148 tok/s a cold re-prefill of 89k is ~600 s). Driven
// by her recorded items through the act's one allocation and the view: every prompt fits her
// window, older items collapse to a level she re-expands by handle, her newest item stays whole,
// and nothing asks for a bigger grant. Reports prompt and prefill tokens per act, verbatim vs the
// view (no fixed target; run with --nocapture).
#[test]
fn reproduction_7_an_overflowing_view_collapses_older_items_and_prompt_tokens_stay_at_the_working_set() {
    let day = recorded();
    let mut actions = Fake::shaped("actions", 4);
    let seed_chars = day.aris_view.value.view_tokens * continuum_base::token_estimate::GUARD_CHARS_PER_TOKEN;
    let seeds = 4;
    for n in 0..seeds {
        actions.push(&format!("seed{n}"), &output(n, seed_chars / seeds));
    }
    let whole = |claims: &[Claim]| claims.iter().map(|claim| claim.full).collect();
    let (mut view, _) = View::start(&crate::cost::Chars, Vec::new(), &[&actions as &dyn Source<String>], whole).expect("test: a start"); // JUSTIFIED: test fixture
    let mut verbatim = tokens(day.head_chars.value) + tokens(view.chars());
    let mut rows = Vec::new();
    for act in 0..day.aris_acts.value {
        let appended = day.aris_view.value.append_chars_per_act[act % 2];
        let key = format!("act{act}");
        actions.push(&key, &output(act, appended));
        verbatim += tokens(appended);
        let advance = view.advance(&[&actions as &dyn Source<String>]);
        let (prompt, prefill, turned_over) = act_through_the_view(&day, &mut view, &[&actions as &dyn Source<String>], tokens(advance.chars));
        view.sent();
        assert!(
            prompt + day.reply_tokens.value as usize <= day.aris_window.value as usize,
            "act {act}: prompt {prompt} + reply over her {} window",
            day.aris_window.value
        );
        assert!(view.renders("actions", &key), "act {act}: her newest item is shown, whole or at its summary");
        rows.push((act, verbatim, prompt, prefill, turned_over));
    }
    let seed0 = crate::cause::ElementId::of(&[b"seed0".as_slice()]);
    let oldest = view.receipt().items.into_iter().find(|rendered| rendered.element == Some(seed0));
    assert!(
        oldest.is_none_or(|rendered| rendered.level != crate::level::Level::Full),
        "her oldest read is at a level she re-expands by handle, never kept verbatim"
    );
    assert!(rows.iter().any(|row| row.1 > day.aris_window.value as usize), "precondition: verbatim history outgrows her window (red before)");
    println!("recorded that day: her prompts reached {} tokens", day.aris_view.value.prompt_tokens);
    println!("act | verbatim prompt | view prompt | prefill | turned over | prefill s at {} tok/s", day.m5_prefill_tok_per_s_large.value);
    for (act, verbatim, prompt, prefill, turned_over) in &rows {
        println!("{act} | {verbatim} | {prompt} | {prefill} | {turned_over} | {}", prefill / day.m5_prefill_tok_per_s_large.value);
    }
}
