//! The minds an engine preserved across a restart (CONTINUUM-ENGINE 4.16, restore is the norm), as a
//! kind of the one contract for state that outlives a process (`continuum-saved-state`). The envelope
//! gives the atomic save, the generation and digest, and the typed load verdict; the contract
//! (the model) is compared field by field, so another model's minds load as `Diverged`, never as
//! hers. Each mind's blocks are written by the fork beside it (raw rows; the fork checks owner,
//! epoch, memory layout and every row length on read) until the store's `ExternalBlob` medium
//! records them by receipt.
//!
//! **One complete generation at a time** (Codex on #6159). A stop writes every mind's blocks to a
//! file named for that stop's generation (`<persona>.<generation>.cpb`), never over a file an
//! earlier manifest names. Only once every write has landed is the manifest that names them
//! published, and only then are the files it no longer names removed. A stop interrupted between a
//! block write and the manifest leaves the last manifest pairing its own token histories with its
//! own blocks. A mind whose write fails this stop keeps her entry from the last complete generation,
//! so a failed save never drops her.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use continuum_saved_state::{positional, Contract, Encoded, OwnedFile, Positional, Retention, SaveError, SavedState, Singleton, Store, Undecodable, Unencodable};

mod mind_files;
pub(super) use mind_files::{HandOverError, Leaving, LeavingCheckpoint, Restored, RestoredCheckpoint};

/// Why preserved minds cannot be opened or published. Each leaves the last complete generation
/// standing.
#[derive(Debug, thiserror::Error)]
pub(super) enum StoreError {
    /// The disk class that owns minds' files is not registered in this process (boot registers it).
    #[error("disk class persona-blocks has no directory in this process: boot registers the classes first")]
    Unregistered,
    #[error("persona-blocks {}: {source}", dir.display())]
    Dir { dir: PathBuf, source: std::io::Error },
    /// Another core holds this store ([`Preserved::at`]). This one starts no engine on it: it would load a
    /// manifest the holder is about to replace, and its own stop would publish over the holder's and sweep its files.
    #[error("persona-blocks {}: another core is this store's writer; this one does not start on it", dir.display())]
    SecondWriter { dir: PathBuf },
    #[error(transparent)]
    Save(#[from] SaveError),
    /// The node's grant owner is not reachable: where the drive makes no clones, a restored mind's own copy of her
    /// KV file is granted there, so no mind is taken over without it.
    #[error("minds' live files need the node's resource board: {0}")]
    Node(#[from] continuum_kernel::resources::topology::NoNode),
}

/// One preserved mind: who she is, her genes, the stop that handed her over, and her three files in
/// the store's directory (UNIFIED-PAGING slice 2): her record, her KV file when her storage was one, and
/// her token history (exactly what her blocks hold).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct PreservedMind {
    pub persona: uuid::Uuid,
    pub epoch: u64,
    pub basis: String,
    /// The genes her blocks were computed under, with the files they were loaded from: a resumed mind
    /// loads them again (gene.rs).
    pub genes: Vec<super::Gene>,
    /// The stop that wrote her files; her record carries it too, and a record of another is refused.
    pub generation: u64,
    /// Her record: identity, layout, cells, recurrent rows, and her attention rows when `kv` is `None`.
    pub record: String,
    /// Her KV file: her attention rows, exactly her storage, handed over by a rename.
    pub kv: Option<String>,
    pub tokens: Tokens,
    /// Her checkpoints, handed over in the same generation as her blocks: her view ends, her learned prefixes and her
    /// ladder, so a turn after a restart rewinds near where her prompt changed instead of re-prefilling it whole (the M5,
    /// 2026-12-09 19:35Z: one checkpoint crossed a stop, and a mind whose prompt changed 277 tokens from her 175k end
    /// re-prefilled all of it while a ready mind waited 526 s). Empty when she kept none.
    pub checkpoints: Vec<PreservedCheckpoint>,
    /// Her last answered generation while nothing below its end changed: her next act follows it after the restart as
    /// after a swap. `None` when none stands.
    pub answered: Option<PreservedAnswer>,
}

/// The generation her blocks hold through `end` (its request id), as her stop handed it over.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct PreservedAnswer {
    pub request: continuum_types::ai::types::RequestId,
    pub end: u64,
}

/// Her checkpoint as the manifest names it: its file, the tokens it holds through (exclusive end), a prefix of her
/// token history under the genes her blocks were computed under, and the place in her history it goes back to.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct PreservedCheckpoint {
    pub file: String,
    pub end: u64,
    pub slot: CheckpointSlot,
}

/// Where a checkpoint lives in her history, and the ONE owner of a checkpoint file's name (#6791): both live below
/// engine — continuum_blocks::checkpoint — so production's hand-over and every exercise of it (the persona-llama
/// example) share one typed helper and cannot drift apart (Codex on #6794). Re-exported here because every site that
/// names, seals or restores a place speaks through this module.
pub(super) use continuum_blocks::checkpoint::CheckpointSlot;

/// The name of a sealed point's companion record (card ef91d28c, Codex's Q2 ruling on #6451): derived from the `.ckp`
/// header file's name through this one file owner — no second pathname embedded anywhere, and nothing parsed out of a
/// name. Its staging temp carries the same suffix plus `.tmp`, like every other write here.
pub(super) fn companion_name(checkpoint_file: &str) -> String {
    match checkpoint_file.strip_suffix(".ckp") {
        Some(stem) => format!("{stem}.kept"),
        // Only the stop's own naming produces these, and every one of them ends in `.ckp`; a name that is not one
        // derives no companion — identity keeps enumeration total without a panic.
        None => checkpoint_file.to_owned(), // cold: an input shape the stop never produces; enumerated once per sweep
    }
}

/// A sealed point's companion record (card ef91d28c): what her stop recorded for one kept point — the slab file its
/// rows lie in, that file's exact length, where the run is inside it, and the digest they must hash to. Fixed-layout
/// little-endian bytes under their own format number, written beside her `.ckp` header file (the manifest's FORMAT 11
/// struct stays as Codex ruled); never rows — a start reads them back into `Blocks::restore_kept`.
/// 2 (2027-01-01): the rows' own digest, then the seal over it (`KeptSeal::Rows`). 1 held one digest over both.
const COMPANION_FORMAT: u32 = 2;
/// What the stops before 2 wrote: read into `KeptSeal::First`, which only the one conversion at a start accepts.
const FIRST_COMPANION_FORMAT: u32 = 1;

/// The record a stop writes. `None` for a point of the first layout: nothing writes that layout again.
pub(super) fn companion_bytes(at: &continuum_persona_llama::KeptAt) -> Option<Vec<u8>> {
    let continuum_persona_llama::KeptSeal::Rows { rows, outer } = at.seal else { return None };
    let mut out = Vec::with_capacity(108);
    out.extend_from_slice(&COMPANION_FORMAT.to_le_bytes());
    out.extend_from_slice(&at.slot.to_le_bytes());
    out.extend_from_slice(&at.end.to_le_bytes());
    out.extend_from_slice(&at.slab.to_le_bytes());
    out.extend_from_slice(&at.slab_bytes.to_le_bytes());
    out.extend_from_slice(&(at.place.at as u64).to_le_bytes());
    out.extend_from_slice(&(at.place.len as u64).to_le_bytes());
    out.extend_from_slice(rows.bytes());
    out.extend_from_slice(&outer);
    Some(out)
}

/// Her companion record back: `None` when the bytes are not one of ours (length or format), which loses the point —
/// an interrupted pair is a probe, never a guess.
pub(super) fn companion_record(bytes: &[u8]) -> Option<continuum_persona_llama::KeptAt> {
    fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
        bytes[at..at + 4].try_into().ok().map(u32::from_le_bytes)
    }
    fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
        bytes[at..at + 8].try_into().ok().map(u64::from_le_bytes)
    }
    use continuum_persona_llama::{KeptSeal, RowsDigest};
    let seal = match (bytes.len(), u32_at(bytes.get(..4)?, 0)?) {
        (108, COMPANION_FORMAT) => KeptSeal::Rows { rows: RowsDigest::recorded(bytes[44..76].try_into().ok()?), outer: bytes[76..108].try_into().ok()? },
        (76, FIRST_COMPANION_FORMAT) => KeptSeal::First(bytes[44..76].try_into().ok()?),
        _ => return None,
    };
    Some(continuum_persona_llama::KeptAt {
        slot: u32_at(bytes, 4)?,
        end: u64_at(bytes, 8)?,
        slab: u32_at(bytes, 16)?,
        slab_bytes: u64_at(bytes, 20)?,
        place: continuum_blocks::slab::Place { at: u64_at(bytes, 28)? as usize, len: u64_at(bytes, 36)? as usize },
        seal,
    })
}

/// Her token history, as the manifest names it: raw `i32`s in their own file, `count` of them, one write of the bytes
/// she holds, never an encoding.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Tokens {
    pub name: String,
    pub count: u64,
}

/// What a preserved mind is valid against: the model she ran on.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct ServedModel {
    pub model: String,
}

/// Written by position; the model is its one field.
impl Encoded for ServedModel {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), Unencodable> {
        positional::encode(self, out)
    }
    fn decode(bytes: &[u8]) -> Result<Self, Undecodable> {
        positional::decode(bytes)
    }
}

impl Contract for ServedModel {
    fn diverged(&self, saved: &Self) -> Option<&'static str> {
        (self.model != saved.model).then_some("model")
    }
}

/// The kind: the minds one engine preserved at its last complete stop.
pub(super) struct PreservedMinds;

impl SavedState for PreservedMinds {
    const KIND: &'static str = "preserved-minds";
    /// 11: what she learned left her entry for her own record (driver/in_work/kept.rs); a 10 is refused.
    const FORMAT: u32 = 11;
    const RETENTION: Retention = Retention::PerKey { bound: "one per node: the last complete generation, replaced only once a stop's every write landed" };
    type Key = Singleton;
    type Contract = ServedModel;
    type Value = Positional<Vec<PreservedMind>>;
    type Medium = OwnedFile;

}

/// One stop's generation: the number its files and records carry, fresh at every stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Generation(u64);

impl Generation {
    pub(super) fn fresh() -> Self {
        let (high, low) = uuid::Uuid::new_v4().as_u64_pair();
        Self(high ^ low)
    }

    /// A generation no stop is writing and no file in `dir` carries, held in flight until the returned hold drops.
    /// A fresh number that met either is drawn again: two stops writing one generation, or a stop writing over a
    /// committed one, would each make a manifest name files of the other.
    pub(super) fn reserve(dir: &Path) -> std::io::Result<Writing> {
        Self::reserve_drawn(dir, Self::fresh)
    }

    fn reserve_drawn(dir: &Path, mut draw: impl FnMut() -> Self) -> std::io::Result<Writing> {
        let custody = Custody::of(dir);
        let mut carried = HashSet::new();
        for entry in std::fs::read_dir(dir)? {
            let name = entry?.file_name();
            if let Some(generation) = name.to_str().and_then(|name| name.split('.').nth(1)).and_then(|hex| u64::from_str_radix(hex, 16).ok()) {
                carried.insert(generation);
            }
        }
        let mut writing = custody.gate();
        let generation = loop {
            let drawn = draw();
            if !carried.contains(&drawn.0) && writing.insert(drawn.0) {
                break drawn;
            }
        };
        drop(writing);
        Ok(Writing { custody, generation })
    }

    pub(super) fn number(self) -> u64 {
        self.0
    }

    /// Her record's name in this generation.
    pub(super) fn record(self, persona: uuid::Uuid) -> String {
        format!("{persona}.{:016x}.cpb", self.0)
    }

    /// Her KV file's name in this generation.
    pub(super) fn kv(self, persona: uuid::Uuid) -> String {
        format!("{persona}.{:016x}.kv", self.0)
    }

    /// Her token history's name in this generation.
    pub(super) fn tokens(self, persona: uuid::Uuid) -> String {
        format!("{persona}.{:016x}.tok", self.0)
    }

    /// Her checkpoint's name in this generation: one file per checkpoint, named by its end and the place it is kept
    /// in. Two places can hold the same end (her settled front standing where a view end does, a view end aged onto
    /// her ladder), and named by end alone they were one file and one companion: the second hand-over replaced the
    /// first, and a sealed point's companion then named only one of the two places (Codex on #6791). The convention
    /// itself lives in continuum_blocks::checkpoint — ONE typed helper through which production AND every exercise of
    /// it name, so reverting this to end-only fails the engine test and the example together (Codex on #6794).
    pub(super) fn checkpoint(self, persona: uuid::Uuid, end: usize, slot: CheckpointSlot) -> String {
        continuum_blocks::checkpoint::checkpoint_file_name(persona, self.0, end, slot)
    }
}

/// The manifest a stop publishes: every mind written this generation, and every other mind of the
/// last complete generation, as she was. An entry leaves only when a newer write replaces it: a mind
/// whose write failed, or who had no turn before this stop keeps her last entry and her file (nothing
/// this stop wrote has its name). An entry this core `held` (its resume refused it) is never replaced:
/// it stays beside her newer one, so what she last had outlives a build that cannot read it. Codex on
/// #6159: a refused restore followed by a stop must never delete her last saved blocks.
pub(super) fn next_manifest(last: &[PreservedMind], held: &[PreservedMind], written: &[PreservedMind]) -> Vec<PreservedMind> {
    let replaced: HashSet<uuid::Uuid> = written.iter().map(|mind| mind.persona).collect();
    let kept = last.iter().filter(|mind| held.contains(mind) || !replaced.contains(&mind.persona)).cloned();
    written.iter().cloned().chain(kept).collect()
}

/// The publisher puts this stop's handovers before the older entries held in
/// custody. A shorter view after compaction still supersedes the older one.
/// Only a verified restore closes the stream to further attempts.
pub(super) fn resume_published<T>(
    minds: impl IntoIterator<Item = PreservedMind>,
    mut restore: impl FnMut(continuum_persona_engine::persona::PersonaId, PreservedMind) -> Option<T>,
) -> std::collections::HashMap<continuum_persona_engine::persona::PersonaId, T> {
    use continuum_persona_engine::persona::PersonaId;
    use std::collections::hash_map::Entry;

    let mut parked = std::collections::HashMap::new();
    for mind in minds {
        let id = PersonaId(mind.persona);
        if let Entry::Vacant(slot) = parked.entry(id) {
            if let Some(value) = restore(id, mind) {
                slot.insert(value);
            }
        }
    }
    parked
}

/// The files in `dir` that `manifest` does not name: removable once it is published. Records, KV files
/// and token histories (and a record's own staging), never a custody lock or the live directory.
///
/// A sealed slab (`SealedName`, her kept points' rows as a stop left them) is named by no entry: which slabs a stop
/// sealed is in each point's companion record, not the manifest. So it stands or goes with its stop: every sealed
/// slab of a (mind, epoch, generation) that `manifest` or `held` carries is kept, whether or not a record of it can
/// be read, and one of any other stop is removable. A working slab's file is not a sealed one and is never listed.
///
/// Judging a stop that is in no manifest this core read is safe only because this core is the store's one writer
/// from its load to this sweep (`Preserved::at`): no other core can have sealed a stop here in that time.
fn unreferenced(dir: &Path, manifest: &[PreservedMind], held: &[PreservedMind]) -> std::io::Result<Vec<PathBuf>> {
    let named: HashSet<String> = manifest.iter().flat_map(PreservedMind::files).collect(); // cold: a publish sweep builds the named set once per stop
    let standing: HashSet<(uuid::Uuid, u64, u64)> = manifest.iter().chain(held).map(|mind| (mind.persona, mind.epoch, mind.generation)).collect(); // cold: as above
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        // every file of ours is named in UTF-8: any other name is not ours to sweep
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        // `.kept` (card ef91d28c) is a sealed point's companion record, named beside its `.ckp` through the one file
        // owner; a manifest that names the pair protects both, and an interrupted pair's half is ours-and-unnamed, so
        // every publish reclaims it. `.ckpr` was a file-cooled rung's file under the interim slice (#6451), since
        // replaced by an extent of her slab; no manifest names one and this build writes none, so dead runs' leftovers
        // ride the same channel. What cleanup cannot do rides this function's own channel — named, never fatal.
        let ours = [".cpb", ".cpb.tmp", ".kv", ".tok", ".ckp", ".ckp.tmp", ".kept", ".kept.tmp", ".ckpr"].iter().any(|suffix| name.ends_with(suffix));
        let left_by_another_stop = continuum_persona_llama::SealedName::parse(name).is_some_and(|sealed| !standing.contains(&(sealed.persona, sealed.epoch, sealed.generation)));
        if (ours && !named.contains(name)) || left_by_another_stop {
            out.push(path);
        }
    }
    Ok(out)
}

impl PreservedMind {
    /// Every file of hers the manifest names, and every companion record derived from a checkpoint's name (card
    /// ef91d28c): a sealed point stands on two files — its `.ckp` header and its `.kept` record — and neither may be
    /// swept while her entry does. A publish sweep enumerates these once per stop, never in service; every owned name
    /// it collects says why on its own line.
    fn files(&self) -> Vec<String> {
        let mut out = vec![self.record.clone()]; // cold: a publish sweep enumerates names once per stop
        out.extend(self.kv.iter().cloned());
        out.extend([self.tokens.name.clone()]); // cold: as above — an array literal keeps the clone out of any call argument
        for checkpoint in &self.checkpoints {
            let pair = [checkpoint.file.clone(), companion_name(&checkpoint.file)]; // cold: a sealed point's two files, enumerated once per stop
            out.extend(pair);
        }
        out
    }
}

/// Where preserved minds live: the store, the directory of their block files, and the last complete
/// generation's minds (what a mind whose write fails keeps).
pub(super) struct Preserved {
    pub store: Store<PreservedMinds>,
    dir: PathBuf,
    last: Vec<PreservedMind>,
    /// The minds this core holds custody of, from her restore (or her first stop) to the end of the
    /// process: one OS lock per mind, so two cores never both move her files (mind_files.rs).
    custody: std::collections::HashMap<uuid::Uuid, continuum_host::durable::Lock>,
    /// This process is the store's one writer while this is held (`Preserved::at`); released when the store is dropped.
    writer: std::sync::Arc<continuum_host::durable::Lock>,
    /// Entries this core could not read at its resume (another layout, a smaller window): what each of those minds last
    /// had. Every manifest it publishes carries them as they are, beside her newer entry, so their files are never
    /// swept, and a core that can read one resumes her from it (the M5, 2026-12-12 14:02Z: a build that refused four
    /// minds' 300-800k-token state served them cold, and its next stop deleted that state as unnamed).
    held: Vec<PreservedMind>,
}

impl Preserved {
    /// The node's preserved minds, in the directory the disk class `persona-blocks` names (its one owner, so what the
    /// disk reporter weighs is where they are: the class named `cache/persona-blocks` while this wrote beside it).
    pub(super) fn at_home() -> Result<Self, StoreError> {
        let class = continuum_kernel::system_resources::disk_reporters::tracked_dir("persona-blocks").ok_or(StoreError::Unregistered)?;
        Self::at(class.path().to_path_buf())
    }

    /// The store in `dir`, with this process its one writer from here to the end of this value: the lock is taken
    /// before anything is read, and every load, hand-over rename, manifest save and sweep runs under it. A store has
    /// one manifest, replaced whole by each publish, and each publish removes what its manifest does not name; two
    /// cores on one store would each publish over the other and sweep its minds (Codex on #6543). A second opener is
    /// refused here, typed, before it reads or renames a file, and its engine does not start (driver.rs).
    pub(super) fn at(dir: PathBuf) -> Result<Self, StoreError> {
        if let Err(source) = std::fs::create_dir_all(&dir) {
            return Err(StoreError::Dir { dir, source });
        }
        let writer = match continuum_host::durable::lock_path(&dir.join("store.writer"), false) {
            Ok(lock) => lock,
            Err(held) if held.kind() == std::io::ErrorKind::WouldBlock => return Err(StoreError::SecondWriter { dir }),
            Err(source) => return Err(StoreError::Dir { dir, source }),
        };
        Ok(Self { writer: std::sync::Arc::new(writer), store: Store::at(dir.to_path_buf()), dir, last: Vec::new(), custody: std::collections::HashMap::new(), held: Vec::new() })
    }

    /// This store's writer lock, for a part that outlives the store (relief's holder list is process-wide): while it
    /// upgrades, this value is the store's one writer; once it does not, another may be, with a custody of its own.
    pub(super) fn writer(&self) -> std::sync::Weak<continuum_host::durable::Lock> {
        std::sync::Arc::downgrade(&self.writer)
    }

    /// The last complete generation, as loaded at start.
    pub(super) fn remember(&mut self, minds: &[PreservedMind]) {
        self.last = minds.to_vec();
    }

    pub(super) fn last(&self) -> &[PreservedMind] {
        &self.last
    }

    /// Her entry names nothing left (its history is gone): no manifest this core publishes carries it.
    pub(super) fn retire(&mut self, mind: &PreservedMind) {
        self.last.retain(|kept| kept != mind);
    }

    /// Her entry, refused at this resume: kept in every manifest this core publishes.
    pub(super) fn hold(&mut self, mind: PreservedMind) {
        self.held.push(mind);
    }

    pub(super) fn held(&self) -> &[PreservedMind] {
        &self.held
    }

    /// The path of a block file named by a manifest or a generation.
    /// This core's place for its minds' live KV files (UNIFIED-PAGING.md slice 2): its own directory under
    /// `live/`, held under a lease for as long as it runs, so a copy of us beside it never maps there. A
    /// directory whose lease no live core holds belonged to a copy that is gone, and is reclaimed here.
    pub(super) fn live_kv(&self) -> Result<continuum_persona_llama::LiveFiles, StoreError> {
        let root = self.dir.join("live");
        let (instance, reclaimed) = continuum_blocks::Instance::join(&root, &uuid::Uuid::new_v4().simple().to_string())
            .map_err(|source| StoreError::Dir { dir: root.clone(), source })?; // cold: refusal path of the live KV directory
        if reclaimed.instances > 0 {
            continuum_base::probe!(class = "persona.kv_home.reclaimed", instances = reclaimed.instances as u64, bytes = reclaimed.bytes, "live KV of copies that are gone was reclaimed");
        }
        // only the drive is asked of these regions (`Regions::backed`): her mapping is charged where it is mapped
        let regions = continuum_kernel::resources::topology::Topology::node(continuum_blocks::TierKind::Ram)?;
        continuum_persona_llama::LiveFiles::over(instance, std::sync::Arc::new(regions)).map_err(|source| StoreError::Dir { dir: root, source })
    }

    /// This node's directory for what outlives its engine: minds' files and the lane's learned state.
    pub(super) fn dir(&self) -> &Path {
        &self.dir
    }

    pub(super) fn path(&self, file: &str) -> PathBuf {
        self.dir.join(file)
    }

    /// Publish `manifest` (its every block file already written), then remove the block files it no
    /// longer names. A refused save publishes nothing and removes nothing: the last generation stands.
    /// Once the save returns, `manifest` IS the last complete generation, whatever cleanup does after
    /// (Codex on #6159: a failed directory listing after the commit must not leave `last` stale or
    /// report the save as lost). Returns what cleanup could not do, named, never fatal: the next
    /// publish retries it.
    pub(super) fn publish(&mut self, served: &ServedModel, manifest: &[PreservedMind]) -> Published {
        let custody = Custody::of(&self.dir); // cold: once per stop — this commit and relief's cold-KV retirement share the one gate (card c80f527e)
        let _held = custody.gate();
        let manifest = Positional(manifest.to_vec()); // cold: once per stop, beside the manifest's durable write
        let saving = std::time::Instant::now();
        let saved = self.store.save(&Singleton, served, &manifest);
        let save = saving.elapsed();
        if let Err(refused) = saved {
            return Published { outcome: Err(refused.into()), cost: PublishCost::NotSaved { save } };
        }
        self.last = manifest.0;
        let listing = std::time::Instant::now();
        let unnamed = unreferenced(&self.dir, &self.last, &self.held);
        let list = listing.elapsed();
        let unnamed = match unnamed {
            Ok(unnamed) => unnamed,
            Err(failed) => {
                let unlisted = vec![(self.dir.clone(), failed)]; // cold: a store directory that would not list
                return Published { outcome: Ok(unlisted), cost: PublishCost::NotListed { save, list } };
            }
        };
        let sweeping = std::time::Instant::now();
        let (mut kept, mut removed) = (Vec::new(), 0);
        for path in unnamed {
            match std::fs::remove_file(&path) {
                Ok(()) => removed += 1,
                Err(e) => kept.push((path, e)),
            }
        }
        Published { outcome: Ok(kept), cost: PublishCost::Swept { save, list, sweep: sweeping.elapsed(), removed } }
    }
}

/// A stop's publish: whether its manifest was saved (then the files it could not remove), and how far it got.
pub(super) struct Published {
    pub outcome: Result<Vec<(PathBuf, std::io::Error)>, StoreError>,
    pub cost: PublishCost,
}

/// How far a publish got and what each part that ran cost. On the M5's 00:17Z stop of 2027-01-02, 32.8 s passed
/// between the last mind's hand-over and the stop's end and no field said where. A part that did not run has no
/// time at all: a long refused save read as three parts of zero, and a listing that failed as an instant sweep of
/// nothing (Codex on #6808), which is what a reader of the slowest stops would have learned from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PublishCost {
    /// The manifest's save was refused after this long: nothing was listed or removed.
    NotSaved { save: std::time::Duration },
    /// Saved; the store would not list after this long: nothing was removed.
    NotListed { save: std::time::Duration, list: std::time::Duration },
    /// Saved, listed, and `removed` files no manifest names are gone (none is a sweep of nothing, not an absent one).
    Swept { save: std::time::Duration, list: std::time::Duration, sweep: std::time::Duration, removed: u64 },
}

/// The part a publish ended in, as a stop's event names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PublishEnded {
    NotSaved,
    NotListed,
    Swept,
}

impl PublishCost {
    pub(super) fn ended(&self) -> PublishEnded {
        match self {
            Self::NotSaved { .. } => PublishEnded::NotSaved,
            Self::NotListed { .. } => PublishEnded::NotListed,
            Self::Swept { .. } => PublishEnded::Swept,
        }
    }

    /// The save's time: every publish attempts it.
    pub(super) fn save(&self) -> std::time::Duration {
        match self {
            Self::NotSaved { save } | Self::NotListed { save, .. } | Self::Swept { save, .. } => *save,
        }
    }

    /// The listing's time, where the save let it begin.
    pub(super) fn list(&self) -> Option<std::time::Duration> {
        match self {
            Self::NotSaved { .. } => None,
            Self::NotListed { list, .. } | Self::Swept { list, .. } => Some(*list),
        }
    }

    /// The sweep's time and how many files went, where the listing gave it any to look at.
    pub(super) fn swept(&self) -> Option<(std::time::Duration, u64)> {
        match self {
            Self::NotSaved { .. } | Self::NotListed { .. } => None,
            Self::Swept { sweep, removed, .. } => Some((*sweep, *removed)),
        }
    }
}

/// One store directory's custody: the gate its commit and its cold-KV retirement share, and the generations a stop
/// is writing under it. `publish` holds the gate across save-and-sweep; the cold-KV world
/// ([`super::cold_kv::PersonaBlocks`]) holds it across fresh-evidence-and-unlink, so an adoption committed after
/// relief ranked a file can never be the file relief removes (card c80f527e, Codex on fc2f6dd8). A generation is
/// in flight from the moment a stop reserves it, before its first write, until that stop's [`Writing`] is dropped
/// after its commit or its abort: a file of such a generation is named by no manifest yet and is her newest state.
/// The M5, 2027-01-02 13:49:47Z, build 9954e02690: relief ran during a stop, found 30 files of the generation being
/// written beside an older committed one, judged them superseded by comparing two random numbers, and removed
/// them; the stop then published a manifest naming 30 files that were gone. Process-wide per directory: the store's
/// own writer lock already excludes other cores (Codex on #6543), and these are short, non-nesting holds, never
/// held across a mind's write.
pub(super) struct Custody {
    writing: parking_lot::Mutex<HashSet<u64>>,
}

impl Custody {
    pub(super) fn of(dir: &Path) -> std::sync::Arc<Self> {
        static STORES: std::sync::LazyLock<parking_lot::RwLock<std::collections::HashMap<PathBuf, std::sync::Arc<Custody>>>> = std::sync::LazyLock::new(|| parking_lot::RwLock::new(std::collections::HashMap::new()));
        let mut stores = STORES.write();
        stores.entry(dir.to_path_buf()).or_insert_with(|| std::sync::Arc::new(Custody { writing: parking_lot::Mutex::new(HashSet::new()) })).clone() // cold: a directory's custody is resolved once per stop and once per relief pass, never in service
    }

    /// The gate, held: what it guards is the set of generations in flight.
    pub(super) fn gate(&self) -> parking_lot::MutexGuard<'_, HashSet<u64>> {
        self.writing.lock()
    }

    /// Whether a stop is writing `generation` now. Takes the gate: never call it while holding it.
    pub(super) fn is_writing(&self, generation: u64) -> bool {
        self.writing.lock().contains(&generation)
    }
}

/// A stop's hold on the generation it writes: taken before its first write, dropped after its commit or its abort.
pub(super) struct Writing {
    custody: std::sync::Arc<Custody>,
    generation: Generation,
}

impl Writing {
    pub(super) fn generation(&self) -> Generation {
        self.generation
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        self.custody.gate().remove(&self.generation.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_saved_state::Loaded;

    fn mind(n: u128, blocks: &str) -> PreservedMind {
        PreservedMind { persona: uuid::Uuid::from_u128(n), epoch: 1, basis: String::new(), genes: Vec::new(), generation: 1, record: blocks.to_owned(), kv: None, tokens: Tokens { name: format!("{n}.tok"), count: 1 }, checkpoints: Vec::new(), answered: None }
    }

    // what this catches: two stops writing one generation, or a stop writing over a generation files already carry.
    // Either makes a manifest name files another wrote. A drawn number that a file in the store or a stop in flight
    // already has is drawn again, and a stop's hold ends when it is dropped.
    #[test]
    fn a_reserved_generation_is_no_files_and_no_other_stops() {
        let dir = std::env::temp_dir().join(format!("reserve-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("test: the store creates"); // expect: the test's own precondition
        std::fs::write(dir.join(Generation(7).kv(uuid::Uuid::from_u128(1))), b"x").expect("test: a file of generation 7"); // expect: the test's own precondition
        let mut draws = [7u64, 9].into_iter();
        let first = Generation::reserve_drawn(&dir, || Generation(draws.next().unwrap_or(0))).expect("test: the store lists"); // expect: the test's own precondition // unwrap_or: the test's own two draws
        assert_eq!(first.generation(), Generation(9), "the number a file carries was drawn again");
        let mut draws = [9u64, 12].into_iter();
        let second = Generation::reserve_drawn(&dir, || Generation(draws.next().unwrap_or(0))).expect("test: the store lists"); // expect: the test's own precondition // unwrap_or: the test's own two draws
        assert_eq!(second.generation(), Generation(12), "the number another stop is writing was drawn again");
        let custody = Custody::of(&dir);
        assert!(custody.is_writing(9) && custody.is_writing(12));
        drop(first);
        assert!(!custody.is_writing(9) && custody.is_writing(12), "a stop's hold ends with it and no other's does");
        let _ = std::fs::remove_dir_all(&dir); // the test's own temp dir
    }

    #[test]
    fn resume_tries_the_published_stream_before_deeper_history_and_only_retries_refusals() {
        let mut deep = mind(1, "old.cpb");
        deep.tokens.count = 138_705;
        let mut recent = mind(1, "compact.cpb");
        recent.tokens.count = 29_658;
        let older = vec![deep, mind(2, "other-old.cpb")];
        let written = [recent, mind(2, "other-refused.cpb")];
        let manifest = next_manifest(&older, &older, &written);
        let mut tried = Vec::new();
        let parked = resume_published(manifest, |_, entry| {
            let restored = entry.record != "other-refused.cpb";
            tried.push(entry.record);
            restored.then_some(())
        });
        assert_eq!(tried, ["compact.cpb", "other-refused.cpb", "other-old.cpb"]);
        assert_eq!(parked.len(), 2);
    }

    // what this catches (the M5, 2026-12-23, card 92c7327e): sealed slabs of stops no manifest names staying on flash
    // forever (538 files, 255 GB allocated, 42 stops), because the sweep matched a `.kept` suffix a sealed slab's name
    // does not end with. And the other way: a sweep taking a slab of a standing generation (written, carried
    // unwritten, or held because its record could not be read), a working slab's file, or a file that is not ours.
    #[test]
    fn a_sealed_slab_goes_with_its_stop_and_never_while_its_generation_stands() {
        let sealed_at = |persona: u128, epoch: u64, generation: u64, slab: u32| format!("{}", continuum_persona_llama::SealedName { persona: uuid::Uuid::from_u128(persona), epoch, generation, slab });
        let sealed = |persona: u128, generation: u64, slab: u32| sealed_at(persona, 1, generation, slab);
        let at = |persona: u128, generation: u64| PreservedMind { generation, ..mind(persona, &format!("{persona}.{generation}.cpb")) };
        let dir = tempfile::tempdir().expect("test: a directory"); // expect: the test's own precondition
        // written this stop (mind 1 at 9), carried unwritten from an older stop (mind 2 at 4), held unreadable (mind 3 at 2)
        let (manifest, held) = ([at(1, 9), at(2, 4)], [at(3, 2)]);
        let stay = [sealed(1, 9, 0), sealed(1, 9, 1), sealed(2, 4, 0), sealed(3, 2, 7), format!("{}.1.kept.0", uuid::Uuid::from_u128(1)), format!("{}.1.kept.8.0.tmp", uuid::Uuid::from_u128(1))];
        // an older stop of a written mind, an interrupted stop newer than the manifest, another epoch, a mind in no entry
        let go = [sealed(1, 8, 0), sealed(2, 5, 0), sealed_at(1, 2, 9, 0), sealed(4, 9, 0)];
        for name in stay.iter().chain(&go).map(String::as_str).chain(["notes.txt"]) {
            std::fs::write(dir.path().join(name), b"rows").expect("test: write"); // expect: the test's own precondition
        }
        let listed = unreferenced(dir.path(), &manifest, &held).expect("test: the store lists"); // expect: the test's own precondition
        let is_listed = |name: &str| listed.iter().any(|path| path.file_name().and_then(|file| file.to_str()) == Some(name));
        for name in &go {
            assert!(is_listed(name), "a slab of a stop no standing entry carries goes: {name}");
        }
        for name in stay.iter().map(String::as_str).chain(["notes.txt"]) {
            assert!(!is_listed(name), "this one stays: {name}");
        }
        assert_eq!(listed.len(), go.len(), "and nothing else is listed: {listed:?}");
    }

    // what this catches (Codex on #6543): two cores on one store. Each would load the manifest, publish its own over
    // the other's and sweep the files its manifest does not name, so the later stop deletes the earlier one's minds.
    // The second opener is refused before it reads or renames anything; once the first has closed, the next opener
    // finds the whole generation the first published: its manifest, and every record, token history and sealed slab.
    #[test]
    fn a_store_has_one_writer_and_the_next_finds_all_it_published() {
        let dir = tempfile::tempdir().expect("test: a directory"); // expect: the test's own precondition
        let served = ServedModel { model: "m".into() };
        let at = |persona: u128, generation: u64| PreservedMind { generation, ..mind(persona, &format!("{persona}.{generation}.cpb")) };
        let slab = |persona: u128, generation: u64| format!("{}", continuum_persona_llama::SealedName { persona: uuid::Uuid::from_u128(persona), epoch: 1, generation, slab: 0 });
        let manifest = [at(1, 9), at(2, 4)];
        let mut first = Preserved::at(dir.path().to_path_buf()).expect("test: the first core opens the store"); // expect: the test's own precondition
        // a true contender: another open of the same directory while the first is alive, in a thread of its own
        let contended = dir.path().to_path_buf();
        let second = std::thread::spawn(move || Preserved::at(contended).map(|_| ())).join().expect("test: the contender ran"); // expect: the test's own precondition
        assert!(matches!(second, Err(StoreError::SecondWriter { .. })), "the second opener is refused, typed: {second:?}");
        for mind in &manifest {
            for name in [mind.record.as_str(), mind.tokens.name.as_str(), slab(mind.persona.as_u128(), mind.generation).as_str()] {
                std::fs::write(first.path(name), b"hers").expect("test: write"); // expect: the test's own precondition
            }
        }
        std::fs::write(first.path(&slab(1, 8)), b"an older stop's").expect("test: write"); // expect: the test's own precondition
        let unremoved = first.publish(&served, &manifest).outcome.expect("test: publish"); // expect: the test's own precondition
        assert!(unremoved.is_empty(), "cleanup ran: {unremoved:?}");
        // still refused while the first lives, after its publish
        assert!(matches!(Preserved::at(dir.path().to_path_buf()), Err(StoreError::SecondWriter { .. })), "held to the end of the first");
        drop(first); // the first core closes: its process releases the store
        let next = Preserved::at(dir.path().to_path_buf()).expect("test: the next core opens it"); // expect: the test's own precondition
        let loaded = next.store.load(&Singleton, &served);
        assert!(matches!(loaded, Loaded::Matched(_)), "the manifest loads: {}", loaded.describe());
        let Loaded::Matched(loaded) = loaded else { return };
        assert_eq!(loaded.0, manifest, "the whole generation the first published");
        for mind in &manifest {
            for name in [mind.record.as_str(), mind.tokens.name.as_str(), slab(mind.persona.as_u128(), mind.generation).as_str()] {
                assert!(next.path(name).exists(), "hers is there to restore from: {name}");
            }
        }
        assert!(!next.path(&slab(1, 8)).exists(), "and the older stop's slab went with it");
    }

    // what this catches (Codex on #6543 at a782474ece): a writer lock that only excludes openers in its own process.
    // The contender here is a second PROCESS (this test binary run again on this one test, told the directory): it
    // opens the store and holds it until its input closes. While it lives this process is refused; when it has
    // exited, with nothing released by hand, this process opens the store.
    #[test]
    fn a_second_process_is_the_stores_writer_until_it_exits() {
        const HOLD: &str = "CONTINUUM_TEST_HOLD_STORE";
        if let Some(dir) = std::env::var_os(HOLD) {
            // the other process: hold the store, say so, and live until the parent closes our input
            let held = Preserved::at(PathBuf::from(dir));
            println!("store {}", if held.is_ok() { "held" } else { "refused" });
            let mut until_closed = String::new();
            std::io::stdin().read_line(&mut until_closed).ok();
            return;
        }
        use std::io::BufRead;
        let dir = tempfile::tempdir().expect("test: a directory"); // expect: the test's own precondition
        let mut holder = std::process::Command::new(std::env::current_exe().expect("test: this binary")) // expect: the test's own precondition
            .args(["--exact", "inference::backends::persona_scheduler::preserve::tests::a_second_process_is_the_stores_writer_until_it_exits", "--nocapture", "--test-threads", "1"])
            .env(HOLD, dir.path())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("test: the other process starts"); // expect: the test's own precondition
        let mut said = std::io::BufReader::new(holder.stdout.take().expect("test: its output")).lines(); // expect: the test's own precondition
        let holds = said.by_ref().map_while(Result::ok).any(|line| line.contains("store held"));
        assert!(holds, "the other process opened the store first");
        assert!(matches!(Preserved::at(dir.path().to_path_buf()), Err(StoreError::SecondWriter { .. })), "refused while another process is the writer");
        drop(holder.stdin.take()); // its input closes: it returns from its test and exits
        assert!(holder.wait().expect("test: it exits").success(), "the other process ended cleanly"); // expect: the test's own precondition
        Preserved::at(dir.path().to_path_buf()).expect("test: its exit released the store"); // expect: the test's own precondition
    }

    // what this catches (Codex on #6159): a stop interrupted between a block write and the manifest
    // pairing the old manifest's token histories with newer blocks. The new generation's file never
    // has the old one's name, so the published manifest still names blocks that are its own.
    #[test]
    fn an_interrupted_stop_leaves_the_last_generation_whole() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let served = ServedModel { model: "m".into() };
        let mut preserved = Preserved::at(dir.path().to_path_buf()).expect("test: a store"); // expect: the test's own precondition
        let first = Generation::fresh();
        std::fs::write(preserved.path(&first.record(uuid::Uuid::from_u128(1))), b"generation one").expect("test: write"); // expect: the test's own precondition
        let published = vec![mind(1, &first.record(uuid::Uuid::from_u128(1)))];
        preserved.publish(&served, &published).outcome.expect("test: publish"); // expect: the test's own precondition

        // the next stop writes her blocks, then the process ends before its manifest
        let second = Generation::fresh();
        assert_ne!(first.record(uuid::Uuid::from_u128(1)), second.record(uuid::Uuid::from_u128(1)), "a new generation never overwrites a named file");
        std::fs::write(preserved.path(&second.record(uuid::Uuid::from_u128(1))), b"generation two").expect("test: write"); // expect: the test's own precondition

        drop(preserved); // that core closed: the store has one writer at a time
        let reopened = Preserved::at(dir.path().to_path_buf()).expect("test: reopen"); // expect: the test's own precondition
        let loaded = reopened.store.load(&Singleton, &served);
        assert!(matches!(loaded, Loaded::Matched(_)), "the last manifest loads: {}", loaded.describe());
        let Loaded::Matched(loaded) = loaded else { return };
        assert_eq!(loaded.0, published, "the last complete generation, unchanged");
        assert_eq!(std::fs::read(reopened.path(&loaded.0[0].record)).ok().as_deref(), Some(&b"generation one"[..]), "with its own blocks");
    }

    // what this catches (Codex on #6159): a resident dropped from the next manifest because this stop
    // did not write her (her write failed, her resume was refused, she had no turn). Only a newer
    // write replaces her entry.
    #[test]
    fn a_mind_not_written_this_stop_keeps_her_last_complete_entry() {
        let last = vec![mind(1, "a.old.cpb"), mind(2, "b.old.cpb"), mind(3, "c.old.cpb")];
        let next = next_manifest(&last, &[], &[mind(1, "a.new.cpb")]);
        assert_eq!(next, vec![mind(1, "a.new.cpb"), mind(2, "b.old.cpb"), mind(3, "c.old.cpb")], "written: new; the rest: as they were");
    }

    // regression for the M5, 2026-12-12 14:02Z: a refused entry replaced, and its files swept, once the build that refused
    // her served her cold and stopped. Her held entry stays beside her new one, and its files outlive the publish.
    #[test]
    fn a_refused_entry_outlives_her_cold_restart_and_its_files_are_kept() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let mut preserved = Preserved::at(dir.path().to_path_buf()).expect("test: a store"); // expect: the test's own precondition
        for file in ["a.deep.cpb", "a.deep.kv", "a.cold.cpb", "b.old.cpb"] {
            std::fs::write(preserved.path(file), b"rows").expect("test: write"); // expect: the test's own precondition
        }
        let deep = PreservedMind { kv: Some("a.deep.kv".into()), ..mind(1, "a.deep.cpb") };
        preserved.remember(&[deep.clone(), mind(2, "b.old.cpb")]);
        preserved.hold(deep.clone());
        let manifest = next_manifest(preserved.last(), preserved.held(), &[mind(1, "a.cold.cpb")]);
        assert_eq!(manifest, vec![mind(1, "a.cold.cpb"), deep, mind(2, "b.old.cpb")], "her cold entry, her held one, the rest as they were");
        let kept = preserved.publish(&ServedModel { model: "m".into() }, &manifest).outcome.expect("test: publish"); // expect: the test's own precondition
        assert!(kept.is_empty(), "{kept:?}");
        for file in ["a.deep.cpb", "a.deep.kv", "a.cold.cpb", "b.old.cpb"] {
            assert!(preserved.path(file).exists(), "{file} kept");
        }
    }

    // what this catches (Codex on #6159, the highest-risk path): a refused restore followed by a stop
    // deleting her last saved blocks. Saved at one boot, refused at the next (a smaller window), a
    // stop before her next turn, then a boot that fits her: her original history and blocks resume.
    #[test]
    fn a_refused_restore_then_a_stop_keeps_her_history_and_blocks() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let served = ServedModel { model: "m".into() };
        let her = uuid::Uuid::from_u128(1);
        let mut saved_at = Preserved::at(dir.path().to_path_buf()).expect("test: a store"); // expect: the test's own precondition
        let file = Generation::fresh().record(her);
        std::fs::write(saved_at.path(&file), b"her rows at the large window").expect("test: write"); // expect: the test's own precondition
        // her genes and their files travel with her (a resumed resident learns before her next turn, 2026-11-26)
        let genes = vec![crate::inference::backends::persona_scheduler::Gene { id: "served".into(), path: "/genes/served/adapter.gguf".into(), scale: 1.0 }];
        let original = vec![PreservedMind { persona: her, epoch: 1, basis: "served:1".into(), genes, generation: 1, record: file.clone(), kv: None, tokens: Tokens { name: format!("{her}.tok"), count: 3 }, checkpoints: Vec::new(), answered: None }];
        saved_at.publish(&served, &original).outcome.expect("test: publish"); // expect: the test's own precondition

        // the smaller boot: her manifest loads, her read is refused, so she never enters the warm
        // table; the stop before her next turn writes nobody
        drop(saved_at); // that core closed: the store has one writer at a time
        let mut refused_at = Preserved::at(dir.path().to_path_buf()).expect("test: reopen"); // expect: the test's own precondition
        let loaded = refused_at.store.load(&Singleton, &served);
        assert!(matches!(loaded, Loaded::Matched(_)), "her manifest loads: {}", loaded.describe());
        let Loaded::Matched(loaded) = loaded else { return };
        refused_at.remember(&loaded.0);
        let manifest = next_manifest(refused_at.last(), refused_at.held(), &[]);
        let unremoved = refused_at.publish(&served, &manifest).outcome.expect("test: publish"); // expect: the test's own precondition
        assert!(unremoved.is_empty(), "{unremoved:?}");

        // the boot that fits her
        drop(refused_at); // that core closed: the store has one writer at a time
        let fits = Preserved::at(dir.path().to_path_buf()).expect("test: reopen"); // expect: the test's own precondition
        let back = fits.store.load(&Singleton, &served);
        assert!(matches!(back, Loaded::Matched(_)), "her manifest loads: {}", back.describe());
        let Loaded::Matched(back) = back else { return };
        assert_eq!(back.0, original, "her original history and file");
        assert_eq!(std::fs::read(fits.path(&back.0[0].record)).ok().as_deref(), Some(&b"her rows at the large window"[..]), "her blocks, never deleted");
    }

    // what this catches (Codex on #6159): a committed manifest reported as lost, and `last` left
    // stale, when cleanup cannot list the directory after the save. The new generation is
    // authoritative from the commit; the listing failure comes back as cleanup.
    #[test]
    fn a_cleanup_failure_after_the_commit_leaves_the_new_generation_authoritative() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let mut preserved = Preserved::at(dir.path().to_path_buf()).expect("test: a store"); // expect: the test's own precondition
        preserved.dir = dir.path().join("listing-fails-here");
        let manifest = vec![mind(1, "a.g2.cpb")];
        let cleanup = preserved.publish(&ServedModel { model: "m".into() }, &manifest).outcome.expect("test: the save committed"); // expect: the test's own precondition
        assert_eq!(cleanup.len(), 1, "the listing failure is reported as cleanup: {cleanup:?}");
        assert_eq!(preserved.last(), manifest.as_slice(), "last is the committed generation");
    }

    // what this catches (Codex on #6808): a stop's event reporting parts that never ran as zero time. A refused
    // save read as an instant save, listing and sweep; a failed listing as an instant sweep of nothing. Each
    // publish says the part it ended in, and only the parts that ran have a time; an empty sweep is Some(0).
    #[test]
    fn a_publish_times_only_the_parts_that_ran_and_says_where_it_ended() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let served = ServedModel { model: "m".into() };
        let manifest = vec![mind(1, "a.g2.cpb")];
        let mut swept = Preserved::at(dir.path().join("swept")).expect("test: a store"); // expect: the test's own precondition
        let cost = swept.publish(&served, &manifest).cost;
        assert_eq!((cost.ended(), cost.list().is_some(), cost.swept().map(|(_, removed)| removed)), (PublishEnded::Swept, true, Some(0)), "an empty sweep ran: {cost:?}");
        let mut unlisted = Preserved::at(dir.path().join("unlisted")).expect("test: a store"); // expect: the test's own precondition
        unlisted.dir = dir.path().join("listing-fails-here");
        let cost = unlisted.publish(&served, &manifest).cost;
        assert_eq!((cost.ended(), cost.list().is_some(), cost.swept()), (PublishEnded::NotListed, true, None), "the listing was attempted and timed, the sweep never ran: {cost:?}");
        let mut unsaved = Preserved::at(dir.path().join("unsaved")).expect("test: a store"); // expect: the test's own precondition
        std::fs::write(dir.path().join("a-file"), b"not a directory").expect("test: write"); // expect: the test's own precondition
        unsaved.store = Store::at(dir.path().join("a-file").join("store"));
        let refused = unsaved.publish(&served, &manifest);
        assert!(refused.outcome.is_err(), "the save was refused");
        assert_eq!((refused.cost.ended(), refused.cost.list(), refused.cost.swept()), (PublishEnded::NotSaved, None, None), "nothing after the save ran: {:?}", refused.cost);
        assert!(unsaved.last().is_empty(), "a refused save leaves the last generation standing");
    }

    // what this catches (Codex on #6791): two of her kept points at one end handed over under one name, so the second
    // write replaced the first's file and a sealed point's companion named only one of the two places. Every place
    // names its own file and its own companion at the same end, and one place names the same file every time.
    #[test]
    fn two_places_holding_one_end_are_two_files_and_two_companions() {
        let (generation, persona) = (Generation(7), uuid::Uuid::new_v4());
        let places = [CheckpointSlot::View, CheckpointSlot::PreviousView, CheckpointSlot::Learned, CheckpointSlot::EarliestLearned, CheckpointSlot::Settled, CheckpointSlot::Rung];
        let names: HashSet<String> = places.iter().map(|slot| generation.checkpoint(persona, 40, *slot)).collect(); // cold: a test's six names
        assert_eq!(names.len(), places.len(), "a file for each place at the same end");
        let companions: HashSet<String> = names.iter().map(|name| companion_name(name)).collect(); // cold: a test's six names
        assert_eq!(companions.len(), places.len(), "and a companion for each");
        assert!(names.is_disjoint(&companions), "a companion is never a checkpoint's own file");
        assert_eq!(generation.checkpoint(persona, 40, CheckpointSlot::View), generation.checkpoint(persona, 40, CheckpointSlot::View));
        assert_ne!(generation.checkpoint(persona, 40, CheckpointSlot::View), generation.checkpoint(persona, 41, CheckpointSlot::View), "and its end still names it");
    }


    // what this catches: publishing removing a file the manifest names (her record, KV file or history),
    // removing a custody lock (deleting a lock file races the next locker), or leaving a file it no
    // longer names to fill the disk (her checkpoint of an older generation, a torn one, a sealed point's
    // companion whose entry was lost — Codex on #6451's interrupted pair — and a dead run's `.ckpr` are
    // all included). After a publish only the named files, their derived companions, and the locks remain.
    #[test]
    fn a_publish_removes_only_what_it_no_longer_names() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let mut preserved = Preserved::at(dir.path().to_path_buf()).expect("test: a store"); // expect: the test's own precondition
        let files = ["a.g1.cpb", "a.g2.cpb", "a.g2.kv", "a.g2.tok", "a.g2.ckp", "a.g1.kv", "a.g1.tok", "a.g1.ckp", "a.g2.ckp.tmp", "b.g1.cpb", "b.g2.cpb.tmp", "a.custody", "a.g2.kept", "b.g1.kept", "a.g0.ckpr"];
        for file in files {
            std::fs::write(preserved.path(file), b"rows").expect("test: write"); // expect: the test's own precondition
        }
        let a = PreservedMind { kv: Some("a.g2.kv".into()), tokens: Tokens { name: "a.g2.tok".into(), count: 1 }, checkpoints: vec![PreservedCheckpoint { file: "a.g2.ckp".into(), end: 1, slot: CheckpointSlot::View }], ..mind(1, "a.g2.cpb") };
        let kept = preserved.publish(&ServedModel { model: "m".into() }, &[a, mind(2, "b.g1.cpb")]).outcome.expect("test: publish"); // expect: the test's own precondition
        assert!(kept.is_empty(), "{kept:?}");
        let mut left: Vec<String> = std::fs::read_dir(dir.path()).expect("test: list").filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| files.contains(&n.as_str())).collect(); // expect: the test's own precondition
        left.sort();
        assert_eq!(left, ["a.custody", "a.g2.ckp", "a.g2.cpb", "a.g2.kept", "a.g2.kv", "a.g2.tok", "b.g1.cpb"].map(str::to_owned));
    }
}
