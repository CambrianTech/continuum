//! A gene the in-process engine serves, its memory leased on the one ledger before it is allocated (CONTINUUM-ENGINE
//! P4a, in process): the loader names each buffer, each is leased first, and the gene holds its leases for as long as
//! the engine holds it. A refused buffer allocates nothing, and the leases already taken for that gene are released.
//! Each gene is loaded once per engine: a second request finds it and charges nothing.
//!
//! Moving a gene between device and host is the block layer's (UNIFIED-PAGING: a gene is a block keyed by the gene);
//! until the fork can rebind an adapter's buffers, a loaded gene stays where it was admitted.

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use llama::{AdapterBuffer, LoraAdapter, LoraLoadRefused, Model};

use crate::resources::{LeaseError, LeaseGuard, LeaseRequest, ReclaimPolicy, ResourceDaemon, ResourceKind};

/// The consumer genes' leases are held under on the board.
pub const GENES_CONSUMER_ID: &str = "genes";

/// Why a gene was not loaded. Nothing is held for it either way.
#[derive(Debug, thiserror::Error)]
pub enum GeneLoadRefused {
    #[error("no resource board is running: a gene's memory cannot be leased")]
    NoBoard,
    #[error("the board refused {bytes} bytes of {kind:?} for gene {gene}: {refused:?}")]
    Unleased { gene: String, kind: ResourceKind, bytes: u64, refused: LeaseError },
    #[error(transparent)]
    Load(#[from] LoraLoadRefused),
}

/// The leases one gene's buffers hold, taken one buffer at a time as the loader names them.
struct GeneLeases<'d> {
    daemon: &'d Arc<ResourceDaemon>,
    held: Vec<LeaseGuard>,
    /// Bytes leased so far on each kind (VRAM, RAM): a refusal's need is these plus the refused buffer, since they are
    /// released with it (Codex on #6420: 400 taken then 900 refused of 1000 needs 1300, not 900).
    taken: [(ResourceKind, u64); 2],
    refused: Option<(ResourceKind, u64, LeaseError)>,
}

impl<'d> GeneLeases<'d> {
    fn new(daemon: &'d Arc<ResourceDaemon>) -> Self {
        Self { daemon, held: Vec::new(), taken: [(ResourceKind::Vram, 0), (ResourceKind::Ram, 0)], refused: None }
    }

    /// Lease `buffer` on the board: a device's bytes count as VRAM (which unified memory backs with its RAM pool), a
    /// host buffer's as RAM. After one refusal every later buffer is refused too, so the loader allocates nothing.
    fn admit(&mut self, buffer: AdapterBuffer) -> bool {
        if self.refused.is_some() {
            return false;
        }
        if buffer.bytes == 0 {
            return true;
        }
        let kind = if buffer.host { ResourceKind::Ram } else { ResourceKind::Vram };
        let request = LeaseRequest { consumer_id: GENES_CONSUMER_ID.to_owned(), kind, bytes: buffer.bytes, ttl_ms: u64::MAX, reclaim_policy: ReclaimPolicy::Pinned };
        match self.daemon.acquire_guarded(&request) {
            Ok(guard) => {
                self.held.push(guard);
                self.taken_on(&kind, |taken| *taken += buffer.bytes);
                true
            }
            Err(refused) => {
                let mut need = buffer.bytes;
                self.taken_on(&kind, |taken| need += *taken);
                self.refused = Some((kind, need, refused));
                false
            }
        }
    }
}

impl GeneLeases<'_> {
    fn taken_on(&mut self, kind: &ResourceKind, apply: impl FnOnce(&mut u64)) {
        if let Some((_, taken)) = self.taken.iter_mut().find(|(on, _)| on == kind) {
            apply(taken);
        }
    }
}

/// One loaded gene and the leases its memory holds. The adapter is declared first, so it is freed before its leases
/// are released.
pub(crate) struct LoadedGene {
    pub(crate) adapter: Arc<LoraAdapter>,
    _leases: Vec<LeaseGuard>,
}

impl LoadedGene {
    fn load(model: &Model, gene: &str, path: &Path, daemon: &Arc<ResourceDaemon>) -> Result<Self, GeneLoadRefused> {
        let mut leases = GeneLeases::new(daemon);
        let loaded = model.load_lora_admitted(path, &mut |buffer| leases.admit(buffer));
        match (loaded, leases.refused) {
            (Ok(adapter), None) => Ok(Self { adapter: Arc::new(adapter), _leases: leases.held }),
            (_, Some((kind, bytes, refused))) => Err(GeneLoadRefused::Unleased { gene: gene.to_owned(), kind, bytes, refused }),
            (Err(load), None) => Err(load.into()),
        }
    }
}

impl From<GeneLoadRefused> for crate::ai::inference_error::InferenceError {
    fn from(refused: GeneLoadRefused) -> Self {
        match refused {
            GeneLoadRefused::NoBoard => Self::Unavailable(refused.to_string()),
            // the unchanged turn loads once the board has room: parked on its release, never resent
            GeneLoadRefused::Unleased { kind, bytes, .. } => Self::NoPlace {
                bytes: usize::try_from(bytes).map_or(usize::MAX, |b| b), // a buffer past usize::MAX saturates; none reaches it
                tier: match kind {
                    ResourceKind::Vram => crate::ai::inference_error::TierKind::Vram,
                    _ => crate::ai::inference_error::TierKind::Ram,
                },
                consumer: GENES_CONSUMER_ID,
            },
            GeneLoadRefused::Load(load) => Self::GeneUnloadable(load),
        }
    }
}

/// The engine's genes, each loaded once: the one table every request resolves its genes in.
pub(crate) struct GeneTable<G = LoadedGene> {
    loaded: HashMap<String, G>,
}

impl<G> std::fmt::Debug for GeneTable<G> {
    /// The genes it holds, by id: their adapters are native handles with nothing to print.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.loaded.keys()).finish()
    }
}

impl<G> Default for GeneTable<G> {
    fn default() -> Self {
        Self { loaded: HashMap::new() }
    }
}

impl<G> GeneTable<G> {
    /// `gene`, loading it with `load` only if this engine does not hold it yet.
    fn ensure(&mut self, gene: &str, load: impl FnOnce() -> Result<G, GeneLoadRefused>) -> Result<&G, GeneLoadRefused> {
        match self.loaded.entry(gene.to_owned()) {
            Entry::Occupied(held) => Ok(held.into_mut()),
            Entry::Vacant(slot) => Ok(slot.insert(load()?)),
        }
    }

    pub(crate) fn get(&self, gene: &str) -> Option<&G> {
        self.loaded.get(gene)
    }
}

impl GeneTable {
    /// `gene`'s adapter: the one this engine holds, else loaded from `path` against `model` with its memory leased on
    /// the node's board. Serving requests and a resumed mind's reload both come here, so a gene has one copy.
    pub(crate) fn adapter(&mut self, model: &Model, gene: &str, path: &Path) -> Result<Arc<LoraAdapter>, GeneLoadRefused> {
        self.ensure(gene, || {
            let daemon = ResourceDaemon::global().ok_or(GeneLoadRefused::NoBoard)?;
            LoadedGene::load(model, gene, path, &daemon)
        })
        .map(|loaded| Arc::clone(&loaded.adapter))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::{CapacitySource, DaemonConfig, MockCapacitySource};

    fn board(vram: u64) -> Arc<ResourceDaemon> {
        let source = Arc::new(MockCapacitySource::new(ResourceKind::Vram, vram));
        ResourceDaemon::start(vec![source as Arc<dyn CapacitySource>], vec![], DaemonConfig::default())
    }

    // what this catches (Codex, 5090 2026-12-16): a gene's buffers charged to the board before they are allocated,
    // and a refused buffer leaving nothing held, neither its own lease nor the ones its gene took before it, so a
    // failed load never strands memory on the ledger.
    #[tokio::test]
    async fn a_gene_holds_one_lease_per_buffer_and_a_refusal_releases_all_it_took() {
        let daemon = board(1000);
        let free = || daemon.available_for(GENES_CONSUMER_ID, ResourceKind::Vram);
        let before = free();

        let mut leases = GeneLeases::new(&daemon);
        assert!(leases.admit(AdapterBuffer { bytes: 400, host: false }));
        assert!(leases.admit(AdapterBuffer { bytes: 0, host: false }), "an empty buffer needs no lease");
        assert_eq!(free(), before - 400);
        assert!(!leases.admit(AdapterBuffer { bytes: 900, host: false }), "900 do not fit in what is left");
        assert!(!leases.admit(AdapterBuffer { bytes: 1, host: false }), "after a refusal the loader allocates nothing more");
        assert!(matches!(leases.refused, Some((ResourceKind::Vram, 1300, _))), "its need is all it asked of the pool: 400 taken and released, then 900");
        drop(leases);
        assert_eq!(free(), before, "the refused gene holds nothing");
    }

    // what this catches (Codex, 5090 2026-12-16): two requests wearing the same gene charging its memory twice. The
    // second finds the loaded gene and never loads, so it never leases.
    #[test]
    fn a_gene_loads_once_however_many_requests_wear_it() {
        let mut genes: GeneTable<u32> = GeneTable::default();
        let mut loads = 0;
        for _ in 0..3 {
            genes.ensure("kimi/focus", || {
                loads += 1;
                Ok(7)
            })
            .expect("test: the gene loads");
        }
        assert_eq!(loads, 1);
        let refused = genes.ensure("aris/style", || Err(GeneLoadRefused::NoBoard));
        assert!(matches!(refused, Err(GeneLoadRefused::NoBoard)));
        assert!(genes.get("aris/style").is_none(), "a refused gene is not in the table");
    }
}
