//! A gene the in-process engine serves, its memory leased on the one ledger before it is allocated (CONTINUUM-ENGINE
//! P4a, in process): the loader names each buffer, each is leased first, and the gene holds its leases for as long as
//! the engine holds it. A refused buffer allocates nothing, and the leases already taken for that gene are released.
//! Each gene is loaded once per engine, keyed by what it is (its file's bytes, `Artifact`), never by its name: a second
//! request wearing it finds it and charges nothing, and a new training under an old name is a new gene.
//!
//! Moving a gene between device and host is the block layer's (UNIFIED-PAGING: a gene is a block keyed by the gene);
//! until the fork can rebind an adapter's buffers, a loaded gene stays where it was admitted.

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use llama::{AdapterBuffer, LoraAdapter, LoraLoadRefused, Model};

use crate::inference::backends::persona_scheduler::{Artifact, Gene, WornGene};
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
    #[error("the gene file {} could not be read: {kind}", path.display())]
    Unread { path: PathBuf, kind: std::io::ErrorKind },
    /// The board would not take its loaded bytes as resident.
    #[error("the board refused gene {gene}'s loaded bytes as resident: {refused:?}")]
    Unlanded { gene: String, refused: LeaseError },
    /// Its file's bytes changed between being read for its identity and being loaded: what loaded may not be them.
    #[error("the gene file {} changed while it loaded", path.display())]
    Changed { path: PathBuf },
}

/// The leases one gene's buffers hold, taken one buffer at a time as the loader names them.
struct GeneLeases<'d> {
    daemon: &'d Arc<ResourceDaemon>,
    held: Vec<LeaseGuard>,
    /// Bytes leased so far on each kind (VRAM, RAM): a refusal's need is those on the refused kind's pool plus the
    /// refused buffer, since they are released with it (Codex on #6420: 400 taken then 900 refused of 1000 needs 1300,
    /// not 900; on unified memory a host buffer and a device buffer draw on one pool).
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
        let request = LeaseRequest { consumer_id: GENES_CONSUMER_ID.to_owned(), kind, bytes: buffer.bytes, ttl_ms: u64::MAX, reclaim_policy: ReclaimPolicy::Pinned }; // cold: once per adapter buffer while a gene file loads, never per step
        match self.daemon.acquire_guarded(&request) {
            Ok(guard) => {
                self.held.push(guard);
                self.taken_on(&kind, |taken| *taken += buffer.bytes);
                true
            }
            Err(refused) => {
                let pool = self.daemon.pool_of(kind);
                let taken: u64 = self.taken.iter().filter(|(on, _)| self.daemon.pool_of(*on) == pool).map(|(_, bytes)| bytes).sum();
                self.refused = Some((kind, taken + buffer.bytes, refused));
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
            (Ok(adapter), None) => {
                // allocated: its bytes are resident now, never owed on top of what the board measures
                leases.held.iter().try_for_each(LeaseGuard::landed).map_err(|refused| GeneLoadRefused::Unlanded { gene: gene.to_owned(), refused })?; // cold: refusal path of a gene load
                Ok(Self { adapter: Arc::new(adapter), _leases: leases.held })
            }
            (_, Some((kind, bytes, refused))) => Err(GeneLoadRefused::Unleased { gene: gene.to_owned(), kind, bytes, refused }), // cold: refusal path of a gene load
            (Err(load), None) => Err(load.into()),
        }
    }
}

impl From<GeneLoadRefused> for continuum_types::ai::inference_error::InferenceError {
    fn from(refused: GeneLoadRefused) -> Self {
        match refused {
            GeneLoadRefused::NoBoard => Self::Unavailable(refused.to_string()), // cold: refusal path
            // the unchanged turn loads once the board has room: parked on its release, never resent
            GeneLoadRefused::Unleased { kind, bytes, .. } => Self::NoPlace {
                bytes: usize::try_from(bytes).map_or(usize::MAX, |b| b), // a buffer past usize::MAX saturates; none reaches it
                tier: match kind {
                    ResourceKind::Vram => continuum_types::ai::inference_error::TierKind::Vram,
                    _ => continuum_types::ai::inference_error::TierKind::Ram,
                },
                consumer: GENES_CONSUMER_ID,
            },
            GeneLoadRefused::Load(load) => Self::GeneUnloadable(continuum_types::ai::inference_error::GeneRefusal::Load(continuum_types::ai::engine_cause::EngineCause::of(load))),
            GeneLoadRefused::Unread { path, kind } => {
                Self::GeneUnloadable(continuum_types::ai::inference_error::GeneRefusal::Unread { path: path.display().to_string(), kind }) // cold: refusal path
            }
            // read again, its identity is what it holds now: the turn asked again loads that
            GeneLoadRefused::Changed { .. } => Self::Transient(refused.to_string()), // cold: refusal path
            // a lease the board no longer knows: the board's fault, loud, and the turn may be asked again
            GeneLoadRefused::Unlanded { .. } => Self::Transient(refused.to_string()), // cold: refusal path
        }
    }
}

/// The engine's genes, each loaded once: the one table every request resolves its genes in.
pub(crate) struct GeneTable<G = LoadedGene> {
    loaded: HashMap<Artifact, G>,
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
    fn ensure(&mut self, artifact: Artifact, load: impl FnOnce() -> Result<G, GeneLoadRefused>) -> Result<&G, GeneLoadRefused> {
        match self.loaded.entry(artifact) {
            Entry::Occupied(held) => Ok(held.into_mut()),
            Entry::Vacant(slot) => Ok(slot.insert(load()?)),
        }
    }

}

/// What the file at `path` holds now, read whole every time: neither its path, its size nor its modified time says
/// what it is (Codex on #6420: two of Kimi's trials, both 12,063,104 bytes with one preserved modified time, b227a8 and
/// a039ef). A read is the cost of a few milliseconds beside a turn of seconds.
fn artifact(path: &Path) -> Result<Artifact, GeneLoadRefused> {
    Artifact::of_file(path).map_err(|error| GeneLoadRefused::Unread { path: path.to_owned(), kind: error.kind() }) // cold: refusal path of an unreadable gene file
}

impl GeneTable {
    /// What the file at `path` holds, without loading it.
    pub(crate) fn identify(path: &Path) -> Result<Artifact, GeneLoadRefused> {
        artifact(path)
    }

    /// `gene` as a turn wears it: the adapter this engine holds for what its file is, else loaded against `model` with
    /// its memory leased on the node's board. Serving requests and a resumed mind's reload both come here, so a gene
    /// has one copy, and its identity is its bytes.
    pub(crate) fn wear(&mut self, model: &Model, gene: &Gene) -> Result<WornGene, GeneLoadRefused> {
        let artifact = artifact(&gene.path)?;
        let loaded = self.ensure(artifact, || {
            let daemon = ResourceDaemon::global().ok_or(GeneLoadRefused::NoBoard)?;
            let loaded = LoadedGene::load(model, &gene.id, &gene.path, &daemon)?;
            // the loader read the file again: what it loaded is what was hashed only if the bytes are those still
            match self::artifact(&gene.path)? == artifact {
                true => Ok(loaded),
                false => Err(GeneLoadRefused::Changed { path: gene.path.clone() }), // cold: refusal path, the gene file changed under its load
            }
        })?;
        Ok(WornGene { gene: gene.clone(), artifact, adapter: Arc::clone(&loaded.adapter) })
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
            genes.ensure(Artifact::of_bytes(b"kimi/focus"), || {
                loads += 1;
                Ok(7)
            })
            .expect("test: the gene loads");
        }
        assert_eq!(loads, 1);
        let refused = genes.ensure(Artifact::of_bytes(b"aris/style"), || Err(GeneLoadRefused::NoBoard));
        assert!(matches!(refused, Err(GeneLoadRefused::NoBoard)));
        assert!(!genes.loaded.contains_key(&Artifact::of_bytes(b"aris/style")), "a refused gene is not in the table");
    }

    // what this catches: Codex on #6420, two Kimi trials both named `code` (b227a8b9, a039ef95) resolving to whichever
    // loaded first. A gene is what its file holds: a rewrite under the same path is a new gene, and one file under two
    // paths is one.
    #[test]
    fn a_gene_is_what_its_file_holds_never_its_name_or_path() {
        let Ok(dir) = tempfile::tempdir() else { panic!("test: a temp dir") };
        let (first, copy) = (dir.path().join("code.gguf"), dir.path().join("elsewhere.gguf"));
        let write = |path: &Path, bytes: &[u8]| std::fs::write(path, bytes).expect("test: the gene file is written");
        write(&first, b"trial one");
        write(&copy, b"trial one");
        let one = artifact(&first).expect("test: read");
        assert_eq!(one, artifact(&copy).expect("test: read"), "one file's bytes under two paths are one gene");
        // a new training written over the old one, the same size and the old modified time kept (Codex's two trials)
        let modified = std::fs::metadata(&first).and_then(|meta| meta.modified()).expect("test: its modified time");
        write(&first, b"trial two");
        std::fs::File::options().write(true).open(&first).and_then(|file| file.set_modified(modified)).expect("test: the old time kept");
        assert_ne!(one, artifact(&first).expect("test: read"), "a new training under the old name, size and time is a new gene");
    }
}
