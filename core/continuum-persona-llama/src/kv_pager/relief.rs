//! Relief's plan, a page at a time (UNIFIED-PAGING.md, "The pager"). A page is one run of a parked mind's rows in every
//! layer's K and V, kept resident or let go together, so relief gives back what an arrival or the host lacks and no
//! more. On the M5 2026-12-21 15:58Z relief could only let a whole mind go: a 1 GB deficit let a 6.6 GB mind go, she
//! refaulted all of it 1.7 s later (97-103 ms a bind), and the two minds sharing a stream did that 20 times a minute.
//!
//! The plan is pure: the pager reads each parked mind's pages and rank, this decides which to keep, which to let go and
//! which to bring back, and the pager does it. Every page of a mind is read at each of her steps, so which of her pages
//! goes first changes no refault; her oldest go first and the page her next write lands in goes last.

use std::collections::HashMap;

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::Measured;
use continuum_sage::decide::Slack;
use llama::{Page, PageRun};

/// One parked mind's page, as relief weighs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Slot {
    pub mind: PersonaId,
    pub page: u32,
    pub bytes: u64,
    pub resident: bool,
}

/// How soon a parked mind steps again, as the horizon last said it: the order relief keeps her pages in.
#[derive(Debug, Clone, Copy)]
pub(super) enum Seen {
    /// On the horizon: frames since she last stepped (unmeasured: she has not stepped this incarnation) and her slack.
    Waiting { unserved: Measured<u64>, slack: Slack },
    /// Off it: her hosting ended or she has nothing to do; her pages are the first to go.
    Off,
    IdleExternal,
}

impl Seen {
    pub(super) fn parked(demand: Option<Self>, standing: super::Standing) -> Self {
        match (demand, standing) {
            (Some(active @ Self::Waiting { .. }), _) => active,
            (_, super::Standing::Resident) => Self::Off,
            (_, super::Standing::External) => Self::IdleExternal,
        }
    }
}

/// Her expected reuse, most first. Frames since she stepped are her reuse: the Core visits minds in turn, so the mind it
/// served last is the one it serves again soonest (the M5 12-21: the mind let go was back in 1.7 s, while a waiting
/// mind kept 4.25 GB resident for minutes). Unmeasured is not cold: a mind who has not stepped yet is weighed at the
/// node's median gap among those who have, so a new arrival is not the first let go before anything is known of her.
/// Slack breaks a tie; it never keeps a page relief needs.
pub(super) fn ranked(seen: &HashMap<PersonaId, Seen>) -> Vec<PersonaId> {
    let mut measured: Vec<u64> = seen.values().filter_map(|seen| match seen {
        Seen::Waiting { unserved: Measured::Value(frames), .. } => Some(*frames),
        _ => None,
    }).collect(); // cold: one read of the horizon per relief pass, on the pager's worker, never the Core's step
    measured.sort_unstable();
    let prior = measured.get(measured.len().saturating_sub(1) / 2).copied(); // the lower median: a newcomer is never ranked colder than half the node
    let mut minds: Vec<(u8, u64, Option<Slack>, PersonaId)> = seen.iter().map(|(&mind, seen)| match *seen {
        Seen::Waiting { unserved: Measured::Value(frames), slack } => (0, frames, Some(slack), mind),
        Seen::Waiting { unserved: Measured::Unmeasured, slack } => match prior {
            Some(prior) => (0, prior, Some(slack), mind),
            None => (0, 0, Some(slack), mind), // no mind measured yet: every one is equally unknown, and slack orders them
        },
        Seen::Off => (1, 0, None, mind),
        Seen::IdleExternal => (2, 0, None, mind),
    }).collect(); // cold: the sort key per parked mind, once a relief pass on the pager's worker
    minds.sort_by_key(|&(off, frames, slack, mind)| (off, frames, slack, mind.0));
    minds.into_iter().map(|(_, _, _, mind)| mind).collect() // cold: the ranked minds, once a relief pass
}

/// Every reached page of the parked minds, most worth keeping first: minds by `ranked`, and within a mind her newest
/// page first (her next write lands there), so her oldest are the first of hers to go.
pub(super) fn slots(ranked: &[PersonaId], pages: &HashMap<PersonaId, Vec<Page>>) -> Vec<Slot> {
    ranked.iter().filter_map(|mind| pages.get(mind).map(|pages| (*mind, pages))).flat_map(|(mind, pages)| {
        pages.iter().enumerate().rev().filter(|(_, page)| page.bytes > 0).filter_map(move |(page, held)| {
            u32::try_from(page).ok().map(|page| Slot { mind, page, bytes: held.bytes, resident: held.resident })
        })
    }).collect() // cold: every parked page once a relief pass (16 a mind at most), on the pager's worker
}

/// What relief does: the pages it lets go and brings back, each mind's as runs, and the bytes it keeps resident.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Plan {
    pub let_go: HashMap<PersonaId, Vec<PageRun>>,
    pub bring: HashMap<PersonaId, Vec<PageRun>>,
    pub kept: u64,
    pub given: u64,
}

/// The pages kept within `room`, most worth keeping first. A resident page holds its place before any let-go page comes
/// back, so a steady room never trades one mind's resident pages for another's (the M5 12-12 21:50Z: 77 binds a minute
/// missed when it did); a let-go page comes back only into room left over.
pub(super) fn plan(slots: &[Slot], room: u64) -> Plan {
    let mut plan = Plan::default();
    let (mut going, mut coming): (HashMap<PersonaId, Vec<u32>>, HashMap<PersonaId, Vec<u32>>) = (HashMap::new(), HashMap::new());
    for slot in slots.iter().filter(|slot| slot.resident) {
        if plan.kept + slot.bytes <= room {
            plan.kept += slot.bytes;
        } else {
            plan.given += slot.bytes;
            going.entry(slot.mind).or_default().push(slot.page);
        }
    }
    for slot in slots.iter().filter(|slot| !slot.resident) {
        if plan.kept + slot.bytes <= room {
            plan.kept += slot.bytes;
            coming.entry(slot.mind).or_default().push(slot.page);
        }
    }
    for (mind, mut pages) in going {
        plan.let_go.insert(mind, runs(&mut pages));
    }
    for (mind, mut pages) in coming {
        plan.bring.insert(mind, runs(&mut pages));
    }
    plan
}

/// Pages as the fewest runs: one residency change per run of adjacent pages.
pub(super) fn runs(pages: &mut Vec<u32>) -> Vec<PageRun> {
    pages.sort_unstable();
    pages.dedup();
    let mut runs: Vec<PageRun> = Vec::new();
    for &page in pages.iter() {
        match runs.last_mut() {
            Some(run) if run.first + run.count == page => run.count += 1,
            _ => runs.push(PageRun { first: page, count: 1 }),
        }
    }
    runs
}

/// The bytes of `runs` whose residency is now `now` and was not before: what a change did, read back from the fork,
/// never what was planned (Codex on 233668f02d: a refused or partial release counted as given admitted returns against
/// room that never opened).
pub(super) fn changed_bytes(before: &[Page], after: &[Page], runs: &[PageRun], now: bool) -> u64 {
    runs.iter().flat_map(|run| (run.first..run.first.saturating_add(run.count)).filter_map(|page| usize::try_from(page).ok()))
        .filter_map(|page| before.get(page).zip(after.get(page)))
        .filter(|(was, is)| was.resident != now && is.resident == now)
        .map(|(_, is)| is.bytes)
        .sum()
}

/// Which pass and which parking a bring-back was planned in: a unit planned before a newer pass, or before she was
/// bound and parked again, is not done (readiness keeps a preparing unit across acts, readiness/part.rs `follow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    pub pass: u64,
    pub parked: u64,
}

/// The room relief may plan into: what is left after every parked mind whose pages could not be read, her reach held
/// as resident since nothing says it is not.
pub(super) fn plannable(room: u64, unread_reach: u64) -> u64 {
    room.saturating_sub(unread_reach)
}

/// Whether a unit stamped `work` is still the plan for her: she is parked in the same parking, not bound, and the plan
/// for her now is the one it was made from.
pub(super) fn current(work: Stamp, parked: u64, bound: bool, planned: Option<Stamp>) -> bool {
    !bound && work.parked == parked && planned == Some(work)
}

/// What may come back this pass: the plan's returns only when every planned release landed. A release refused or
/// short leaves the room unopened, so nothing is brought into it; the next pass plans again from what is resident.
pub(super) fn admitted(bring: HashMap<PersonaId, Vec<PageRun>>, planned: u64, given: u64) -> HashMap<PersonaId, Vec<PageRun>> {
    if given >= planned { bring } else { HashMap::new() }
}

/// The bytes of the least-worth resident pages that `asked` covers whole: what the host's ask lets go. An ask smaller
/// than a page waits until it has grown to one (the M5 12-17: a host at warn short of 62 MB let a 0.9-3.3 GB mind go).
pub(super) fn whole_pages(slots: &[Slot], asked: u64) -> u64 {
    let mut given = 0u64;
    for slot in slots.iter().rev().filter(|slot| slot.resident) {
        if given + slot.bytes > asked {
            break;
        }
        given += slot.bytes;
    }
    given
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    fn mind() -> PersonaId {
        PersonaId(uuid::Uuid::now_v7())
    }

    fn waiting(frames: u64) -> Seen {
        Seen::Waiting { unserved: Measured::Value(frames), slack: Slack::Unbounded }
    }

    /// A mind's pages: `n` reached pages of `bytes` each, every one resident or none.
    fn pages(n: usize, bytes: u64, resident: bool) -> Vec<Page> {
        vec![Page { bytes, resident }; n]
    }

    // what this catches (replayed from the M5, 2026-12-21 15:58:25Z, build f7b5d49db2): relieved said room 5,654,036,480
    // for the parked minds, 75ece751 (6.6 GB reach, served 1.7 s before) and a waiting mind (4.25 GB, not served for
    // minutes). Whole-mind relief let her 6.6 GB go to cover about 1 GB; she refaulted all of it at her next bind, 20
    // times a minute. A page at a time, the waiting mind's pages go and she keeps nearly all of hers.
    #[test]
    fn a_deficit_takes_its_own_bytes_from_the_least_reused_mind_first() {
        let (her, waits) = (mind(), mind());
        let seen = HashMap::from([(her, waiting(1)), (waits, waiting(400))]);
        let page = 6_606_028_800 / 16; // her reach as sixteen pages
        let held = HashMap::from([(her, pages(16, page, true)), (waits, pages(10, 4_246_732_800 / 10, true))]);
        let plan = plan(&slots(&ranked(&seen), &held), 5_654_036_480);
        assert_eq!(plan.let_go.get(&waits).map(|runs| runs.iter().map(|run| run.count).sum::<u32>()), Some(10), "the waiting mind's pages go first");
        // her reach alone passes the room by 952 MB: three of her oldest pages (1.24 GB) go, never all sixteen
        assert_eq!(plan.let_go.get(&her), Some(&vec![PageRun { first: 0, count: 3 }]));
        assert_eq!(plan.kept, 13 * page);
    }

    // what this catches: with room for part of her, only the part past the room goes, oldest first, never all of her
    #[test]
    fn a_mind_larger_than_the_room_gives_only_what_it_lacks() {
        let her = mind();
        let held = HashMap::from([(her, pages(16, GB, true))]);
        let plan = plan(&slots(&ranked(&HashMap::from([(her, waiting(1))])), &held), 15 * GB);
        assert_eq!(plan.given, GB);
        assert_eq!(plan.let_go.get(&her), Some(&vec![PageRun { first: 0, count: 1 }]), "her oldest page goes");
    }

    // what this catches (Codex 12-21): a hard deficit (zero room) must let go of every parked page, never refuse and
    // never stall; the arrival's answer then names bound minds to leave (arrival.rs), and progress continues
    #[test]
    fn zero_room_lets_every_parked_page_go() {
        let (a, b) = (mind(), mind());
        let held = HashMap::from([(a, pages(3, GB, true)), (b, pages(2, GB, true))]);
        let plan = plan(&slots(&ranked(&HashMap::from([(a, waiting(1)), (b, waiting(2))])), &held), 0);
        assert_eq!((plan.kept, plan.given), (0, 5 * GB));
    }

    // what this catches (Codex 12-21): every mind open and the room steady, a let-go page comes back only into room left
    // over, never by trading another's resident page (77 misses a minute on 12-12)
    #[test]
    fn resident_pages_keep_their_places_and_let_go_pages_come_back_into_free_room() {
        let (soon, later) = (mind(), mind());
        let seen = HashMap::from([(soon, waiting(1)), (later, waiting(9))]);
        let held = HashMap::from([(soon, pages(2, GB, false)), (later, pages(2, GB, true))]);
        let full = plan(&slots(&ranked(&seen), &held), 2 * GB);
        assert!(full.let_go.is_empty() && full.bring.is_empty(), "full: the resident hold, nothing comes back");
        let roomy = plan(&slots(&ranked(&seen), &held), 4 * GB);
        assert_eq!(roomy.bring.get(&soon), Some(&vec![PageRun { first: 0, count: 2 }]), "room for her: her pages come back as one run");
    }

    // what this catches (Codex 12-21): a cold new arrival on the horizon, not yet served, let go before anything is known
    // of her; she is weighed at the node's median gap, after the mind just served and before the one long unserved
    #[test]
    fn an_unmeasured_mind_is_weighed_at_the_nodes_median_never_first_to_go() {
        let (served, new, long, off) = (mind(), mind(), mind(), mind());
        let seen = HashMap::from([
            (served, waiting(1)),
            (new, Seen::Waiting { unserved: Measured::Unmeasured, slack: Slack::Unbounded }),
            (long, waiting(900)),
            (off, Seen::Off),
        ]);
        let order = ranked(&seen);
        let at = |m| order.iter().position(|x| *x == m);
        assert!(at(served) < at(new) && at(new) < at(long) && at(long) < at(off), "{order:?}");
    }

    #[test]
    fn only_idle_external_pages_yield_before_a_parked_resident() {
        use super::super::Standing;
        let (active, resident, idle) = (mind(), mind(), mind());
        let seen = HashMap::from([
            (active, Seen::parked(Some(waiting(10)), Standing::External)),
            (resident, Seen::parked(None, Standing::Resident)),
            (idle, Seen::parked(None, Standing::External)),
        ]);
        let order = ranked(&seen);
        assert_eq!(order, vec![active, resident, idle]);
        let held = HashMap::from([(active, pages(1, GB, true)), (resident, pages(1, GB, true)), (idle, pages(1, GB, true))]);
        let relief = plan(&slots(&order, &held), 2 * GB);
        assert_eq!(relief.let_go, HashMap::from([(idle, vec![PageRun { first: 0, count: 1 }])]));
        assert!(plan(&slots(&order, &held), 3 * GB).let_go.is_empty());
    }

    // what this catches: an ask smaller than one page letting a page go (and a 0.9-3.3 GB mind before pages, 12-17)
    #[test]
    fn the_host_ask_lets_go_only_whole_pages() {
        let her = mind();
        let order = slots(&[her], &HashMap::from([(her, pages(4, GB, true))]));
        assert_eq!(whole_pages(&order, GB - 1), 0);
        assert_eq!(whole_pages(&order, 2 * GB + 5), 2 * GB);
    }

    // what this catches (Codex on 233668f02d): planned bytes counted as given. Only pages whose residency the fork
    // shows changed count: a page refused (still resident) or already let go counts nothing
    #[test]
    fn given_and_brought_are_read_back_never_planned() {
        let before = vec![Page { bytes: GB, resident: true }, Page { bytes: GB, resident: true }, Page { bytes: GB, resident: false }];
        let after = vec![Page { bytes: GB, resident: false }, Page { bytes: GB, resident: true }, Page { bytes: GB, resident: false }];
        let run = [PageRun { first: 0, count: 3 }];
        assert_eq!(changed_bytes(&before, &after, &run, false), GB, "one page went; one refused; one was already gone");
        assert_eq!(changed_bytes(&after, &before, &run, true), GB, "partial bring: only what came back");
        assert_eq!(changed_bytes(&before, &after, &[PageRun { first: 2, count: 9 }], false), 0, "past her pages: nothing");
    }

    // what this catches (Codex on 233668f02d): a release refused (she was bound since) while another mind's return was
    // planned into the room it would have opened
    #[test]
    fn nothing_comes_back_into_room_a_release_did_not_open() {
        let her = mind();
        let bring = || HashMap::from([(her, vec![PageRun { first: 0, count: 2 }])]);
        assert!(admitted(bring(), 2 * GB, GB).is_empty(), "short: nothing comes back this pass");
        assert_eq!(admitted(bring(), 2 * GB, 2 * GB), bring());
    }

    // what this catches (Codex on 233668f02d): a bring-back unit kept across acts (readiness keeps a preparing unit)
    // acting after she was bound and parked again, after a newer plan replaced it, or while she is bound
    #[test]
    fn a_stale_unit_is_never_done() {
        let unit = Stamp { pass: 4, parked: 7 };
        assert!(current(unit, 7, false, Some(unit)));
        assert!(!current(unit, 9, false, Some(Stamp { pass: 4, parked: 9 })), "parked again since");
        assert!(!current(unit, 7, false, Some(Stamp { pass: 5, parked: 7 })), "a newer plan");
        assert!(!current(unit, 7, false, None), "nothing planned for her now");
        assert!(!current(unit, 7, true, Some(unit)), "bound: her bind brought her");
    }

    // what this catches (Codex on 4a8178191c): a parked mind whose pages could not be read is absent from the slots,
    // but her reach is still in `parked`, so the room counted it free and another mind's return was planned into it
    #[test]
    fn an_unread_minds_reach_is_never_room_for_another_return() {
        let other = mind();
        let held = HashMap::from([(other, pages(2, GB, false))]);
        let order = slots(&[other], &held);
        assert_eq!(plan(&order, 4 * GB).bring.get(&other), Some(&vec![PageRun { first: 0, count: 2 }]), "read: room for her");
        assert_eq!(plan(&order, plannable(4 * GB, 3 * GB)).bring.get(&other), Some(&vec![PageRun { first: 1, count: 1 }]),
            "3 GB unread: 1 GB left, so her newest page comes back, never both");
    }

    // what this catches: unreached pages (0 bytes) planned as moves, and adjacent pages moved one call each
    #[test]
    fn pages_move_as_runs_and_unreached_pages_never_move() {
        assert_eq!(runs(&mut vec![5, 1, 2, 3, 7, 6]), vec![PageRun { first: 1, count: 3 }, PageRun { first: 5, count: 3 }]);
        let her = mind();
        let held = vec![Page { bytes: GB, resident: true }, Page { bytes: 0, resident: true }];
        assert_eq!(slots(&[her], &HashMap::from([(her, held)])).len(), 1);
    }
}
