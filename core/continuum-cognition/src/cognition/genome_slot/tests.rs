use super::*;
use crate::genome::composer::Phenotype;

fn gene(path: &str, scale: f64) -> ActiveAdapterRequest {
    ActiveAdapterRequest { name: path.to_owned(), path: path.to_owned(), domain: String::new(), scale }
}

fn composed(proposed: &[ActiveAdapterRequest], held: Option<&[ActiveAdapterRequest]>) -> Composed {
    Composed { proposed: Phenotype { genes: proposed.to_vec() }, held: held.map(|genes| Phenotype { genes: genes.to_vec() }), perception: Perception::Measured }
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
// another activity's blocks, which the engine then clears; and that turn dropping the proposal that waits for her
// view's start, so a changed set would never be adopted (most turns have no line).
#[test]
fn a_turn_with_no_line_carries_what_its_own_blocks_hold_and_keeps_what_waits() {
    let slot = GenomeSlot::default();
    let (here, there) = ([gene("code/owner", 0.5)], [gene("speech", 0.25)]);
    slot.propose(composed(&[gene("routed", 1.0)], Some(&here)));
    assert_eq!(*slot.applied(), here, "in one activity her request carries what its blocks hold");
    slot.keep(Some(Phenotype { genes: there.to_vec() }));
    assert_eq!(*slot.applied(), there, "a turn in another carries that activity's, never the last one's");
    slot.keep(None);
    assert_eq!(*slot.applied(), there, "an activity holding no blocks has nothing to keep: her request is as it was");
    let adopted = slot.adopt_at_start().expect("test: the proposal still waits"); // JUSTIFIED: test fixture
    assert_eq!(*adopted, [gene("routed", 1.0)], "the proposal waited through both turns");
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
                let pending = mind.pending.lock().as_ref().map(|genes| genes[0].path.trim_start_matches('p').to_owned());
                assert_eq!(pending.as_deref(), Some(held.as_str()), "the mirror paired two revisions");
            }
        });
    }
}

// what this catches: a request's genes said under the wrong reason, so the record of her last measured choice
// (`genome::last_applied`) keeps a set she did not choose: one kept from her blocks, an exam's, or one chosen
// without her perception; and a deferred proposal losing the perception it was chosen by before her view adopts it.
#[test]
fn the_slot_says_why_its_set_is_applied() {
    let slot = GenomeSlot::default();
    assert_eq!(slot.worn().why, Why::Held, "a fresh slot chose nothing");
    let (held, routed) = ([gene("speech", 0.2)], [gene("code/owner", 0.4)]);
    assert_eq!(slot.propose(composed(&routed, Some(&held))), Proposed::Deferred);
    assert_eq!((slot.worn().why, slot.applied().as_slice()), (Why::Held, &held[..]), "deferred: her request carries what her blocks hold");
    assert!(slot.adopt_at_start().is_some());
    assert_eq!((slot.worn().why, slot.applied().as_slice()), (Why::Composed(Perception::Measured), &routed[..]), "adopted: her measured choice");
    let unperceived = Composed { perception: Perception::Missing, ..composed(&[], None) };
    assert_eq!(slot.propose(unperceived), Proposed::Applied);
    assert_eq!(slot.worn().why, Why::Composed(Perception::Missing), "no perception: not a choice");
    slot.page_in(Arc::new(routed.to_vec()));
    assert_eq!(slot.worn().why, Why::Exam);
    slot.keep(Some(Phenotype { genes: held.to_vec() }));
    assert_eq!(slot.worn().why, Why::Held);
}
