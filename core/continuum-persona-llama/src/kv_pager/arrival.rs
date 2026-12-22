//! An arrival: a mind about to be bound, priced before her bind (UNIFIED-PAGING.md, "The pager"). A bind makes her
//! pages resident whatever the pager decides, so the room is made before it: the driver says who is coming and what
//! her bind will make resident that is not now; the pager lets parked minds go for her in the horizon's order, and
//! says in its own state whether she fits and, when she does not, which bound minds should leave, latest-needed
//! first. The pager chooses, the driver carries it out; neither waits for the other.
//!
//! The M5, 2026-12-18 00:01Z (e2f65df937): three minds of 224k, 649k and 96k tokens were bound beside one another with
//! no such question asked, 58.19 GB against a 55.66 GB working set, and the device failed the step.

use std::collections::HashSet;

use continuum_flow::dataflow::TopicName;
use continuum_persona_engine::persona::PersonaId;
use llama::Page;

/// Where the KV pager says its room, state keyed `Key::ONE`.
pub const KV_ROOM: TopicName = TopicName("persona/kv-room");

/// A mind about to be bound. `attempt` names this arrival: the same mind coming again is a new one, and an answer is
/// read only by the arrival it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Coming {
    pub mind: PersonaId,
    pub attempt: u64,
    pub price: Price,
}

/// What a bind of hers holds resident, and what of it was resident when it was read. The tier prices it; the pager
/// hears it later and reads her residency again, so the need is always taken from a reading, never carried as a number
/// (Codex on 543963bbe7: a baseline sampled at delivery asked too much of a mind who grew on the way, too little of one
/// let go).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Price {
    /// Every byte resident once she is bound: her storage through the pages her prompt reaches.
    pub reach: u64,
    /// Her pages as read when she was priced. `None`: she has no blocks, or they could not be read.
    pub read: Option<Reached>,
}

/// Her first pages a bind reaches, as read once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reached {
    /// How many of her pages ([`pages_reached`]): the one geometry the tier priced and the pager re-reads by.
    pub pages: usize,
    /// Her resident bytes among them ([`resident_within`]): a resident page past them is no part of her bind.
    pub resident: u64,
}

impl Reached {
    /// Her first `pages` of these, read now.
    pub(crate) fn of(pages: &[Page], reached: usize) -> Self {
        Self { pages: reached, resident: resident_within(pages, reached) }
    }
}

impl Price {
    /// The bytes her bind makes resident that are not: all she reaches when what she holds is unknown.
    pub fn need(&self) -> u64 {
        match self.read {
            Some(read) => self.reach.saturating_sub(read.resident),
            None => self.reach,
        }
    }

    /// What a mind who `parked` these bytes may still hold resident past all this bind reaches: a shorter prompt than
    /// her last leaves pages of hers that her need does not cover.
    pub(super) fn beyond(&self, parked: u64) -> u64 {
        parked.saturating_sub(self.reach)
    }
}

/// How many of her `pages` pages of `page_rows` rows each her `rows` reach: the one her first row lands in at least, and
/// never more than she has (none when she has none).
pub(crate) fn pages_reached(page_rows: std::num::NonZeroU32, rows: usize, pages: usize) -> usize {
    match std::num::NonZeroUsize::try_from(page_rows) {
        Ok(page) => rows.div_ceil(page.get()).max(1).min(pages),
        Err(_) => pages.min(1), // a page wider than any row count: her rows fit in her first
    }
}

/// Her resident bytes among her first `reached` pages: a resident page past them is no part of her bind.
pub(crate) fn resident_within(pages: &[Page], reached: usize) -> u64 {
    pages.iter().take(reached).filter(|page| page.resident).map(|page| page.bytes).sum()
}

/// The bytes of `pages` the device is asked to keep resident.
pub(crate) fn resident_of(pages: &[Page]) -> u64 {
    pages.iter().filter(|page| page.resident).map(|page| page.bytes).sum()
}

/// The pager's answer to an arrival, as of the device's own account when it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub coming: Coming,
    /// The bytes she is short of after every parked mind the pager could let go has gone; zero when she fits.
    pub short: u64,
    /// When she is short: the bound minds to leave, latest-needed first. A hint: the driver leaves one only if she is
    /// still bound and idle when it reads this.
    pub leave: Vec<PersonaId>,
    /// How many minds the pager had heard park or leave when it answered: every one is a new answer, so the driver
    /// that made one leave always hears the room change, whether or not her bytes came back.
    pub after: u64,
}

/// The pager's own state: its answer to the arrival it was last told of, none when nobody is coming.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KvRoom {
    pub answer: Option<Answer>,
}

/// The bytes an arrival is short of: everything resident regardless (`others`: weights, compute, the bound minds), the
/// parked minds still resident, and her need, against the device's working set.
pub(super) struct Fit {
    pub working_set: u64,
    pub others: u64,
    pub parked_resident: u64,
    pub need: u64,
}

impl Fit {
    pub(super) fn short(&self) -> u64 {
        self.others.saturating_add(self.parked_resident).saturating_add(self.need).saturating_sub(self.working_set)
    }
}

/// The bound minds that could leave for `coming`, latest-needed first: those off the horizon (nobody asked for them),
/// then the horizon's from its end. Never her.
pub(super) fn leave_order(bound: &HashSet<PersonaId>, by_need: &[PersonaId], coming: PersonaId) -> Vec<PersonaId> {
    let mut off: Vec<PersonaId> = bound.iter().copied().filter(|mind| *mind != coming && !by_need.contains(mind)).collect(); // cold: once per arrival that does not fit
    off.sort_by_key(|mind| mind.0); // a set's order is not one: the same room says the same hint
    off.extend(by_need.iter().rev().copied().filter(|mind| *mind != coming && bound.contains(mind)));
    off
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mind() -> PersonaId {
        PersonaId(uuid::Uuid::now_v7())
    }

    // what this catches (the M5, 2026-12-18 00:01Z): a bind priced at nothing. 23.7 GB of weights and compute and
    // 26 GB of bound minds left 5.9 GB; a 17 GB mind bound into it and the device failed the step
    #[test]
    fn an_arrival_is_short_by_what_the_working_set_cannot_hold() {
        const GB: u64 = 1 << 30;
        let short = |others, parked_resident| Fit { working_set: 55 * GB, others, parked_resident, need: 17 * GB }.short();
        assert_eq!(short(49 * GB, 0), 11 * GB);
        assert_eq!(short(30 * GB, 8 * GB), 0, "she fits beside the parked minds still resident");
        assert_eq!(short(30 * GB, 9 * GB), GB, "a parked mind the host kept counts: only reclaimed bytes are room");
    }

    // what this catches (Codex on 543963bbe7): her need kept as it was priced while her pages moved before the pager heard
    // it. 12 reached with 4 resident needs 8; 4 once 8 are resident, 12 once none are, and all of it when unreadable
    #[test]
    fn her_need_follows_what_is_resident_now() {
        let at = |resident| Some(Reached { pages: 3, resident });
        let priced = Price { reach: 12, read: at(4) };
        assert_eq!(priced.need(), 8);
        let read = |read| Price { read, ..priced }.need();
        assert_eq!((read(at(8)), read(at(0)), read(at(13)), read(None)), (4, 12, 0, 12));
    }

    // what this catches (Codex on 73358e78e1): a mind who parked 16 coming back at 4 and unreadable, counted at 4 while
    // the parked bytes were taken off the device's at 16: 12 that may be resident read as room, and as a fit
    #[test]
    fn an_unread_minds_longer_parking_is_counted_past_her_shorter_prompt() {
        let unread = Price { reach: 4, read: None };
        assert_eq!(unread.need() + unread.beyond(16), 16, "all she may hold, once");
        assert_eq!(Price { reach: 20, ..unread }.beyond(16), 0, "a longer prompt covers it");
        let short = |parked_resident| Fit { working_set: 20, others: 6, parked_resident, need: unread.need() }.short();
        assert_eq!((short(unread.beyond(16)), short(0)), (2, 0), "without it she is told she fits");
    }

    // what this catches: the soonest-needed bound mind asked to leave (her next turn rebinds her at once), the arriving
    // mind named as her own victim, or a bound mind nobody asked for kept while a needed one leaves
    #[test]
    fn the_latest_needed_bound_mind_leaves_first_and_never_the_one_coming() {
        let (soon, later, coming, stray) = (mind(), mind(), mind(), mind());
        let bound = HashSet::from([soon, later, coming, stray]);
        assert_eq!(leave_order(&bound, &[soon, coming, later], coming), vec![stray, later, soon]);
        let parked = mind(); // on the horizon, not bound: nothing of hers to unbind
        assert_eq!(leave_order(&bound, &[parked, soon], coming), {
            let mut off = vec![later, stray];
            off.sort_by_key(|mind| mind.0);
            off.push(soon);
            off
        });
    }

    // what this catches: nobody bound but her (one stream, or the first bind after a start): the hint must be empty so
    // the driver binds her rather than waiting for a victim that does not exist
    #[test]
    fn with_nobody_else_bound_nobody_is_asked_to_leave() {
        let coming = mind();
        assert!(leave_order(&HashSet::from([coming]), &[coming], coming).is_empty());
        assert!(leave_order(&HashSet::new(), &[], coming).is_empty());
    }
}
