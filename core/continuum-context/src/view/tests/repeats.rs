//! CONTINUUM-ENGINE section 5 invariant 4: an unchanged observation arrives as a repeat only while the whole it
//! repeats is in front of her.
use super::*;
use crate::cause::{Act, ContentHash, Fingerprint, RefusalKey, ToolEffect};

/// Her acts as one chain, each caused by the one before; each act's content is its raw
/// output's hash, never its labelled rendering (two equal outputs compare equal).
struct Acts(Vec<(&'static str, &'static str, ToolEffect, String, Option<RefusalKey>)>);

/// The call an act made.
struct Attempt {
    verb: &'static str,
    args: &'static str,
    effect: ToolEffect,
}

impl Acts {
    fn push(&mut self, verb: &'static str, args: &'static str, effect: ToolEffect, output: &str) {
        self.0.push((verb, args, effect, output.to_owned(), None));
    }

    /// An act its producer refused before any effect, with this typed key.
    fn push_refused(&mut self, attempt: Attempt, output: &str, key: RefusalKey) {
        self.0.push((attempt.verb, attempt.args, attempt.effect, output.to_owned(), Some(key)));
    }

    /// Her history as of act `n`: the acts before her newest.
    fn through(&self, n: usize) -> Acts {
        Acts(self.0.iter().take(n).cloned().collect())
    }
}

impl Source<String> for Acts {
    fn name(&self) -> &str {
        "acts"
    }
    fn priority(&self) -> u8 {
        5
    }
    fn items(&self) -> Vec<Item<String>> {
        let id = |seq: usize| ElementId::of(&[b"act", &seq.to_be_bytes()]);
        self.0
            .iter()
            .enumerate()
            .map(|(i, (verb, args, effect, output, refused))| {
                let seq = i + 1;
                let cause = if seq == 1 { Cause::Root(crate::cause::Origin::ActivityStart) } else { Cause::Of(id(seq - 1)) };
                let act = Act { fingerprint: Fingerprint::of([(*verb, args.as_bytes())]), effect: *effect, refused: *refused };
                Item::rendered(id(seq), cause, seq.to_string(), format!("[#{seq} {verb}] {output}"), Content::Hashed(ContentHash::of(output)))
                    .with_pointer(format!("[#{seq} {verb}: collapsed; reopen with tool/output act={seq}]"))
                    .with_act(act)
            })
            .collect()
    }
    fn repeat(&self, item: &Item<String>, ancestor: &Item<String>) -> Option<String> {
        Some(format!(
            "[#{} repeat of #{}, outcome unchanged; reopen with tool/output act={}]",
            item.key(),
            ancestor.key(),
            ancestor.key()
        ))
    }

    fn fold(&self, _folded: &[Item<String>]) -> Option<String> {
        None // a fixture that does not exercise folding
    }
}

/// A file she reads whole: far larger than its collapsed pointer, as a real read is.
fn body(name: &str) -> String {
    format!("// {name}\n") + &"fn parse(&mut self) -> Result<Tree, Error> { self.step()?; }\n".repeat(60)
}

fn floors(claims: &[Claim]) -> Vec<usize> {
    claims.iter().map(|claim| claim.floor).collect()
}

// what this catches: the M5 2026-10-30 read loop, the same unchanged file arriving whole
// again and again while the first copy is still in front of her: the second read arrives as
// a repeat naming #1, is counted, and never counts as reading a whole.
#[test]
fn an_unchanged_read_repeated_mid_epoch_arrives_as_a_repeat() {
    let mut acts = Acts(Vec::new());
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full).unwrap(); // unwrap: one grant per claim cannot mismatch
    acts.push("code/read", r#"{"path":"a.rs"}"#, ToolEffect::Observes, &body("a.rs"));
    assert_eq!(view.advance(&[&acts]).repeats, 0);
    acts.push("code/read", r#"{"path":"a.rs"}"#, ToolEffect::Observes, &body("a.rs"));
    let advance = view.advance(&[&acts]);
    assert_eq!(advance.repeats, 1);
    let text = rendered(&view);
    assert_eq!(text.matches(&body("a.rs")).count(), 1, "the whole arrives once");
    assert!(text.contains("[#2 repeat of #1, outcome unchanged; reopen with tool/output act=1]"), "{text}");
    assert!(view.renders("acts", "1"));
    assert!(!view.renders("acts", "2"), "a repeat is never a read of a whole");
    // The receipt says so too: #2 was shown as a repeat of #1, never at `Full` (a reader asking
    // "was this result shown whole?" matches `Full` only).
    let id = |seq: usize| ElementId::of(&[b"act", &seq.to_be_bytes()]);
    let levels: Vec<_> = view.receipt().items.iter().filter(|r| r.element.is_some()).map(|r| (r.element, r.level)).collect();
    assert_eq!(levels, [(Some(id(1)), Level::Full), (Some(id(2)), Level::Repeat { of: id(1) })], "{levels:?}");
}

// what this catches (Benchy on the M5, 2027-01-02, build 8b14ff5483): she asked help for a verb, wrote a note, and
// asked again; the second manual arrived as a repeat of one far up her view and she never made the call (replayed
// offline: 0 of 4 with the repeat line, 4 of 4 with the manual). An act that changed the world between two equal
// observations ends the chain, so the second arrives whole; observations alone, of any period, still repeat.
#[test]
fn an_observation_asked_again_after_she_acted_arrives_whole_and_a_cycle_of_observations_repeats() {
    let manual = body("manual");
    let mut acts = Acts(Vec::new());
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full).unwrap(); // unwrap: one grant per claim cannot mismatch
    acts.push("commands/help", r#"{"name":"code/record/key"}"#, ToolEffect::Observes, &manual);
    view.advance(&[&acts]);
    acts.push("work/note", r#"{"known":["asked"]}"#, ToolEffect::Changes, "OK");
    view.advance(&[&acts]);
    acts.push("commands/help", r#"{"name":"code/record/key"}"#, ToolEffect::Observes, &manual);
    assert_eq!(view.advance(&[&acts]).repeats, 0, "she acted between them: not a cycle");
    assert_eq!(rendered(&view).matches(&manual).count(), 2, "her second manual is in front of her whole");
    // asked a third time with nothing between: that is the cycle
    acts.push("commands/help", r#"{"name":"code/record/key"}"#, ToolEffect::Observes, &manual);
    assert_eq!(view.advance(&[&acts]).repeats, 1);

    // read a, read b, read a, read b: nothing but observations, so the second round repeats the first
    let mut acts = Acts(Vec::new());
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full).unwrap(); // unwrap: one grant per claim cannot mismatch
    for (round, expected) in [(1, 0), (2, 1)] {
        for name in ["a.rs", "b.rs"] {
            let args: &'static str = if name == "a.rs" { r#"{"path":"a.rs"}"# } else { r#"{"path":"b.rs"}"# };
            acts.push("code/read", args, ToolEffect::Observes, &body(name));
            assert_eq!(view.advance(&[&acts]).repeats, expected, "round {round} of {name}");
        }
    }
}

// what this catches (Codex on #6821): a refusal that came before any effect changed nothing, whatever its tool
// declares, so it does not end the chain (she asked, was refused, asked again: still the cycle); and the same rule
// on the route her newest act actually takes, her tail, where the live fault was.
#[test]
fn a_refusal_before_any_effect_keeps_the_chain_and_her_tail_is_judged_by_the_same_rule() {
    let manual = body("manual");
    let help = r#"{"name":"code/record/key"}"#;
    let mut acts = Acts(Vec::new());
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full).unwrap(); // unwrap: one grant per claim cannot mismatch
    acts.push("commands/help", help, ToolEffect::Observes, &manual);
    view.advance(&[&acts]);
    acts.push_refused(Attempt { verb: "code/github/pr-merge", args: r#"{"number":1707}"#, effect: ToolEffect::Changes }, REFUSED, review_gap(b"87e6bfaa"));
    view.advance(&[&acts]);
    acts.push("commands/help", help, ToolEffect::Observes, &manual);
    let refused_between = view.judge_tail(&Tail(vec![tail_item(&acts, 3)]), &acts.through(2), |_| Level::Full);
    assert!(refused_between[0].text.contains("repeat of #1"), "nothing changed between them: {}", refused_between[0].text);
    view.append_tail(refused_between);
    acts.push("work/note", r#"{"known":["asked"]}"#, ToolEffect::Changes, "OK");
    view.advance(&[&acts]);
    acts.push("commands/help", help, ToolEffect::Observes, &manual);
    let acted_between = view.judge_tail(&Tail(vec![tail_item(&acts, 5)]), &acts.through(4), |_| Level::Full);
    assert_eq!(acted_between.len(), 1);
    assert!(acted_between[0].text.contains(&manual), "she acted between them: her tail carries the manual whole");
}

// what this catches (Codex on #5652): a cause cycle among earlier acts (1 -> 2 -> 1, a malformed
// chain) looping the ancestor walk forever when a later act arrives under it. Each step must land
// strictly before the last; the walk runs on a thread so a regression fails instead of hanging.
#[test]
fn a_cause_cycle_beneath_an_arrival_ends_the_walk() {
    let (sent, got) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let id = |seq: usize| ElementId::of(&[b"act", &seq.to_be_bytes()]);
        let read = |seq: usize, cause: Cause, output: &str| {
            let act = Act { fingerprint: Fingerprint::of([("code/read", br#"{"path":"a.rs"}"#.as_slice())]), effect: ToolEffect::Observes, refused: None };
            Item::rendered(id(seq), cause, seq.to_string(), output.to_owned(), Content::Hashed(ContentHash::of(output))).with_act(act)
        };
        let items = vec![read(1, Cause::Of(id(2)), "one"), read(2, Cause::Of(id(1)), "two"), read(3, Cause::Of(id(2)), "three")];
        let (_, repeated_of) = super::super::repeat::resolve(&Acts(Vec::new()), items, |_| true, |_| true);
        sent.send(repeated_of).ok();
    });
    let repeated_of = got.recv_timeout(std::time::Duration::from_secs(5));
    assert_eq!(repeated_of, Ok(vec![None, None, None]), "the walk ends at the cycle and finds no repeat");
}

// what this catches: the same output from a tool that changes the world read as "nothing
// happened" (Codex: two appends that both answer OK are two appends), and a tool that
// declares nothing ever rendered as a repeat. (A reopen repeats only an identical reopen whose
// whole she holds: `reopening_the_same_output_again_is_the_repeat_and_the_newest_act_is_judged_too`.)
#[test]
fn only_a_declared_observation_can_repeat() {
    for effect in [ToolEffect::Changes, ToolEffect::Undeclared] {
        let mut acts = Acts(Vec::new());
        let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full).unwrap(); // unwrap: one grant per claim cannot mismatch
        acts.push("tool/x", r#"{"line":"a"}"#, effect, "OK");
        view.advance(&[&acts]);
        acts.push("tool/x", r#"{"line":"a"}"#, effect, "OK");
        assert_eq!(view.advance(&[&acts]).repeats, 0, "{effect:?}");
        assert!(view.renders("acts", "1") && view.renders("acts", "2"), "{effect:?}: both occurrences whole");
    }
}

/// The merge gate's refusal of #1707: its review does not cover this head.
fn review_gap(head: &[u8]) -> RefusalKey {
    RefusalKey::of("merge.review_gap", &[b"3d6b72bf", head])
}

const REFUSED: &str = "[invalid] pull request #1707 links card 3d6b72bf, and its review does not cover the head";

// what this catches: Aiko on the M5, 2026-11-30 19:02-19:12Z: pr-merge refused twelve times with repeats=0, because
// a tool that changes the world (or declares nothing) never repeats. Two refusals its producer confirmed came before
// any effect, with the same typed key, are the same outcome (Codex's review of #6341).
#[test]
fn the_same_request_refused_on_the_same_dependency_is_a_repeat() {
    for effect in [ToolEffect::Changes, ToolEffect::Undeclared] {
        let mut acts = Acts(Vec::new());
        let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full).unwrap(); // unwrap: one grant per claim cannot mismatch
        acts.push_refused(Attempt { verb: "code/github/pr-merge", args: r#"{"number":1707}"#, effect }, REFUSED, review_gap(b"87e6bfaa"));
        assert_eq!(view.advance(&[&acts]).repeats, 0, "{effect:?}");
        acts.push_refused(Attempt { verb: "code/github/pr-merge", args: r#"{"number":1707}"#, effect }, REFUSED, review_gap(b"87e6bfaa"));
        assert_eq!(view.advance(&[&acts]).repeats, 1, "{effect:?}");
        assert!(rendered(&view).contains("[#2 repeat of #1, outcome unchanged"), "{effect:?}");
    }
}

// what this catches: a refusal on a new dependency (the head moved, so a review is owed on another commit) shown as a
// repeat of the old one; the words can be identical, the key is not.
#[test]
fn a_refusal_on_another_dependency_is_not_a_repeat() {
    let mut acts = Acts(Vec::new());
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full).unwrap(); // unwrap: one grant per claim cannot mismatch
    acts.push_refused(Attempt { verb: "code/github/pr-merge", args: r#"{"number":1707}"#, effect: ToolEffect::Changes }, REFUSED, review_gap(b"87e6bfaa"));
    view.advance(&[&acts]);
    acts.push_refused(Attempt { verb: "code/github/pr-merge", args: r#"{"number":1707}"#, effect: ToolEffect::Changes }, REFUSED, review_gap(b"244c059a"));
    assert_eq!(view.advance(&[&acts]).repeats, 0);
    assert!(view.renders("acts", "1") && view.renders("acts", "2"));
}

// what this catches (Codex's review of #6341): an error after dispatch, such as a timeout after the merge succeeded
// remotely, read as "nothing changed" because its words match an earlier one. It carries no refusal key, so it is
// never a repeat: its outcome waits for the completion owner.
#[test]
fn an_error_after_dispatch_is_never_a_repeat_whatever_its_words() {
    let mut acts = Acts(Vec::new());
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full).unwrap(); // unwrap: one grant per claim cannot mismatch
    acts.push("code/github/pr-merge", r#"{"number":1707}"#, ToolEffect::Changes, "[internal] timed out waiting for GitHub");
    view.advance(&[&acts]);
    acts.push("code/github/pr-merge", r#"{"number":1707}"#, ToolEffect::Changes, "[internal] timed out waiting for GitHub");
    assert_eq!(view.advance(&[&acts]).repeats, 0);
}

// what this catches: a repeat pointing at a whole that is not in front of her (collapsed by
// the start, or gone with a turnover), whose reopen would answer another repeat and trap her
// (Codex and Fable on the design). The re-read arrives whole; and a turnover renders an
// earlier repeat as itself.
#[test]
fn a_repeat_needs_its_ancestor_whole_in_this_epoch() {
    let mut acts = Acts(Vec::new());
    acts.push("code/read", r#"{"path":"a.rs"}"#, ToolEffect::Observes, &body("a.rs"));
    acts.push("code/read", r#"{"path":"b.rs"}"#, ToolEffect::Observes, &body("b.rs"));
    let (mut view, start) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], floors).unwrap(); // unwrap: one grant per claim cannot mismatch
    assert_eq!(start.collapsed + start.folded, 2, "the start holds both at their floor");
    assert!(!view.renders("acts", "1"));
    acts.push("code/read", r#"{"path":"a.rs"}"#, ToolEffect::Observes, &body("a.rs"));
    assert_eq!(view.advance(&[&acts]).repeats, 0, "#1 is collapsed: the re-read arrives whole");
    assert!(view.renders("acts", "3"));
    acts.push("code/read", r#"{"path":"a.rs"}"#, ToolEffect::Observes, &body("a.rs"));
    assert_eq!(view.advance(&[&acts]).repeats, 1, "#3 is whole now: #4 repeats it");
    assert!(rendered(&view).contains("[#4 repeat of #3,"));
    view.turn_over(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full).unwrap(); // unwrap: one grant per claim cannot mismatch
    let text = rendered(&view);
    assert!(!text.contains("repeat of"), "a turnover re-renders every item as itself: {text}");
    assert!(view.renders("acts", "4"));
}

// what this catches: an item already sent whole rewritten as a repeat on a later act, which
// changes text she was already sent and breaks the prefix every act appends to. Two equal
// reads arriving in one append both arrive whole (the first was not yet held), and the second
// keeps its whole rendering for the epoch.
#[test]
fn a_rendering_already_sent_is_never_turned_into_a_repeat() {
    let mut acts = Acts(Vec::new());
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full).unwrap(); // unwrap: one grant per claim cannot mismatch
    acts.push("code/read", r#"{"path":"a.rs"}"#, ToolEffect::Observes, &body("a.rs"));
    acts.push("code/read", r#"{"path":"a.rs"}"#, ToolEffect::Observes, &body("a.rs"));
    assert_eq!(view.advance(&[&acts]).repeats, 0);
    let before = rendered(&view);
    acts.push("code/read", r#"{"path":"b.rs"}"#, ToolEffect::Observes, &body("b.rs"));
    let advance = view.advance(&[&acts]);
    assert_eq!((advance.items, advance.repeats), (1, 0), "only the new read arrives");
    assert!(rendered(&view).starts_with(&before));
}

// what this catches (IntelMac, 2026-11-11: one saved output reopened 20+ times, each arriving
// byte-identical, her input equal to her last): an identical reopen whose whole is in front of her
// arriving whole again. It is the repeat; the FIRST reopen still arrives whole (a reopen never
// answers another repeat).
#[test]
fn reopening_the_same_output_again_is_the_repeat() {
    let mut acts = Acts(Vec::new());
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full).unwrap(); // unwrap: one grant per claim cannot mismatch
    acts.push("tool/output", r#"{"outputId":"255452cef96d2177"}"#, ToolEffect::Reopens, &body("saved"));
    assert_eq!(view.advance(&[&acts]).repeats, 0, "the first reopen arrives whole");
    assert!(view.renders("acts", "1"));
    acts.push("tool/output", r#"{"outputId":"255452cef96d2177"}"#, ToolEffect::Reopens, &body("saved"));
    assert_eq!(view.advance(&[&acts]).repeats, 1, "reopening it again, its whole in front of her, is the repeat");
}

/// Her act's tail as a source of its own: one item per entry, keyed apart from her actions but
/// carrying an act's element, cause and identity as given.
struct Tail(Vec<Item<String>>);

impl Source<String> for Tail {
    fn name(&self) -> &str {
        "tail"
    }
    fn priority(&self) -> u8 {
        9
    }
    fn items(&self) -> Vec<Item<String>> {
        self.0.clone()
    }
    fn repeat(&self, item: &Item<String>, ancestor: &Item<String>) -> Option<String> {
        Some(format!("[tail #{} repeat of #{}]", item.key(), ancestor.key()))
    }
    fn fold(&self, _folded: &[Item<String>]) -> Option<String> {
        None // a fixture that does not exercise folding
    }
}

/// Act `seq` of `acts` as her tail renders it: the same element, cause and identity, its own key.
fn tail_item(acts: &Acts, seq: usize) -> Item<String> {
    let mut item = acts.items().remove(seq - 1);
    item.key = format!("act/{seq}/result");
    item
}

// what this catches (the M5, 2026-12-05 03:02:13Z, Aiko: view/actions held 125 tokens of the 6,160 her epoch sent, so
// the price gave the rest away and her view turned over with window to spare): a source's held counted only events keyed
// under its own name, while her act loop joins the epoch through her tail under `tail/…` with her actions' element. What
// the tail sent of an act is that act's source's held, whichever key carried it.
#[test]
fn what_her_tail_sent_of_an_act_is_held_by_her_actions() {
    let mut acts = Acts(Vec::new());
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full).unwrap(); // unwrap: one grant per claim cannot mismatch
    acts.push("code/read", r#"{"path":"a.rs"}"#, ToolEffect::Observes, &body("a.rs"));
    let judged = view.judge_tail(&Tail(vec![tail_item(&acts, 1)]), &Acts(Vec::new()), |_| Level::Full);
    let sent: usize = judged.iter().map(|judged| crate::epoch::Block::chars(&judged.text)).sum();
    view.append_tail(judged);
    view.sent();
    let held = view.claims(&crate::cost::Chars, &[&acts])[0].held;
    assert!(held >= sent, "her actions hold what her tail sent of act 1: held {held} < sent {sent}");
}

// what this catches: her act shown twice, once as her tail showed it and again as her actions offer
// it next act (`#k`), the duplicate `covers` used to prevent: one element, one occurrence.
#[test]
fn an_item_whose_element_the_epoch_shows_under_another_key_is_not_appended() {
    let mut acts = Acts(Vec::new());
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full).unwrap(); // unwrap: one grant per claim cannot mismatch
    acts.push("code/read", r#"{"path":"a.rs"}"#, ToolEffect::Observes, &body("a.rs"));
    let tail = Tail(vec![tail_item(&acts, 1)]);
    let judged = view.judge_tail(&tail, &Acts(Vec::new()), |_| Level::Full);
    assert_eq!(view.append_tail(judged).items, 1, "the tail shows act 1 once served");
    assert_eq!(view.advance(&[&acts]).items, 0, "her actions offer act 1 again: already shown");
    assert!(view.renders("acts", "1") && view.renders("tail", "act/1/result"), "she read act 1 whole, where her tail showed it");
}

/// Her view after act 1, and act 2's tail judged for the prompt she sends, with that prompt as rendered.
fn offered_act_2(acts: &mut Acts) -> Result<(View<String>, Vec<Judged<String>>, String), GrantMismatch> {
    acts.push("code/read", r#"{"path":"a.rs"}"#, ToolEffect::Observes, "result 1");
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&*acts], all_full)?;
    view.advance(&[&*acts]);
    view.sent();
    acts.push("code/github/pr-checks", r#"{"pr":6384}"#, ToolEffect::Observes, "result 2, 536k chars of logs");
    let judged = view.judge_tail(&Tail(vec![tail_item(acts, 2)]), &acts.through(1), |_| Level::Full);
    let sent = [rendered(&view).as_str(), "[#2 code/github/pr-checks] result 2, 536k chars of logs"].join("\n");
    Ok((view, judged, sent))
}

// what this catches (card 4f16c04f; Aris on the M5, 2026-12-11 07:04-08:25Z: prompt 239,207 tokens, reused 25,845, four
// attempts, no turn served): a prompt handed to the engine and never answered left her tail unsent in her view, so the
// next wake's notices landed ahead of it and every attempt re-prefilled the 213k-token result. Offered, it is held at
// her next act in the order it was sent, and what arrived since lands after it: the next prompt extends the sent one.
#[test]
fn a_tail_sent_and_never_answered_is_the_next_acts_prefix() -> Result<(), GrantMismatch> {
    let mut acts = Acts(Vec::new());
    let (mut view, judged, sent) = offered_act_2(&mut acts)?;
    view.offer_tail(judged);
    acts.push("code/read", r#"{"path":"notice.md"}"#, ToolEffect::Observes, "a new notice");
    assert!(view.hold_offered().is_some_and(|held| held.items == 1), "the offered tail is held once");
    view.advance(&[&acts]);
    let next = rendered(&view);
    assert!(next.starts_with(&sent), "the next act's prompt extends the sent one:\n{next}");
    assert!(next.ends_with("[#3 code/read] a new notice"), "what arrived since lands after it:\n{next}");
    assert_eq!(next.matches("536k chars").count(), 1, "act 2 shown once:\n{next}");
    assert!(view.hold_offered().is_none(), "nothing stays offered once held");
    Ok(())
}

// what this catches: an admission the engine refused before holding any of it (her prompt did not fit, her grant moved)
// advancing her view, so a refit could never shrink a tail she never saw.
#[test]
fn a_withdrawn_tail_does_not_advance_her_view() -> Result<(), GrantMismatch> {
    let mut acts = Acts(Vec::new());
    let (mut view, judged, _) = offered_act_2(&mut acts)?;
    let before = rendered(&view);
    view.offer_tail(judged);
    view.withdraw_tail();
    assert!(view.hold_offered().is_none(), "a withdrawn tail is not held");
    assert_eq!(rendered(&view), before, "her view did not advance");
    Ok(())
}

// what this catches (Eitan, the Intel Mac, 2026-12-26): a result far longer than her engine reads in an act, held as sent
// at every resume, so it never came back to the rule that shows it as a page and no act of theirs ended; or that let go of
// for a tail the rule had sized, whose reading would then begin again each time her measured rate fell a little.
#[test]
fn a_tail_she_could_not_read_in_an_act_is_offered_again_and_one_she_could_is_held() -> Result<(), GrantMismatch> {
    let mut acts = Acts(Vec::new());
    let (mut view, judged, _) = offered_act_2(&mut acts)?;
    let before = rendered(&view);
    let chars: usize = judged.iter().map(|judged| judged.text.chars()).sum();
    let reads = |tokens: usize| Some(tokens as u32); // a test's tail
    view.offer_tail(judged);
    for held in [None, reads(chars), reads(chars.div_ceil(2))] {
        assert_eq!(view.release_unreadable(held, &crate::cost::Chars), None, "{held:?}");
    }
    assert_eq!(view.release_unreadable(reads(chars / 2 - 1), &crate::cost::Chars), Some(chars));
    assert!(view.hold_offered().is_none(), "it is not in her view");
    assert_eq!(rendered(&view), before, "so her tail is judged again, and paged");
    Ok(())
}

// what this catches: a restart between the send and the answer losing the offered tail, so the resumed act re-orders
// what the engine's saved page holds.
#[test]
fn a_restored_view_holds_the_tail_it_offered() -> Result<(), Box<dyn std::error::Error>> {
    let mut acts = Acts(Vec::new());
    let (mut view, judged, sent) = offered_act_2(&mut acts)?;
    view.offer_tail(judged);
    let saved = serde_json::to_string(&view)?; // boundary: disk format, the checkpoint a restored view reads back
    let mut restored: View<String> = serde_json::from_str(&saved)?; // boundary: disk format, the checkpoint read back
    assert!(restored.hold_offered().is_some(), "the restored view holds the offered tail");
    assert_eq!(rendered(&restored), sent, "as it was sent");
    Ok(())
}

// what this catches (Eitan, the Intel Mac, 2026-12-26): a prompt interrupted, retried and interrupted again, its view sized
// anew because nothing said it was still unanswered. The retry holds the tail, so it may offer none of its own: that it
// waits is remembered by itself, and over a restart. An answer, a refusal before any of it was held, or a new start ends it.
#[test]
fn a_prompt_waits_for_its_answer_through_retries_and_restarts() -> Result<(), Box<dyn std::error::Error>> {
    let mut acts = Acts(Vec::new());
    let (mut view, judged, _) = offered_act_2(&mut acts)?;
    assert!(!view.unanswered(), "nothing sent");
    view.offer_tail(judged);
    view.hold_offered();
    view.offer_tail(Vec::new());
    let saved = serde_json::to_string(&view)?; // boundary: disk format, the checkpoint a restored view reads back
    let restored = || serde_json::from_str::<View<String>>(&saved); // boundary: disk format, the checkpoint read back
    let mut view = restored()?;
    assert!(view.hold_offered().is_none() && view.unanswered(), "the retry added nothing, and still waits");
    view.append_tail(Vec::new());
    assert!(!view.unanswered(), "answered");
    let mut view = restored()?;
    view.withdraw_tail();
    assert!(!view.unanswered(), "the engine never held it");
    let mut view = restored()?;
    view.turn_over(&crate::cost::Chars, Vec::new(), &[&acts], all_full)?;
    assert!(!view.unanswered(), "a start is a new prompt");
    Ok(())
}

// what this catches: the M5's tail re-prefill (2026-11-06, 2,822 s over 78 acts): her tail sent once
// and re-rendered the next act as an item of her actions, so no prompt was the next one's prefix.
// Joined once served, her tail is the next prompt's prefix, the act it showed never arrives again
// from her actions, and a start renders that act from her actions.
#[test]
fn a_served_tail_is_the_next_acts_prefix_and_its_act_never_arrives_twice() -> Result<(), GrantMismatch> {
    let mut acts = Acts(Vec::new());
    acts.push("code/read", r#"{"path":"a.rs"}"#, ToolEffect::Observes, "result 1");
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full)?;
    view.advance(&[&acts]);
    acts.push("code/read", r#"{"path":"b.rs"}"#, ToolEffect::Observes, "result 2");
    let mut shown = tail_item(&acts, 2);
    shown.full = "result 2 as her tail sent it".to_owned();
    let judged = view.judge_tail(&Tail(vec![shown]), &acts.through(1), |_| Level::Full);
    let sent = [rendered(&view).as_str(), "result 2 as her tail sent it"].join("\n");
    view.append_tail(judged);
    view.sent();
    assert_eq!(rendered(&view), sent, "her view ends with her tail exactly as it was sent");
    acts.push("code/read", r#"{"path":"c.rs"}"#, ToolEffect::Observes, "result 3");
    view.advance(&[&acts]);
    let next = rendered(&view);
    assert!(next.starts_with(&sent), "the next act's prompt extends the sent one");
    assert!(!next.contains("[#2 code/read] result 2"), "act 2 arrived twice:\n{next}");
    view.turn_over(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full)?;
    let started = rendered(&view);
    assert!(started.contains("[#2 code/read] result 2") && !started.contains("as her tail sent it"), "a start renders from her actions:\n{started}");
    Ok(())
}

// what this catches (IntelMac, 2026-11-11: one saved output reopened 20+ times, each arriving
// byte-identical): her newest act riding whole after her view, never judged. Through her tail it is
// judged on arrival against what her history shows whole, and a changed outcome arrives whole.
#[test]
fn her_tail_judges_her_newest_act_against_her_history() {
    let mut acts = Acts(Vec::new());
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full).unwrap(); // unwrap: one grant per claim cannot mismatch
    acts.push("tool/output", r#"{"outputId":"255452cef96d2177"}"#, ToolEffect::Reopens, &body("saved"));
    view.advance(&[&acts]);
    acts.push("tool/output", r#"{"outputId":"255452cef96d2177"}"#, ToolEffect::Reopens, &body("saved"));
    let history = acts.through(1);
    let before = view.render().count();
    let judged = view.judge_tail(&Tail(vec![tail_item(&acts, 2)]), &history, |_| Level::Full);
    assert!(judged[0].text.contains("repeat of #1"), "judged before the send: {}", judged[0].text);
    assert_eq!(view.render().count(), before, "judging appends nothing: a refused render leaves her epoch as it was");
    let appended = view.append_tail(judged);
    assert_eq!(appended.repeats, 1, "reopening it again, its whole in front of her, is the repeat");
    acts.push("tool/output", r#"{"outputId":"255452cef96d2177"}"#, ToolEffect::Reopens, "a different body");
    let changed = view.judge_tail(&Tail(vec![tail_item(&acts, 3)]), &acts.through(2), |_| Level::Full);
    assert_eq!(changed.len(), 1);
    assert!(!changed[0].text.contains("repeat of"), "a changed outcome arrives whole: {}", changed[0].text);
}

// what this catches: her newest result paged by the act's allocation arriving whole anyway, or as a
// summary: it arrives at its page, as its source rendered it.
#[test]
fn a_paged_result_arrives_at_its_page() {
    let mut acts = Acts(Vec::new());
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full).unwrap(); // unwrap: one grant per claim cannot mismatch
    acts.push("code/read", r#"{"path":"big.rs"}"#, ToolEffect::Observes, &body("big.rs"));
    let mut item = tail_item(&acts, 1);
    item.summary = Some("[page 1 of big.rs: lines 1-40 of 61; read on with tool/output act=1 startLine=41]".to_owned());
    let judged = view.judge_tail(&Tail(vec![item]), &Acts(Vec::new()), |_| Level::Page);
    view.append_tail(judged);
    let event = view.epoch.events().last().expect("the page appended"); // expect: append_tail just appended the judged page
    assert_eq!(event.level, Level::Page);
    assert!(event.text.starts_with("[page 1 of big.rs"), "{}", event.text);
}

// what this catches (Benchy on the M5, 2026-11-25: every act refused for 50 minutes after a restart):
// her view already showing her newest act's element (restored at a pointer), so her tail's result was
// dropped as shown while its call, a new element, was sent alone: a call with no result. An exchange is
// one unit: the result follows its call and arrives with it.
#[test]
fn a_call_never_arrives_without_its_result() {
    let mut acts = Acts(Vec::new());
    acts.push("code/read", r#"{"path":"a.rs"}"#, ToolEffect::Observes, &body("a.rs"));
    let (view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&acts], all_full).unwrap(); // unwrap: one grant per claim cannot mismatch
    let call = Item::whole(crate::cause::ElementId::from_u128(0xca11), tail_item(&acts, 1).cause(), "act/1/call", "[call code/read a.rs]".to_owned());
    let mut result = tail_item(&acts, 1);
    result.cause = crate::cause::Cause::Of(call.id());
    let judged = view.judge_tail(&Tail(vec![call, result]), &Acts(Vec::new()), |_| Level::Full);
    assert_eq!(judged.len(), 2, "her call and its result arrive together: {judged:?}");
    let alone = view.judge_tail(&Tail(vec![tail_item(&acts, 1)]), &Acts(Vec::new()), |_| Level::Full);
    assert!(alone.is_empty(), "with nothing new linked to it, an element she already shows is not shown again");
}
