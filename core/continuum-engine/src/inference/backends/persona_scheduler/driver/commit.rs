//! A period's commit of a parked mind (UNIFIED-PAGING, "A mind's state is a history": a generation is taken at a stop,
//! a period, a lesson committed). Until this only a stop wrote her files, so a core that hung or was killed left her
//! rows on disk with nothing naming them, and the next start reclaimed them as a gone copy's: the M5, 2026-12-13
//! 13:55:59Z, after a Metal hang and a forced restart, `persona.kv_home.reclaimed` deleted 68.6 GB, four minds of 352k
//! to 1.0M tokens, who then re-prefilled ~2.0M tokens at ~300 tok/s while every other turn waited.
//!
//! When is rent or buy, both sides measured: her work at risk is the prefill a crash would make her spend again, her
//! tokens past her last commit (prompt and decoded alike, mid-prefill too: the lane parks a long prefill between its
//! steps) priced at the Core's last measured prefill rate; a commit is bought once that reaches what her last commit
//! cost. Whatever the crash rate, commits never cost more than the work they protect, and a crash never costs her more
//! than one commit's worth of prefill past her last one.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::*;

/// The Core's prefill rate and each resident's committed tokens and commit cost.
#[derive(Default)]
pub(super) struct Commits {
    /// The Core's prefill time per token, from its last turn that prefilled anything; `None` before one.
    per_token: Option<Duration>,
    minds: HashMap<PersonaId, Ledger>,
}

#[derive(Default)]
struct Ledger {
    /// Her tokens her last landed commit holds.
    committed: usize,
    /// What her last commit took, landed or refused; `None` before her first.
    cost: Option<Duration>,
}

impl Commits {
    /// A turn's prefill: `prefill` spent on `fresh` tokens, the Core's rate from here.
    pub(super) fn prefilled(&mut self, prefill: Duration, fresh: usize) {
        if let Some(fresh) = u32::try_from(fresh).ok().filter(|&fresh| fresh > 0) {
            self.per_token = Some(prefill / fresh);
        }
    }

    /// The prefill a crash would make her spend again when she holds `held` tokens, once it has bought a commit; her
    /// first is bought as soon as she holds a token her files do not.
    fn due(&self, id: PersonaId, held: usize) -> Option<Duration> {
        let (committed, cost) = self.minds.get(&id).map_or((0, None), |her| (her.committed, her.cost));
        let fresh = u32::try_from(held.saturating_sub(committed)).ok().filter(|&fresh| fresh > 0)?;
        match (cost, self.per_token) {
            (None, per_token) => Some(per_token.map_or(Duration::ZERO, |per_token| per_token * fresh)),
            (Some(cost), Some(per_token)) => Some(per_token * fresh).filter(|&at_risk| at_risk >= cost),
            (Some(_), None) => None,
        }
    }

    /// A commit of hers took `cost`; landed, her files hold her `held` tokens.
    fn committed(&mut self, id: PersonaId, cost: Duration, landed: Option<usize>) {
        let her = self.minds.entry(id).or_default();
        her.cost = Some(cost);
        if let Some(held) = landed {
            her.committed = held;
        }
    }
}

impl Driver<'_, '_> {
    /// Commit `id`, just parked, when her work at risk has bought it: her files written as a stop writes them and
    /// published with every other mind's last entry, so a crash from here resumes her from them. Never during a stop
    /// (the stop hands her over itself).
    pub(super) fn commit_if_due(&mut self, id: PersonaId) {
        if self.stopping {
            return;
        }
        let (Some(store), Some(her)) = (self.store.as_mut(), self.parked.get_mut(&id)) else { return };
        let Some(at_risk) = self.commits.due(id, her.parts().tokens.tokens().len()) else { return };
        let began = Instant::now();
        let generation = preserve::Generation::fresh();
        let epoch = her.epoch().0;
        let shadow = store.last().iter().find(|kept| kept.persona == id.0).and_then(|kept| kept.shadow.clone());
        let parts = her.parts_mut();
        let answered = parts.tokens.mark();
        let committing = preserve::Committing {
            persona: id.0,
            epoch,
            basis: parts.genome.genes.clone(),
            genes: &parts.genome.sources,
            blocks: &mut parts.blocks,
            held: parts.tokens.tokens(),
            shadow,
            answered,
        };
        let tokens = committing.held.len() as u64;
        let published = store.commit(committing, generation).map_err(|why| why.to_string()).and_then(|entry| {
            let kv = entry.kv.is_some();
            let manifest = preserve::next_manifest(store.last(), store.held(), std::slice::from_ref(&entry));
            let served = preserve::ServedModel { model: self.model_id.clone() };
            store.publish(&served, &manifest).map(|unremoved| (kv, unremoved.len())).map_err(|why| why.to_string())
        });
        let took = began.elapsed();
        self.commits.committed(id, took, published.is_ok().then_some(tokens as usize));
        match published {
            Ok((kv, unremoved)) => continuum_base::probe!(class = "persona.engine.committed", persona = %id.0, tokens, kv, unremoved = unremoved as u64,
                took_ms = took.as_millis() as u64, at_risk_ms = at_risk.as_millis() as u64,
                "a parked mind's generation committed: a crash from here resumes her from it"),
            Err(why) => continuum_base::probe!(class = "persona.engine.commit_refused", persona = %id.0, tokens, why = %why,
                took_ms = took.as_millis() as u64, at_risk_ms = at_risk.as_millis() as u64,
                "a parked mind's commit did not land: her last generation stands, and a crash loses what she did since"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: commits bought at a cost the work at risk never reached (a commit at every park), or never
    // bought (a mind whose whole context is unsaved, mid-prefill too). Her first is due once she holds a token her
    // files do not; after it, only once her uncommitted tokens at the Core's prefill rate reach her last commit's cost.
    #[test]
    fn a_commit_is_bought_only_once_her_work_at_risk_reaches_its_cost() {
        let her = PersonaId(Uuid::from_u128(7));
        let mut commits = Commits::default();
        assert_eq!(commits.due(her, 0), None, "nothing held: nothing to commit");
        assert_eq!(commits.due(her, 500), Some(Duration::ZERO), "her first commit is due at once, before any rate is measured");
        commits.prefilled(Duration::from_millis(1_000), 500); // 2 ms a token
        commits.committed(her, Duration::from_millis(300), Some(500));
        assert_eq!(commits.due(her, 500), None, "a landed commit leaves nothing at risk");
        assert_eq!(commits.due(her, 550), None, "50 tokens at 2 ms: 100 ms at risk does not buy a 300 ms commit");
        assert_eq!(commits.due(her, 650), Some(Duration::from_millis(300)), "150 tokens: 300 ms at risk buys it");
        commits.committed(her, Duration::from_millis(400), None);
        assert_eq!(commits.due(her, 650), None, "a refused commit is priced too, so it is not retried at every park");
        assert_eq!(commits.due(her, 700), Some(Duration::from_millis(400)), "and its work at risk still counts from her last landed one");
    }
}
