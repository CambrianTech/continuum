use super::*;
use crate::genome::composer::Phenotype;

fn gene(path: &str, scale: f64) -> ActiveAdapterRequest {
    ActiveAdapterRequest { name: path.to_owned(), path: path.to_owned(), domain: String::new(), scale }
}

fn composed(proposed: &[ActiveAdapterRequest], held: Option<&[ActiveAdapterRequest]>) -> Composed {
    Composed { proposed: Phenotype { genes: proposed.to_vec() }, held: held.map(|genes| Phenotype { genes: genes.to_vec() }) }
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
