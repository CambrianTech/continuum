//! The driver tells the KV pager facts (continuum-persona-llama `kv_pager.rs`): she parked, she is bound, the bound
//! minds grew. The pager decides whose pages stay resident, on its own worker, from the horizon the driver already
//! says; the driver never decides memory (CLAUDE.md, "consumers never manage memory").

use std::sync::OnceLock;

use continuum_flow::dataflow::OwnerId;
use continuum_persona_llama::kv_pager::{KvAct, KvPager, Standing};
use continuum_sage::component::{node, start, Running, Sayer, Teller};
use continuum_sage::readiness::{Readiness, ReadinessIn};

use super::*;

type Part = Readiness<KvPager>;
pub(super) type PagerSayer = Sayer<Part>;

/// The node's KV pager, one for the process like the horizon it hears (residents.rs, `HorizonSayer`): an engine that
/// serving recreates tells the same part, and minds of the engine before are let go as their blocks are freed.
fn pager(stages_on: &tokio::runtime::Handle) -> Option<&'static Teller<Part>> {
    static NODE: OnceLock<Option<Teller<Part>>> = OnceLock::new();
    NODE.get_or_init(|| {
        let _on = stages_on.enter();
        match Readiness::new(KvPager::default(), node()) {
            Ok(part) => {
                let running: &'static Running<Part> = Box::leak(Box::new(start(part, node(), OwnerId(uuid::Uuid::nil()), 0)));
                Some(running.teller())
            }
            Err(taken) => {
                continuum_base::probe!(class = "persona.kv_pager.taken", topic = taken.0 .0, "another writer holds the KV pager's table: it is not started");
                None
            }
        }
    })
    .as_ref()
}

/// This engine's own sayer to the node's pager.
pub(super) fn sayer(stages_on: &tokio::runtime::Handle) -> Option<PagerSayer> {
    pager(stages_on).map(Teller::sayer)
}

/// A test caps the room the node's pager plans parked minds into and hears each capped pass (kv_pager/limit.rs).
/// `false`: no pager runs here, so nothing was capped.
#[cfg(test)]
pub(in crate::inference::backends) fn limit_parked_room(stages_on: &tokio::runtime::Handle, set: Option<(u64, tokio::sync::mpsc::UnboundedSender<continuum_persona_llama::kv_pager::Relieved>)>) -> bool {
    match sayer(stages_on) {
        Some(mut pager) => {
            pager.say(ReadinessIn::Act(KvAct::LimitParkedRoom(set)));
            true
        }
        None => false,
    }
}

impl Driver<'_, '_> {
    /// Say a fact to the KV pager and go on: the engine's thread never waits for its room (every mind's step waited
    /// with it, 2026-12-17).
    pub(super) fn tell_pager(&mut self, act: KvAct) {
        if let KvAct::Bound(mind) = act {
            self.arrived(mind);
        }
        let Some(pager) = self.pager.as_mut() else { return };
        if act.only_reads_the_room() {
            pager.say_if_heard(ReadinessIn::Act(act)); // any fact still waiting reads the room again too
        } else {
            pager.say(ReadinessIn::Act(act));
        }
    }

    /// She parked: the pager holds her residency and the bytes her pages pin.
    pub(super) fn parked_for_pager(&mut self, mind: &Mind) {
        let (residency, reached) = mind.parts().blocks.residency();
        // an idle external session gives up pages before any parked resident; its own waiting turn protects it as a
        // resident's does (the pager's relief order, `Seen::parked`)
        let standing = match mind.parts().decode {
            Tenure::External => Standing::External,
            Tenure::Resident | Tenure::OneOff => Standing::Resident,
        };
        self.tell_pager(KvAct::Parked { mind: mind.id(), standing, residency, reached });
    }
}
