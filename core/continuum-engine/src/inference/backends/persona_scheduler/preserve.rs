//! The minds an engine preserved across a restart (CONTINUUM-ENGINE 4.16, restore is the norm), as a
//! kind of the one contract for state that outlives a process (`continuum-saved-state`). The envelope
//! gives the atomic save, the generation and digest, and the typed load verdict; the contract
//! (the base: its model, quant tier and file digest, `artifacts::served_base`) is compared field by
//! field, so another base's minds load as `Diverged`, never as hers.
//!
//! **One directory per base** (`bases/<digest>`): a mind's blocks, checkpoints, in-work gene and its
//! optimizer moments were computed under one base's weights, so each base keeps its own generation and a
//! publish sweeps only its own directory. Serving another base never touches them; serving this one again
//! resumes them. Custody locks and the live KV directory are the node's, at the root. Each mind's blocks are written by the fork beside it (raw rows; the fork checks owner,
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

mod adopt_flat;
mod mind_files;
pub(super) use crate::model_registry::artifacts::served_base::BaseIdentity;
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
    #[error(transparent)]
    Save(#[from] SaveError),
    #[error("the served base could not be identified: {0}")]
    Base(#[from] crate::model_registry::artifacts::served_base::BaseUnread),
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
    /// Her shadow's last kept pair (driver/in_work/kept.rs): her weights and her optimizer's block of one generation,
    /// the one her next growth resumes. `None` when no shadow of hers has learned.
    pub shadow: Option<PreservedShadow>,
    /// Her last answered generation while nothing below its end changed: her next act follows it after the restart as
    /// after a swap. `None` when none stands.
    pub answered: Option<PreservedAnswer>,
}

/// The generation her blocks hold through `end` (its request id), as her stop handed it over.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct PreservedAnswer {
    pub request: crate::ai::RequestId,
    pub end: u64,
}

/// Her shadow's pair as the manifest names it: her weights (GGUF) and her optimizer's block, written by one stop.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct PreservedShadow {
    pub adapter: String,
    pub optimizer: String,
}

/// Her checkpoint as the manifest names it: its file, the tokens it holds through (exclusive end), a prefix of her
/// token history under the genes her blocks were computed under, and the place in her history it goes back to.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct PreservedCheckpoint {
    pub file: String,
    pub end: u64,
    pub slot: CheckpointSlot,
}

/// Where a checkpoint lives in her history (driver/history.rs): one of her kept boundaries, or a rung of her ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum CheckpointSlot {
    View,
    PreviousView,
    Learned,
    EarliestLearned,
    Rung,
}

/// Her token history, as the manifest names it: raw `i32`s in their own file, `count` of them, one write of the bytes
/// she holds, never an encoding.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Tokens {
    pub name: String,
    pub count: u64,
}

/// What a preserved mind is valid against: the base she ran on. Written by position.
impl Encoded for BaseIdentity {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), Unencodable> {
        positional::encode(self, out)
    }
    fn decode(bytes: &[u8]) -> Result<Self, Undecodable> {
        positional::decode(bytes)
    }
}

impl Contract for BaseIdentity {
    fn diverged(&self, saved: &Self) -> Option<&'static str> {
        if self.model_id != saved.model_id {
            Some("model")
        } else if self.tier != saved.tier {
            Some("quant tier")
        } else {
            (self.digest != saved.digest).then_some("base digest")
        }
    }
}

/// The kind: the minds one engine preserved at its last complete stop.
pub(super) struct PreservedMinds;

impl SavedState for PreservedMinds {
    const KIND: &'static str = "preserved-minds";
    const FORMAT: u32 = 11;
    const RETENTION: Retention = Retention::PerKey { bound: "one per base, in its directory: the last complete generation, replaced only once a stop's every write landed" };
    type Key = Singleton;
    type Contract = BaseIdentity;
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

    /// Her checkpoint ending at `end`'s name in this generation: one file per checkpoint, each named by its end.
    pub(super) fn checkpoint(self, persona: uuid::Uuid, end: usize) -> String {
        format!("{persona}.{:016x}.{end}.ckp", self.0)
    }

    /// Her shadow's weights' name in this generation.
    pub(super) fn shadow_adapter(self, persona: uuid::Uuid) -> String {
        format!("{persona}.{:016x}.iwa", self.0)
    }

    /// Her shadow's optimizer block's name in this generation.
    pub(super) fn shadow_optimizer(self, persona: uuid::Uuid) -> String {
        format!("{persona}.{:016x}.iwo", self.0)
    }
}

/// The manifest a stop publishes: every mind written this generation, and every other mind of the
/// last complete generation, as she was. An entry leaves only when a newer write replaces it: a mind
/// whose write failed, whose resume was refused (a smaller window at boot), or who had no turn before
/// this stop keeps her last entry and her file (nothing this stop wrote has its name). Codex on #6159:
/// a refused restore followed by a stop must never delete her last saved blocks.
pub(super) fn next_manifest(last: &[PreservedMind], written: &[PreservedMind]) -> Vec<PreservedMind> {
    let replaced: HashSet<uuid::Uuid> = written.iter().map(|mind| mind.persona).collect();
    let kept = last.iter().filter(|mind| !replaced.contains(&mind.persona)).cloned();
    written.iter().cloned().chain(kept).collect()
}

/// The files in `dir` that `manifest` does not name: removable once it is published. Records, KV files
/// and token histories (and a record's own staging), never a custody lock or the live directory.
fn unreferenced(dir: &Path, manifest: &[PreservedMind]) -> std::io::Result<Vec<PathBuf>> {
    let named: HashSet<&str> = manifest.iter().flat_map(PreservedMind::files).collect();
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        // every file of ours is named in UTF-8: any other name is not ours to sweep
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        let ours = [".cpb", ".cpb.tmp", ".kv", ".tok", ".ckp", ".ckp.tmp", ".iwa", ".iwo"].iter().any(|suffix| name.ends_with(suffix));
        if ours && !named.contains(name) {
            out.push(path);
        }
    }
    Ok(out)
}

impl PreservedMind {
    /// Every file of hers the manifest names.
    fn files(&self) -> impl Iterator<Item = &str> {
        let checkpoints = self.checkpoints.iter().map(|checkpoint| checkpoint.file.as_str());
        let shadow = self.shadow.iter().flat_map(|pair| [pair.adapter.as_str(), pair.optimizer.as_str()]);
        std::iter::once(self.record.as_str()).chain(self.kv.as_deref()).chain([self.tokens.name.as_str()]).chain(checkpoints).chain(shadow)
    }
}

/// Where preserved minds live: the store, the directory of their block files, and the last complete
/// generation's minds (what a mind whose write fails keeps).
pub(super) struct Preserved {
    store: Store<PreservedMinds>,
    /// The base this engine serves: what its directory's minds are valid against.
    base: BaseIdentity,
    /// The node's directory: custody locks, the live KV instances and every base's directory.
    root: PathBuf,
    /// This base's directory: its manifest and the files it names.
    dir: PathBuf,
    last: Vec<PreservedMind>,
    /// The minds this core holds custody of, from her restore (or her first stop) to the end of the
    /// process: one OS lock per mind, so two cores never both move her files (mind_files.rs).
    custody: std::collections::HashMap<uuid::Uuid, continuum_host::durable::Lock>,
}

impl Preserved {
    /// The node's preserved minds, in the directory the disk class `persona-blocks` names (its one owner, so what the
    /// disk reporter weighs is where they are: the class named `cache/persona-blocks` while this wrote beside it).
    /// The store of the base whose first file is `weights`, identified here (each shard's content digest is kept
    /// under the root, so a file is read whole once).
    pub(super) fn at_home(model_id: &str, weights: &Path) -> Result<Self, StoreError> {
        let class = continuum_kernel::system_resources::disk_reporters::tracked_dir("persona-blocks").ok_or(StoreError::Unregistered)?;
        let root = class.path().to_path_buf();
        let digests = Store::at(root.join(crate::model_registry::artifacts::served_base::ShardDigest::KIND));
        let base = crate::model_registry::artifacts::served_base::identity(model_id, weights, &digests)?;
        Self::at(root, base, weights)
    }

    /// The store of `base` under `root`. A flat generation an earlier build left at the root is adopted into
    /// its base's directory or set aside first (adopt_flat.rs): nothing here publishes over it.
    fn at(root: PathBuf, base: BaseIdentity, weights: &Path) -> Result<Self, StoreError> {
        let dir = root.join("bases").join(base.digest.short());
        if let Err(source) = std::fs::create_dir_all(&dir) {
            return Err(StoreError::Dir { dir, source });
        }
        let store = Store::at(dir.clone());
        adopt_flat::adopt(&root, &dir, &store, &base, weights).map_err(|source| StoreError::Dir { dir: root.clone(), source })?;
        Ok(Self { store, base, root, dir, last: Vec::new(), custody: std::collections::HashMap::new() })
    }

    /// This base's last published generation, as the saved-state contract judges it.
    pub(super) fn load(&self) -> continuum_saved_state::Loaded<std::sync::Arc<Positional<Vec<PreservedMind>>>> {
        self.store.load(&Singleton, &self.base)
    }

    /// The node's directory for state that is not one base's: the lane's learned state.
    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    /// The last complete generation, as loaded at start.
    pub(super) fn remember(&mut self, minds: &[PreservedMind]) {
        self.last = minds.to_vec();
    }

    pub(super) fn last(&self) -> &[PreservedMind] {
        &self.last
    }

    /// The path of a block file named by a manifest or a generation.
    /// This core's place for its minds' live KV files (UNIFIED-PAGING.md slice 2): its own directory under
    /// `live/`, held under a lease for as long as it runs, so a copy of us beside it never maps there. A
    /// directory whose lease no live core holds belonged to a copy that is gone, and is reclaimed here.
    pub(super) fn live_kv(&self) -> Result<continuum_blocks::Instance, StoreError> {
        let root = self.root.join("live");
        let (instance, reclaimed) = continuum_blocks::Instance::join(&root, &uuid::Uuid::new_v4().simple().to_string())
            .map_err(|source| StoreError::Dir { dir: root, source })?;
        if reclaimed.instances > 0 {
            continuum_base::probe!(class = "persona.kv_home.reclaimed", instances = reclaimed.instances as u64, bytes = reclaimed.bytes, "live KV of copies that are gone was reclaimed");
        }
        Ok(instance)
    }

    /// This base's directory: its minds' files.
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
    pub(super) fn publish(&mut self, manifest: &[PreservedMind]) -> Result<Vec<(PathBuf, std::io::Error)>, StoreError> {
        let manifest = Positional(manifest.to_vec());
        self.store.save(&Singleton, &self.base, &manifest)?;
        self.last = manifest.0;
        let unnamed = match unreferenced(&self.dir, &self.last) {
            Ok(unnamed) => unnamed,
            Err(listing) => return Ok(vec![(self.dir.clone(), listing)]),
        };
        let mut kept = Vec::new();
        for path in unnamed {
            if let Err(e) = std::fs::remove_file(&path) {
                kept.push((path, e));
            }
        }
        Ok(kept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_saved_state::Loaded;

    /// A base named `model`, its digest the name's bytes.
    pub(in super::super) fn base(model: &str) -> BaseIdentity {
        let mut digest = [0u8; 32];
        for (to, from) in digest.iter_mut().zip(model.bytes()) {
            *to = from;
        }
        BaseIdentity { model_id: model.to_owned(), tier: Some(15), digest: crate::model_registry::artifacts::served_base::BaseDigest(digest) }
    }

    pub(in super::super) fn mind(n: u128, blocks: &str) -> PreservedMind {
        PreservedMind { persona: uuid::Uuid::from_u128(n), epoch: 1, basis: String::new(), genes: Vec::new(), generation: 1, record: blocks.to_owned(), kv: None, tokens: Tokens { name: format!("{n}.tok"), count: 1 }, checkpoints: Vec::new(), shadow: None, answered: None }
    }

    // what this catches (Codex on #6159): a stop interrupted between a block write and the manifest
    // pairing the old manifest's token histories with newer blocks. The new generation's file never
    // has the old one's name, so the published manifest still names blocks that are its own.
    #[test]
    fn an_interrupted_stop_leaves_the_last_generation_whole() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let mut preserved = Preserved::at(dir.path().to_path_buf(), base("m"), Path::new("m.gguf")).expect("test: a store"); // expect: the test's own precondition
        let first = Generation::fresh();
        std::fs::write(preserved.path(&first.record(uuid::Uuid::from_u128(1))), b"generation one").expect("test: write"); // expect: the test's own precondition
        let published = vec![mind(1, &first.record(uuid::Uuid::from_u128(1)))];
        preserved.publish(&published).expect("test: publish"); // expect: the test's own precondition

        // the next stop writes her blocks, then the process ends before its manifest
        let second = Generation::fresh();
        assert_ne!(first.record(uuid::Uuid::from_u128(1)), second.record(uuid::Uuid::from_u128(1)), "a new generation never overwrites a named file");
        std::fs::write(preserved.path(&second.record(uuid::Uuid::from_u128(1))), b"generation two").expect("test: write"); // expect: the test's own precondition

        let reopened = Preserved::at(dir.path().to_path_buf(), base("m"), Path::new("m.gguf")).expect("test: reopen"); // expect: the test's own precondition
        let loaded = reopened.load();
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
        let next = next_manifest(&last, &[mind(1, "a.new.cpb")]);
        assert_eq!(next, vec![mind(1, "a.new.cpb"), mind(2, "b.old.cpb"), mind(3, "c.old.cpb")], "written: new; the rest: as they were");
    }

    // what this catches (Codex on #6159, the highest-risk path): a refused restore followed by a stop
    // deleting her last saved blocks. Saved at one boot, refused at the next (a smaller window), a
    // stop before her next turn, then a boot that fits her: her original history and blocks resume.
    #[test]
    fn a_refused_restore_then_a_stop_keeps_her_history_and_blocks() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let her = uuid::Uuid::from_u128(1);
        let mut saved_at = Preserved::at(dir.path().to_path_buf(), base("m"), Path::new("m.gguf")).expect("test: a store"); // expect: the test's own precondition
        let file = Generation::fresh().record(her);
        std::fs::write(saved_at.path(&file), b"her rows at the large window").expect("test: write"); // expect: the test's own precondition
        // her genes and their files travel with her (a resumed resident learns before her next turn, 2026-11-26)
        let genes = vec![crate::inference::backends::persona_scheduler::Gene { id: "served".into(), path: "/genes/served/adapter.gguf".into(), scale: 1.0 }];
        let original = vec![PreservedMind { persona: her, epoch: 1, basis: "served:1".into(), genes, generation: 1, record: file.clone(), kv: None, tokens: Tokens { name: format!("{her}.tok"), count: 3 }, checkpoints: Vec::new(), shadow: None, answered: None }];
        saved_at.publish(&original).expect("test: publish"); // expect: the test's own precondition

        // the smaller boot: her manifest loads, her read is refused, so she never enters the warm
        // table; the stop before her next turn writes nobody
        let mut refused_at = Preserved::at(dir.path().to_path_buf(), base("m"), Path::new("m.gguf")).expect("test: reopen"); // expect: the test's own precondition
        let loaded = refused_at.load();
        assert!(matches!(loaded, Loaded::Matched(_)), "her manifest loads: {}", loaded.describe());
        let Loaded::Matched(loaded) = loaded else { return };
        refused_at.remember(&loaded.0);
        let manifest = next_manifest(refused_at.last(), &[]);
        let unremoved = refused_at.publish(&manifest).expect("test: publish"); // expect: the test's own precondition
        assert!(unremoved.is_empty(), "{unremoved:?}");

        // the boot that fits her
        let fits = Preserved::at(dir.path().to_path_buf(), base("m"), Path::new("m.gguf")).expect("test: reopen"); // expect: the test's own precondition
        let back = fits.load();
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
        let mut preserved = Preserved::at(dir.path().to_path_buf(), base("m"), Path::new("m.gguf")).expect("test: a store"); // expect: the test's own precondition
        preserved.dir = dir.path().join("listing-fails-here");
        let manifest = vec![mind(1, "a.g2.cpb")];
        let cleanup = preserved.publish(&manifest).expect("test: the save committed"); // expect: the test's own precondition
        assert_eq!(cleanup.len(), 1, "the listing failure is reported as cleanup: {cleanup:?}");
        assert_eq!(preserved.last(), manifest.as_slice(), "last is the committed generation");
    }

    // what this catches: publishing removing a file the manifest names (her record, KV file or history),
    // removing a custody lock (deleting a lock file races the next locker), or leaving a file it no
    // longer names to fill the disk (her checkpoint of an older generation, or a torn one, included).
    // After a publish only the named files and the locks remain.
    #[test]
    fn a_publish_removes_only_what_it_no_longer_names() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let mut preserved = Preserved::at(dir.path().to_path_buf(), base("m"), Path::new("m.gguf")).expect("test: a store"); // expect: the test's own precondition
        let files = ["a.g1.cpb", "a.g2.cpb", "a.g2.kv", "a.g2.tok", "a.g2.ckp", "a.g1.kv", "a.g1.tok", "a.g1.ckp", "a.g2.ckp.tmp", "b.g1.cpb", "b.g2.cpb.tmp", "a.custody"];
        for file in files {
            std::fs::write(preserved.path(file), b"rows").expect("test: write"); // expect: the test's own precondition
        }
        let a = PreservedMind { kv: Some("a.g2.kv".into()), tokens: Tokens { name: "a.g2.tok".into(), count: 1 }, checkpoints: vec![PreservedCheckpoint { file: "a.g2.ckp".into(), end: 1, slot: CheckpointSlot::View }], ..mind(1, "a.g2.cpb") };
        let kept = preserved.publish(&[a, mind(2, "b.g1.cpb")]).expect("test: publish"); // expect: the test's own precondition
        assert!(kept.is_empty(), "{kept:?}");
        let mut left: Vec<String> = std::fs::read_dir(preserved.dir()).expect("test: list").filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| files.contains(&n.as_str())).collect(); // expect: the test's own precondition
        left.sort();
        assert_eq!(left, ["a.custody", "a.g2.ckp", "a.g2.cpb", "a.g2.kv", "a.g2.tok", "b.g1.cpb"].map(str::to_owned));
    }

    // what this catches: a published entry naming her shadow's pair while the sweep removes it, or a replaced pair
    // left forever beside the one her entry names
    #[test]
    fn her_entry_keeps_the_shadow_pair_it_names_and_the_publish_removes_the_one_it_replaced() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let mut preserved = Preserved::at(dir.path().to_path_buf(), base("m"), Path::new("m.gguf")).expect("test: a store"); // expect: the test's own precondition
        let files = ["a.g2.cpb", "a.g1.iwa", "a.g1.iwo", "a.g2.iwa", "a.g2.iwo"];
        for file in files {
            std::fs::write(preserved.path(file), b"rows").expect("test: write"); // expect: the test's own precondition
        }
        let a = PreservedMind { shadow: Some(PreservedShadow { adapter: "a.g2.iwa".into(), optimizer: "a.g2.iwo".into() }), ..mind(1, "a.g2.cpb") };
        preserved.publish(&[a]).expect("test: publish"); // expect: the test's own precondition
        let mut left: Vec<String> = std::fs::read_dir(preserved.dir()).expect("test: list").filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| files.contains(&n.as_str())).collect(); // expect: the test's own precondition
        left.sort();
        assert_eq!(left, ["a.g2.cpb", "a.g2.iwa", "a.g2.iwo"].map(str::to_owned));
    }

    mod per_base {
        use super::*;

        /// A mind of `preserved`'s base with her record, token history and in-work pair written, each holding `bytes`.
        fn written(preserved: &Preserved, stem: &str, bytes: &[u8]) -> PreservedMind {
            let named = |suffix: &str| format!("{stem}.g1.{suffix}");
            for suffix in ["cpb", "tok", "iwa", "iwo"] {
                std::fs::write(preserved.path(&named(suffix)), bytes).expect("test: write"); // expect: the test's own precondition
            }
            PreservedMind { tokens: Tokens { name: named("tok"), count: 1 }, shadow: Some(PreservedShadow { adapter: named("iwa"), optimizer: named("iwo") }), ..mind(1, &named("cpb")) }
        }

        fn bytes_of(preserved: &Preserved, mind: &PreservedMind) -> Vec<Vec<u8>> {
            mind.files().map(|file| std::fs::read(preserved.path(file)).expect("test: her file is there")).collect() // expect: what the test asserts
        }

        // what this catches (the M5 was one switch from it, 2026-12-11): serving another base, or another quant
        // tier of the same model, publishing over this base's manifest and sweeping its minds' checkpoints,
        // in-work genes and optimizer moments. A -> B -> A: A's files are byte-identical and A resumes.
        #[test]
        fn serving_another_base_keeps_this_bases_minds_and_learned_pairs() {
            let root = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
            let open = |base: BaseIdentity| Preserved::at(root.path().to_path_buf(), base, Path::new("m.gguf")).expect("test: a store"); // expect: the test's own precondition
            let mut a = open(base("a"));
            let hers = written(&a, "a", b"computed under base a");
            a.publish(std::slice::from_ref(&hers)).expect("test: publish a"); // expect: the test's own precondition
            let before = bytes_of(&a, &hers);

            let other_quant = BaseIdentity { tier: Some(7), digest: base("a-q8").digest, ..base("a") };
            for other in [base("b"), other_quant] {
                let mut b = open(other);
                assert_eq!(b.load(), Loaded::Absent, "another base starts with no minds, never with this base's");
                let theirs = written(&b, "b", b"computed under another base");
                b.publish(&[theirs]).expect("test: publish b"); // expect: the test's own precondition
            }

            let again = open(base("a"));
            assert_eq!(again.load().matched().map(|minds| minds.0.clone()).ok(), Some(vec![hers.clone()]), "base a resumes its own generation");
            assert_eq!(bytes_of(&again, &hers), before, "her record, history, gene and moments are byte-identical");
        }

        // what this catches: a publish that fails on another base costing this base anything.
        #[test]
        fn another_bases_failed_publish_changes_nothing_of_this_bases() {
            let root = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
            let open = |base: BaseIdentity| Preserved::at(root.path().to_path_buf(), base, Path::new("m.gguf")).expect("test: a store"); // expect: the test's own precondition
            let mut a = open(base("a"));
            let hers = written(&a, "a", b"computed under base a");
            a.publish(std::slice::from_ref(&hers)).expect("test: publish a"); // expect: the test's own precondition
            let before = bytes_of(&a, &hers);

            let mut b = open(base("b"));
            let theirs = written(&b, "b", b"computed under base b");
            // base b's directory becomes a file: its manifest cannot be saved
            std::fs::remove_dir_all(b.dir()).expect("test: remove"); // expect: the test's own precondition
            std::fs::write(b.dir(), b"not a directory").expect("test: write"); // expect: the test's own precondition
            assert!(b.publish(&[theirs]).is_err(), "the publish is refused");

            let again = open_existing(root.path(), "a");
            assert!(again.load().matched().is_ok(), "base a still resumes");
            assert_eq!(bytes_of(&again, &hers), before);
        }

        /// Base `model`'s store under `root` without touching any other base's directory.
        fn open_existing(root: &Path, model: &str) -> Preserved {
            Preserved::at(root.to_path_buf(), base(model), Path::new("m.gguf")).expect("test: a store") // expect: the test's own precondition
        }
    }
}
