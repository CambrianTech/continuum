use super::*;
use crate::genome::composer::{Matched, Phenotype};

fn gene(path: &str, scale: f64) -> ActiveAdapterRequest {
    ActiveAdapterRequest { name: path.to_owned(), path: path.to_owned(), domain: String::new(), scale }
}

/// What the composer answers for a turn in `activity`, where she may run `runnable`.
fn composed_in(activity: u128, runnable: &[&str], proposed: &[ActiveAdapterRequest], held: Option<&[ActiveAdapterRequest]>) -> Composed {
    let blocks = Stream::of(uuid::Uuid::from_u128(7), uuid::Uuid::from_u128(activity));
    let runnable = runnable.iter().map(|path| (*path).to_owned()).collect();
    Composed { blocks, runnable, proposed: Phenotype { genes: proposed.to_vec() }, held: held.map(|genes| Phenotype { genes: genes.to_vec() }), matched: Matched::Weighed }
}

fn composed(proposed: &[ActiveAdapterRequest], held: Option<&[ActiveAdapterRequest]>) -> Composed {
    composed_in(1, &[], proposed, held)
}

// what this catches (card c4905d7f; Benchy on the M5, 2026-11-29: 131,083 tokens re-prefilled at a
// mid-epoch set change): a proposal that differs from what her blocks hold reaching the request
// before her view starts, through any number of turns whose routing drifts.
#[test]
fn a_changed_proposal_waits_for_her_view_to_start_while_the_request_carries_the_held_set() {
    let slot = GenomeSlot::default();
    let held = [gene("code/owner", 0.5), gene("speech", 0.5)];
    assert_eq!(slot.propose(composed(&held, None)), Proposed::Applied, "cold: nothing to keep");
    for turn in 0..20 {
        let drifted = [gene("code/owner", 0.3 + f64::from(turn) / 100.0)];
        assert_eq!(slot.propose(composed(&drifted, Some(&held))), Proposed::Deferred);
        assert_eq!(*slot.applied(), held, "turn {turn}: the request carries the held set bit-identical");
    }
    let adopted = slot.adopt_at_start().expect("test: a proposal was pending"); // JUSTIFIED: test fixture
    assert_eq!(*adopted, [gene("code/owner", 0.49)], "the start adopts the latest proposal");
    assert_eq!(*slot.applied(), *adopted);
    assert_eq!(slot.adopt_at_start(), None, "a start with nothing pending changes nothing");
}

// what this catches: the restart case, where the cycle starts empty while the engine resumed her
// blocks; a proposal equal to the held basis must apply (not defer behind an empty request), and a
// scale that only differs below the f32 the engine applies is the same basis.
#[test]
fn a_proposal_equal_to_her_held_basis_applies_at_once() {
    let slot = GenomeSlot::default();
    let held = [gene("speech", f64::from(0.179_f32)), gene("code/owner", f64::from(0.149_f32))];
    let same_reordered = [gene("code/owner", f64::from(0.149_f32)), gene("speech", f64::from(0.179_f32))];
    assert_eq!(slot.propose(composed(&same_reordered, Some(&held))), Proposed::Applied);
    assert_eq!(*slot.applied(), same_reordered);
    assert_eq!(slot.adopt_at_start(), None);
}

// what this catches: a gene exam or eval paging a genome in while a proposal waits; the exam must
// measure exactly the genome it set, so the stale proposal must not be adopted at the next start.
#[test]
fn a_page_in_applies_now_and_drops_what_was_pending() {
    let slot = GenomeSlot::default();
    slot.propose(composed(&[gene("a", 1.0)], Some(&[gene("b", 1.0)])));
    slot.page_in(Arc::new(vec![gene("exam", 1.0)]));
    assert_eq!(*slot.applied(), [gene("exam", 1.0)]);
    assert_eq!(slot.adopt_at_start(), None);
}

// what this catches (Codex on #6326 at 6ccd87ee8): the order between an exam's page-in and her
// view's start. A page-in after an adoption is what her request carries; an adoption after a page-in
// adopts nothing, because the page-in dropped what was pending.
#[test]
fn a_page_in_and_an_adoption_are_ordered_steps() {
    let slot = GenomeSlot::default();
    slot.propose(composed(&[gene("routed", 1.0)], Some(&[gene("held", 1.0)])));
    assert!(slot.adopt_at_start().is_some());
    slot.page_in(Arc::new(vec![gene("exam", 1.0)]));
    assert_eq!(*slot.applied(), [gene("exam", 1.0)], "the page-in after the adoption is carried");
    slot.propose(composed(&[gene("routed", 1.0)], Some(&[gene("exam", 1.0)])));
    slot.page_in(Arc::new(vec![gene("exam2", 1.0)]));
    assert_eq!(slot.adopt_at_start(), None, "the page-in dropped the pending set");
    assert_eq!(*slot.applied(), [gene("exam2", 1.0)]);
}

// what this catches (the M5, 2026-12-25: 16 moves between two rooms prefilled 539,039 tokens again; each activity
// now continues its own stream): a turn with nothing said carrying the genes of the activity her last turn was in to
// another activity's blocks, which the engine then clears; and that turn dropping the set that waits for its view's start,
// so a changed set would never be adopted (most turns have no line). And (Codex on #6633) a view of one activity adopting
// the set chosen for another, or one with a gene retired since, in her live cycle or in her mind cycle, its mirror.
#[test]
fn what_waits_is_adopted_only_by_its_own_activity_and_only_while_it_may_run() {
    let (a, b) = (1, 2);
    let (here, there, routed) = ([gene("code/owner", 0.5)], [gene("speech", 0.25)], [gene("routed", 1.0)]);
    let all = ["code/owner", "speech", "routed"];
    let slot = GenomeSlot::default();
    assert_eq!(slot.propose(composed_in(a, &all, &routed, Some(&here))), Proposed::Deferred);
    assert_eq!(*slot.applied(), here, "in one activity her request carries what its blocks hold");

    slot.keep(composed_in(b, &all, &there, Some(&there)));
    assert_eq!(*slot.applied(), there, "a turn in another carries that activity's, never the last one's");
    let mind = GenomeSlot::default();
    mind.mirror(&slot);
    for (whose, slot) in [("live", &slot), ("mirror", &mind)] {
        assert_eq!(slot.adopt_at_start(), None, "{whose}: its view starts, and adopts nothing chosen for the first");
        assert_eq!(*slot.applied(), there, "{whose}");
    }

    // what this catches (Codex, card 10503fbf): a turn whose genes could not be read sent in the last activity's, or bare after
    // a restart; one who was read and has none taken for it; and the refusal outliving the next reading
    slot.unread(Unread::NoBase);
    assert_eq!((slot.adopt_at_start(), slot.why_unread()), (None, Some(Unread::NoBase)), "nothing is adopted unchecked");
    slot.keep(composed_in(a, &all, &here, Some(&here)));
    assert_eq!(slot.why_unread(), None);
    assert_eq!(slot.adopt_at_start().as_deref(), Some(&routed.to_vec()), "it waited through the turns elsewhere");

    slot.propose(composed_in(a, &all, &routed, Some(&here)));
    slot.keep(composed_in(a, &["code/owner", "speech"], &here, Some(&here)));
    assert_eq!(slot.adopt_at_start(), None, "a gene of it was retired while it waited");
    slot.keep(composed_in(a, &["speech"], &[], None));
    assert!(slot.applied().is_empty(), "the gene its blocks hold was retired: it is not carried on");
    assert_eq!(slot.why_unread(), None, "she has none, and that was read");
    assert_eq!(GenomeSlot::default().why_unread(), None, "nothing was asked of a slot nobody composes for");
}

// what this catches: an ask answered by two ticks (a second composition for a turn that asked once), or carried
// into her mind cycle by the mirror, so her private turn would answer her live turn's ask.
#[test]
fn an_ask_is_answered_once_and_is_her_own_cycles() {
    let (live, mind) = (GenomeSlot::default(), GenomeSlot::default());
    live.ask(Asked::By("the scheduler".into()));
    mind.mirror(&live);
    assert_eq!(mind.asked(), None, "the mirror copies her genes, never her live turn's ask");
    assert_eq!(live.asked(), Some(Asked::By("the scheduler".into())));
    assert_eq!(live.asked(), None, "taken by the tick that answered it");
    live.ask(Asked::Kept);
    live.ask(Asked::By("a later line".into()));
    assert_eq!(live.asked(), Some(Asked::By("a later line".into())), "the newest ask is the turn's");
}

// what this catches (Codex): a scene that changes every second weighing her genes at each view of a call where none fits,
// or a need that never embedded counted as an answer, so she watches with nothing she learned until someone speaks.
#[test]
fn a_stream_is_chosen_for_once_none_included_and_never_by_a_need_that_was_not_weighed() {
    let slot = GenomeSlot::default();
    let (call, desk) = (composed_in(1, &["speech"], &[], None), composed_in(2, &["speech"], &[gene("speech", 1.0)], None));
    let (in_call, at_desk) = (call.blocks, desk.blocks);
    assert!(!slot.chosen(in_call));
    slot.propose(Composed { matched: Matched::Undecided, ..call.clone() });
    slot.keep(call.clone());
    assert!(!slot.chosen(in_call), "nothing was weighed for it");
    slot.propose(call);
    assert!(slot.chosen(in_call), "that none fits is an answer");
    assert!(!slot.chosen(at_desk), "and only of this activity");
    slot.propose(desk);
    let mind = GenomeSlot::default();
    mind.mirror(&slot);
    assert!(mind.chosen(at_desk));
}

#[cfg(feature = "stress-tests")]
mod stress {
    use super::*;

    // what this catches (Codex on #6326 at 6ccd87ee8): an adoption that takes the pending set,
    // releases the guard and then stores it, overwriting an exam's page-in made in between. Whatever
    // the interleaving, the exam's set is the last write: adopted first, the page-in follows it;
    // paged in first, nothing is pending to adopt.
    #[test]
    fn a_page_in_racing_her_view_start_is_never_overwritten_by_the_older_adoption() {
        for round in 0..20_000 {
            let slot = GenomeSlot::default();
            slot.propose(composed(&[gene("routed", 1.0)], Some(&[gene("held", 1.0)])));
            let ready = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    ready.wait();
                    slot.adopt_at_start();
                });
                scope.spawn(|| {
                    ready.wait();
                    slot.page_in(Arc::new(vec![gene("exam", 1.0)]));
                });
            });
            assert_eq!(*slot.applied(), [gene("exam", 1.0)], "round {round}: the exam's page-in was overwritten");
        }
    }

    // what this catches: a mirror reading the source's applied and pending sets at two different
    // revisions, so her mind cycle carried one turn's held set beside another turn's proposal.
    #[test]
    fn a_mirror_copies_one_revision_of_its_source() {
        let live = GenomeSlot::default();
        let mind = GenomeSlot::default();
        let revision = |i: u32| composed(&[gene(&format!("p{i}"), 1.0)], Some(&[gene(&format!("h{i}"), 1.0)]));
        live.propose(revision(0));
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for i in 1..20_000 {
                    live.propose(revision(i));
                }
                done.store(true, std::sync::atomic::Ordering::Release);
            });
            while !done.load(std::sync::atomic::Ordering::Acquire) {
                mind.mirror(&live);
                let held = mind.applied()[0].path.trim_start_matches('h').to_owned();
                let pending = mind.pending.lock().sets.values().next().map(|genes| genes[0].path.trim_start_matches('p').to_owned());
                assert_eq!(pending.as_deref(), Some(held.as_str()), "the mirror paired two revisions");
            }
        });
    }
}

#[test]
fn a_resumed_base_only_stream_takes_its_first_genes_before_dispatch() {
    let slot = GenomeSlot::default();
    let first = [gene("vision", 0.75), gene("owner", 0.25)];
    assert_eq!(slot.propose(composed(&[], Some(&[]))), Proposed::Applied);
    assert!(slot.applied().is_empty());
    assert_eq!(slot.propose(composed(&first, Some(&[]))), Proposed::Applied);
    assert_eq!(*slot.applied(), first);
    assert_eq!(slot.adopt_at_start(), None);
    // Once her stream has a basis, a routing adjustment still waits for a fresh view.
    let next = [gene("vision", 0.5), gene("owner", 0.5)];
    assert_eq!(slot.propose(composed(&next, Some(&first))), Proposed::Deferred);
    assert_eq!(*slot.applied(), first);
    assert_eq!(*slot.adopt_at_start().unwrap(), next); // the deferred set is what a start adopts; none fails the test
}
