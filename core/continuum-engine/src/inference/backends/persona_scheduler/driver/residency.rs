//! Who is resident in the Core's shared pool of cells (UNIFIED-PAGING, "the pager makes room"; card f3f7b030 slice
//! b2). A mind's window is her address space; the pool only decides which of her rows are in it. When a bind or a step
//! needs more cells than are free, SAGE's residency decision (`decide::cases::residency`) names who gives: another
//! mind's oldest rows, only the deficit, never anyone's newest, the mind back on the Core last first. Whoever gave
//! brings her rows back before her own next step, through the same decision. Nothing waits on a refusal and no whole
//! mind is copied out to make room.
//!
//! What it replaced (the M5 on 8b0ebb41cb, 2026-12-12 01:43-01:58Z): a refused bind handed the active mind off whole
//! and back, 2,051 refusals and 4,102 copies of 1.75 GB in 15 minutes, 3 resident turns.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use continuum_sage::decide::cases::residency::{self, Action, Holder, Outcome, Residency, Situation};
use continuum_sage::decide::{Decided, Decider, Unknown};

use super::*;

/// Why the pool could not be made to hold a step. Each is a defect named, never a wait.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(in crate::inference::backends::persona_scheduler) enum Unroomed {
    /// Every other mind's rows together are fewer than the step lacks: the pool is smaller than one mind's need.
    #[error("{persona:?} needs {need} cells, {free} are free and every other mind's rows cannot cover it")]
    Unfit { persona: PersonaId, need: u32, free: u32 },
    /// The decision deferred or had no free record: the envelope's own contract named why.
    #[error("residency decided nothing: {0}")]
    Undecided(&'static str),
    /// A shrink freed no cells (every row it named was shared): the giver is named, the pool unchanged.
    #[error("{giver:?} gave {asked} rows and freed no cell")]
    NoProgress { giver: PersonaId, asked: u32 },
}

/// What the pool looked like to a step it could not seat: its free cells and the minds bound. Residency's next
/// decision can differ only once one of them has (a shrink, a mind in or out, a turn's rows grown or cut), so a turn
/// blocked on it is offered again then, never polled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Room {
    free: u32,
    bound: usize,
}

/// The residency owner of one engine: its decision, and when each mind last stepped (what the decision weighs).
pub(super) struct Pool {
    decider: Decider<Residency<PersonaId>>,
    stepped: HashMap<PersonaId, Instant>,
}

impl Pool {
    pub(super) fn new(algorithm: &'static str) -> Result<Self, Unknown> {
        let policy = residency::algorithms::<PersonaId>()?.create(algorithm)?;
        Ok(Self { decider: Decider::new(policy, residency::DECISIONS), stepped: HashMap::new() })
    }

    /// `mind` stepped now.
    pub(super) fn stepped(&mut self, mind: PersonaId, at: Instant) {
        self.stepped.insert(mind, at);
    }

    /// A retired or forgotten mind is no holder.
    pub(super) fn forget(&mut self, mind: PersonaId) {
        self.stepped.remove(&mind);
    }
}

impl Driver<'_, '_> {
    /// Make the pool hold `need` cells for `stepping`: others' oldest rows go out until they fit, never those of a mind
    /// in `carried` (the minds the same step carries). Each shrink is one residency decision, its outcome the cells it
    /// freed.
    pub(super) fn make_room(&mut self, stepping: PersonaId, need: u32, carried: &[PersonaId]) -> Result<(), TurnError> {
        let now = Instant::now();
        loop {
            let situation = Situation { stepping, need, free: self.engine.free_cells(), holders: self.holders(now, carried) };
            let (id, action) = match self.residency.decider.decide(&situation, &[]) {
                Decided::Act(id, action) => (id, action),
                Decided::Defer(_, why) => return Err(Unroomed::Undecided(why.condition).into()),
                Decided::Full { .. } => return Err(Unroomed::Undecided("a free residency record").into()),
            };
            let (slot, rows) = match action {
                Action::Fits => {
                    self.residency.decider.outcome(id, Outcome { asked: 0, freed: 0 });
                    return Ok(());
                }
                Action::Unfit => {
                    self.residency.decider.outcome(id, Outcome { asked: 0, freed: 0 });
                    // who holds the pool, so an Unfit names its cause: bound minds' rows against the cells no bound
                    // mind accounts for (shared prefixes, lesson rows, a holder residency does not see)
                    let all = self.holders(now, &[]);
                    let held: u64 = all.iter().map(|holder| u64::from(holder.held)).sum();
                    let listed: Vec<String> = all.iter().map(|holder| format!("{}:{}:{}", holder.mind.0, holder.held, holder.givable())).collect();
                    continuum_base::probe!(class = "persona.engine.unfit", persona = %stepping.0, need = u64::from(need), free = u64::from(situation.free),
                        bound_held = held, bound = all.len() as u64, carried = carried.len() as u64, holders = %listed.join(","),
                        "residency found no holder able to cover a step: who holds the pool");
                    return Err(Unroomed::Unfit { persona: stepping, need, free: situation.free }.into());
                }
                Action::Shrink { slot, rows } => (slot, rows),
            };
            let Some(giver) = situation.holders.get(usize::from(slot)).copied() else {
                return Err(Unroomed::Undecided("the shrink's holder in the situation it was decided on").into());
            };
            let shrinking = Instant::now();
            let freed = self.engine.shrink(giver.mind, giver.oldest.saturating_add(rows))?;
            self.residency.decider.outcome(id, Outcome { asked: rows, freed });
            continuum_base::probe!(class = "persona.engine.rows_out", persona = %stepping.0, giver = %giver.mind.0, asked = u64::from(rows),
                freed = u64::from(freed), need = u64::from(need), free = u64::from(situation.free), took_us = shrinking.elapsed().as_micros() as u64,
                "the pool lacked cells: a mind's oldest rows went out to her storage");
            if freed == 0 {
                return Err(Unroomed::NoProgress { giver: giver.mind, asked: rows }.into());
            }
        }
    }

    /// Before `mind`'s step: her rows out come back, room made for them and for `new_rows` the step adds, never from a
    /// mind in `carried`.
    pub(super) fn bring_in(&mut self, mind: PersonaId, new_rows: u32, carried: &[PersonaId]) -> Result<(), TurnError> {
        let Some(out) = self.engine.fault(mind) else { return Ok(()) };
        let rows = out.end.saturating_sub(out.start);
        self.make_room(mind, rows.saturating_add(new_rows), carried)?;
        let loading = Instant::now();
        self.engine.restore_rows(mind, out.start)?;
        continuum_base::probe!(class = "persona.engine.rows_in", persona = %mind.0, rows = u64::from(rows), took_us = loading.elapsed().as_micros() as u64,
            "her rows out came back before her step");
        Ok(())
    }

    /// The pool as residency sees it now.
    pub(super) fn room(&mut self) -> Room {
        Room { free: self.engine.free_cells(), bound: self.bound() }
    }

    /// `turn` could not be seated: she goes back to the run queue blocked on the pool as it stands, her wait aging.
    pub(super) fn reschedule(&mut self, turn: &mut Turn, why: &TurnError) {
        let room = self.room();
        turn.blocked = Some(room);
        continuum_base::probe!(class = "persona.engine.rescheduled", persona = %turn.id.0, free = u64::from(room.free), bound = room.bound as u64,
            waited_ms = super::record::whole_ms(turn.ready_since.elapsed()), why = %why,
            "the pool could not seat her step now: she waits for it to change, aging, never refused");
    }

    /// The most cells one step adds to the pool: the lane's step size (`decide::cases::lane::step_tokens`), what a step
    /// refused for want of cells asks room for.
    pub(super) fn step_rows(&self) -> Result<u32, TurnError> {
        u32::try_from(self.lane.step_tokens()).map_err(|_| TurnError::TooLong)
    }

    /// Every bound mind outside `carried` as residency sees her: her resident rows, whether a turn of hers waits, how
    /// long since she stepped.
    fn holders(&mut self, now: Instant, carried: &[PersonaId]) -> Vec<Holder<PersonaId>> {
        let bound: Vec<PersonaId> = self.engine.active().into_iter().chain(self.engine.beside()).filter(|mind| !carried.contains(mind)).collect();
        let mut holders = Vec::with_capacity(bound.len());
        for mind in bound {
            let Some(held) = self.engine.held(mind) else { continue }; // she holds no row of the pool: nothing to give
            let idle = match self.residency.stepped.get(&mind) {
                Some(&at) => now.saturating_duration_since(at),
                None => Duration::MAX, // never stepped on this engine: back on the Core last of all
            };
            holders.push(Holder { mind, held: held.end.saturating_sub(held.start), oldest: held.start, ready: self.lane.waiting(mind), idle, slack: self.lane.slack_of(mind) });
        }
        holders
    }
}
