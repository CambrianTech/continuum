//! The driver tells the KV pager facts (continuum-persona-llama `kv_pager.rs`): she parked, she is bound, the bound
//! minds grew. The pager decides whose pages stay resident, on its own worker, from the horizon the driver already
//! says; the driver never decides memory (CLAUDE.md, "consumers never manage memory").

use std::sync::OnceLock;

use continuum_flow::dataflow::OwnerId;
use continuum_persona_llama::kv_pager::{KvAct, KvPager};
use continuum_sage::component::{node, start, Running, Teller};
use continuum_sage::readiness::{Readiness, ReadinessIn};

use super::*;

type Part = Readiness<KvPager>;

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

impl Driver<'_, '_> {
    /// Tell the KV pager a fact; it acts on its own worker.
    pub(super) fn tell_pager(&self, act: KvAct) {
        if let Some(pager) = pager(&self.stages_on) {
            self.stages_on.block_on(pager.tell(ReadinessIn::Act(act)));
        }
    }

    /// She parked: the pager holds her residency and the bytes her pages pin.
    pub(super) fn parked_for_pager(&self, mind: &Mind) {
        let (residency, reached) = mind.parts().blocks.residency();
        self.tell_pager(KvAct::Parked { mind: mind.id(), residency, reached });
    }
}
