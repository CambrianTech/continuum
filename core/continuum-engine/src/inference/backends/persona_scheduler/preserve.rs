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
    #[error(transparent)]
    Save(#[from] SaveError),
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
    /// loads them again (gene.rs). A manifest written before they were kept names none.
    #[serde(default)]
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

/// A format-8 entry, by position as format 8 wrote it: her mark's request id as its text.
#[derive(serde::Deserialize)]
struct PreservedMindV8 {
    persona: uuid::Uuid,
    epoch: u64,
    basis: String,
    genes: Vec<super::Gene>,
    generation: u64,
    record: String,
    kv: Option<String>,
    tokens: Tokens,
    checkpoints: Vec<PreservedCheckpoint>,
    shadow: Option<PreservedShadow>,
    answered: Option<PreservedAnswerV8>,
}

#[derive(serde::Deserialize)]
struct PreservedAnswerV8 {
    request: String,
    end: u64,
}

/// A format-7 entry, by position as format 7 wrote it: the generation her blocks end with, without its end.
#[derive(serde::Deserialize)]
struct PreservedMindV7 {
    persona: uuid::Uuid,
    epoch: u64,
    basis: String,
    genes: Vec<super::Gene>,
    generation: u64,
    record: String,
    kv: Option<String>,
    tokens: Tokens,
    checkpoints: Vec<PreservedCheckpoint>,
    shadow: Option<PreservedShadow>,
    answered: Option<String>,
}

/// A format-6 entry, by position as format 6 wrote it: every field but the generation her blocks end with.
#[derive(serde::Deserialize)]
struct PreservedMindV6 {
    persona: uuid::Uuid,
    epoch: u64,
    basis: String,
    genes: Vec<super::Gene>,
    generation: u64,
    record: String,
    kv: Option<String>,
    tokens: Tokens,
    checkpoints: Vec<PreservedCheckpoint>,
    shadow: Option<PreservedShadow>,
}

/// Her shadow's pair as the manifest names it: her weights (GGUF) and her optimizer's block, written by one stop.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct PreservedShadow {
    pub adapter: String,
    pub optimizer: String,
}

/// A format-4 entry, by position as format 4 wrote it: every field but her shadow, which format 4 did not keep.
#[derive(serde::Deserialize)]
struct PreservedMindV4 {
    persona: uuid::Uuid,
    epoch: u64,
    basis: String,
    genes: Vec<super::Gene>,
    generation: u64,
    record: String,
    kv: Option<String>,
    tokens: Tokens,
    checkpoint: Option<PreservedCheckpointV5>,
}

/// A format-5 entry, by position as format 5 wrote it: one checkpoint, her view end.
#[derive(serde::Deserialize)]
struct PreservedMindV5 {
    persona: uuid::Uuid,
    epoch: u64,
    basis: String,
    genes: Vec<super::Gene>,
    generation: u64,
    record: String,
    kv: Option<String>,
    tokens: Tokens,
    checkpoint: Option<PreservedCheckpointV5>,
    shadow: Option<PreservedShadow>,
}

/// A format-4 or format-5 checkpoint, by position: her view end's file and end.
#[derive(serde::Deserialize)]
struct PreservedCheckpointV5 {
    file: String,
    end: u64,
}

impl PreservedCheckpointV5 {
    /// The one checkpoint formats 4 and 5 kept: her view end.
    fn upgraded(self) -> PreservedCheckpoint {
        PreservedCheckpoint { file: self.file, end: self.end, slot: CheckpointSlot::View }
    }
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

/// Her token history, as the manifest names it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) enum Tokens {
    /// Raw `i32`s in their own file, `count` of them: one write of the bytes she holds, never an encoding.
    File { name: String, count: u64 },
    /// A format-1 or format-2 manifest's history, carried until her next stop writes the file: the one
    /// migration (Codex: a preserved mind never starts cold for a format change). Deleted once no node
    /// holds a format-2 manifest.
    Migrating(Vec<i32>),
}

impl Tokens {
    /// How many tokens she held.
    pub(super) fn count(&self) -> u64 {
        match self {
            Self::File { count, .. } => *count,
            Self::Migrating(held) => held.len() as u64,
        }
    }
}

/// A format-1 or format-2 entry: her history inline, her rows inside her one block file (`blocks`;
/// format 1 had none named, and hers was the fixed `<persona>.cpb`).
#[derive(serde::Deserialize)]
struct PreservedMindV2 {
    persona: uuid::Uuid,
    epoch: u64,
    basis: String,
    held: Vec<i32>,
    #[serde(default)]
    blocks: Option<String>,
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
    const FORMAT: u32 = 9;
    const RETENTION: Retention = Retention::PerKey { bound: "one per node: the last complete generation, replaced only once a stop's every write landed" };
    type Key = Singleton;
    type Contract = ServedModel;
    type Value = Positional<Vec<PreservedMind>>;
    type Medium = OwnedFile;

    /// Formats 1 and 2 held her rows inside her one block file and her history inline: each becomes a
    /// record holding her rows (the fork reads a format-1 record as one) and a migrating history, so she
    /// resumes warm, and her next stop writes the current format. Format 3 kept no checkpoint: each of
    /// its minds is read as she was, with none (her first turn after it re-prefills once, as before).
    fn upgrade(found: u32, old: serde_json::Value) -> Option<Self::Value> {
        if found == 3 {
            let serde_json::Value::Array(mut minds) = old else { return None };
            for mind in &mut minds {
                let mind = mind.as_object_mut()?;
                mind.insert("checkpoints".into(), serde_json::Value::Array(Vec::new()));
                mind.insert("shadow".into(), serde_json::Value::Null);
                mind.insert("answered".into(), serde_json::Value::Null); // format 3 kept no mark
            }
            return serde_json::from_value(serde_json::Value::Array(minds)).ok(); // disk boundary: the saved-state envelope's format-3 body
        }
        let minds: Vec<PreservedMindV2> = matches!(found, 1 | 2).then(|| serde_json::from_value(old).ok()).flatten()?; // disk boundary: the saved-state envelope's format-1/2 body
        Some(Positional(minds.into_iter().map(|m| PreservedMind {
            record: match m.blocks {
                Some(named) => named,
                None => format!("{}.cpb", m.persona), // format 1 named no file: hers was at this fixed name
            },
            persona: m.persona,
            epoch: m.epoch,
            basis: m.basis,
            genes: Vec::new(), // a format-1 or format-2 manifest kept no gene files
            generation: 0, // a format-1 record carries none, and the fork reads it under any
            kv: None,
            tokens: Tokens::Migrating(m.held),
            checkpoints: Vec::new(), // a format-1 or format-2 manifest kept no checkpoint
            shadow: None,
            answered: None, // nor the generation her blocks end with
        }).collect()))
    }

    /// Format 4 kept no shadow, and formats 4 and 5 kept one checkpoint, her view end: each of their minds is read as
    /// she was, her one checkpoint as her view end, so every preserved mind resumes as warm across the formats that
    /// added her shadow and her ladder. Formats 4 to 6 kept no mark of the generation her blocks end with: her first act
    /// after such a restart is sent whole, once.
    fn upgrade_body(found: u32, body: &[u8]) -> Option<Self::Value> {
        // formats 7 and 8 wrote her mark's request id as its text; every one was a uuid the inference module minted, so
        // one that does not parse is not her mark and the body is refused
        if found == 8 {
            let eight: Vec<PreservedMindV8> = continuum_saved_state::positional::decode(body).ok()?; // disk boundary: a format-8 body, by its own field order
            return eight.into_iter().map(|m| {
                let answered = match m.answered {
                    Some(mark) => Some(PreservedAnswer { request: mark.request.parse().ok()?, end: mark.end }), // disk boundary: format 8's text id
                    None => None,
                };
                Some(PreservedMind { persona: m.persona, epoch: m.epoch, basis: m.basis, genes: m.genes, generation: m.generation, record: m.record, kv: m.kv, tokens: m.tokens, checkpoints: m.checkpoints, shadow: m.shadow, answered })
            }).collect::<Option<Vec<_>>>().map(Positional);
        }
        // format 7 kept her mark only while her blocks ended exactly with it, so its end is her saved count
        if found == 7 {
            let seven: Vec<PreservedMindV7> = continuum_saved_state::positional::decode(body).ok()?; // disk boundary: a format-7 body, by its own field order
            return seven.into_iter().map(|m| {
                let end = m.tokens.count();
                let answered = match m.answered {
                    Some(text) => Some(PreservedAnswer { request: text.parse().ok()?, end }), // disk boundary: format 7's text id
                    None => None,
                };
                Some(PreservedMind { persona: m.persona, epoch: m.epoch, basis: m.basis, genes: m.genes, generation: m.generation, record: m.record, kv: m.kv, tokens: m.tokens, checkpoints: m.checkpoints, shadow: m.shadow, answered })
            }).collect::<Option<Vec<_>>>().map(Positional);
        }
        if found == 6 {
            let six: Vec<PreservedMindV6> = continuum_saved_state::positional::decode(body).ok()?; // disk boundary: a format-6 body, by its own field order
            return Some(Positional(six.into_iter().map(|m| PreservedMind { persona: m.persona, epoch: m.epoch, basis: m.basis, genes: m.genes, generation: m.generation, record: m.record, kv: m.kv, tokens: m.tokens, checkpoints: m.checkpoints, shadow: m.shadow, answered: None }).collect()));
        }
        let minds: Vec<PreservedMindV5> = match found {
            4 => {
                let four: Vec<PreservedMindV4> = continuum_saved_state::positional::decode(body).ok()?; // disk boundary: a format-4 body, by its own field order
                four.into_iter().map(|m| PreservedMindV5 { persona: m.persona, epoch: m.epoch, basis: m.basis, genes: m.genes, generation: m.generation, record: m.record, kv: m.kv, tokens: m.tokens, checkpoint: m.checkpoint, shadow: None }).collect()
            }
            5 => continuum_saved_state::positional::decode(body).ok()?, // disk boundary: a format-5 body, by its own field order
            _ => return None,
        };
        Some(Positional(minds.into_iter().map(|m| PreservedMind {
            persona: m.persona,
            epoch: m.epoch,
            basis: m.basis,
            genes: m.genes,
            generation: m.generation,
            record: m.record,
            kv: m.kv,
            tokens: m.tokens,
            checkpoints: m.checkpoint.map(PreservedCheckpointV5::upgraded).into_iter().collect(),
            shadow: m.shadow,
            answered: None,
        }).collect()))
    }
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
        let tokens = match &self.tokens {
            Tokens::File { name, .. } => Some(name.as_str()),
            Tokens::Migrating(_) => None,
        };
        let checkpoints = self.checkpoints.iter().map(|checkpoint| checkpoint.file.as_str());
        let shadow = self.shadow.iter().flat_map(|pair| [pair.adapter.as_str(), pair.optimizer.as_str()]);
        std::iter::once(self.record.as_str()).chain(self.kv.as_deref()).chain(tokens).chain(checkpoints).chain(shadow)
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
}

impl Preserved {
    /// The node's preserved minds, in the directory the disk class `persona-blocks` names (its one owner, so what the
    /// disk reporter weighs is where they are: the class named `cache/persona-blocks` while this wrote beside it).
    pub(super) fn at_home() -> Result<Self, StoreError> {
        let class = continuum_kernel::system_resources::disk_reporters::tracked_dir("persona-blocks").ok_or(StoreError::Unregistered)?;
        Self::at(class.path().to_path_buf())
    }

    fn at(dir: PathBuf) -> Result<Self, StoreError> {
        if let Err(source) = std::fs::create_dir_all(&dir) {
            return Err(StoreError::Dir { dir, source });
        }
        Ok(Self { store: Store::at(dir.to_path_buf()), dir, last: Vec::new(), custody: std::collections::HashMap::new() })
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
        let root = self.dir.join("live");
        let (instance, reclaimed) = continuum_blocks::Instance::join(&root, &uuid::Uuid::new_v4().simple().to_string())
            .map_err(|source| StoreError::Dir { dir: root, source })?;
        if reclaimed.instances > 0 {
            continuum_base::probe!(class = "persona.kv_home.reclaimed", instances = reclaimed.instances as u64, bytes = reclaimed.bytes, "live KV of copies that are gone was reclaimed");
        }
        Ok(instance)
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
    pub(super) fn publish(&mut self, served: &ServedModel, manifest: &[PreservedMind]) -> Result<Vec<(PathBuf, std::io::Error)>, StoreError> {
        let manifest = Positional(manifest.to_vec());
        self.store.save(&Singleton, served, &manifest)?;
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

    fn mind(n: u128, blocks: &str) -> PreservedMind {
        PreservedMind { persona: uuid::Uuid::from_u128(n), epoch: 1, basis: String::new(), genes: Vec::new(), generation: 1, record: blocks.to_owned(), kv: None, tokens: Tokens::Migrating(vec![n as i32]), checkpoints: Vec::new(), shadow: None, answered: None }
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
        preserved.publish(&served, &published).expect("test: publish"); // expect: the test's own precondition

        // the next stop writes her blocks, then the process ends before its manifest
        let second = Generation::fresh();
        assert_ne!(first.record(uuid::Uuid::from_u128(1)), second.record(uuid::Uuid::from_u128(1)), "a new generation never overwrites a named file");
        std::fs::write(preserved.path(&second.record(uuid::Uuid::from_u128(1))), b"generation two").expect("test: write"); // expect: the test's own precondition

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
        let next = next_manifest(&last, &[mind(1, "a.new.cpb")]);
        assert_eq!(next, vec![mind(1, "a.new.cpb"), mind(2, "b.old.cpb"), mind(3, "c.old.cpb")], "written: new; the rest: as they were");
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
        let original = vec![PreservedMind { persona: her, epoch: 1, basis: "served:1".into(), genes, generation: 1, record: file.clone(), kv: None, tokens: Tokens::File { name: format!("{her}.tok"), count: 3 }, checkpoints: Vec::new(), shadow: None, answered: None }];
        saved_at.publish(&served, &original).expect("test: publish"); // expect: the test's own precondition

        // the smaller boot: her manifest loads, her read is refused, so she never enters the warm
        // table; the stop before her next turn writes nobody
        let mut refused_at = Preserved::at(dir.path().to_path_buf()).expect("test: reopen"); // expect: the test's own precondition
        let loaded = refused_at.store.load(&Singleton, &served);
        assert!(matches!(loaded, Loaded::Matched(_)), "her manifest loads: {}", loaded.describe());
        let Loaded::Matched(loaded) = loaded else { return };
        refused_at.remember(&loaded.0);
        let manifest = next_manifest(refused_at.last(), &[]);
        let unremoved = refused_at.publish(&served, &manifest).expect("test: publish"); // expect: the test's own precondition
        assert!(unremoved.is_empty(), "{unremoved:?}");

        // the boot that fits her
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
        let cleanup = preserved.publish(&ServedModel { model: "m".into() }, &manifest).expect("test: the save committed"); // expect: the test's own precondition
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
        let mut preserved = Preserved::at(dir.path().to_path_buf()).expect("test: a store"); // expect: the test's own precondition
        let files = ["a.g1.cpb", "a.g2.cpb", "a.g2.kv", "a.g2.tok", "a.g2.ckp", "a.g1.kv", "a.g1.tok", "a.g1.ckp", "a.g2.ckp.tmp", "b.g1.cpb", "b.g2.cpb.tmp", "a.custody"];
        for file in files {
            std::fs::write(preserved.path(file), b"rows").expect("test: write"); // expect: the test's own precondition
        }
        let a = PreservedMind { kv: Some("a.g2.kv".into()), tokens: Tokens::File { name: "a.g2.tok".into(), count: 1 }, checkpoints: vec![PreservedCheckpoint { file: "a.g2.ckp".into(), end: 1, slot: CheckpointSlot::View }], ..mind(1, "a.g2.cpb") };
        let kept = preserved.publish(&ServedModel { model: "m".into() }, &[a, mind(2, "b.g1.cpb")]).expect("test: publish"); // expect: the test's own precondition
        assert!(kept.is_empty(), "{kept:?}");
        let mut left: Vec<String> = std::fs::read_dir(dir.path()).expect("test: list").filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| files.contains(&n.as_str())).collect(); // expect: the test's own precondition
        left.sort();
        assert_eq!(left, ["a.custody", "a.g2.ckp", "a.g2.cpb", "a.g2.kv", "a.g2.tok", "b.g1.cpb"].map(str::to_owned));
    }

    // what this catches (Codex, 2026-11-25: a named cold start loses her continuity): a format change
    // dropping every preserved mind at the first start after it. Format 1 (her blocks at a fixed name)
    // and format 2 (named per generation) both upgrade to a record holding her rows and her history
    // carried until her next stop, so she resumes warm; format 3 (no checkpoint kept) reads as she was.
    #[test]
    fn an_older_manifest_upgrades_and_her_mind_resumes_warm() {
        let id = uuid::Uuid::from_u128(7);
        let migrated = |record: String| vec![PreservedMind { persona: id, epoch: 3, basis: String::new(), genes: Vec::new(), generation: 0, record, kv: None, tokens: Tokens::Migrating(vec![1, 2]), checkpoints: Vec::new(), shadow: None, answered: None }];
        let one = serde_json::json!([{ "persona": id, "epoch": 3, "basis": "", "held": [1, 2] }]);
        assert_eq!(PreservedMinds::upgrade(1, one), Some(Positional(migrated(format!("{id}.cpb")))));
        let two = serde_json::json!([{ "persona": id, "epoch": 3, "basis": "", "held": [1, 2], "blocks": format!("{id}.abc.cpb") }]);
        assert_eq!(PreservedMinds::upgrade(2, two), Some(Positional(migrated(format!("{id}.abc.cpb")))));
        // format 3 kept no checkpoint: each mind as she was, with none
        let mut three = serde_json::to_value(migrated(format!("{id}.abc.cpb"))).expect("test: a format-3 body"); // expect: the test's own precondition
        three[0].as_object_mut().expect("test: one mind").remove("checkpoints"); // expect: the test's own precondition
        assert_eq!(PreservedMinds::upgrade(3, three), Some(Positional(migrated(format!("{id}.abc.cpb")))));
        // format 4 (the binary envelope, by position, before her shadow): decoded in its own field order, each mind
        // with no shadow, so the format that added it starts no resident cold (the M5, 2026-12-07)
        let four = PreservedMindV4Body { persona: id, epoch: 3, basis: String::new(), genes: Vec::new(), generation: 0, record: format!("{id}.abc.cpb"), kv: None, tokens: Tokens::Migrating(vec![1, 2]), checkpoint: None };
        let mut body = Vec::new();
        continuum_saved_state::positional::encode(&vec![four], &mut body).expect("test: a format-4 body"); // expect: the test's own precondition
        assert_eq!(PreservedMinds::upgrade_body(4, &body), Some(Positional(migrated(format!("{id}.abc.cpb")))));
        assert_eq!(PreservedMinds::upgrade_body(3, &body), None, "only formats 4 to 7 are read by position");
        // format 5 (one checkpoint, her view end): her one checkpoint comes back as her view end, her shadow as it was
        let shadow = PreservedShadow { adapter: format!("{id}.abc.iwa"), optimizer: format!("{id}.abc.iwo") };
        let five = PreservedMindV5Body { persona: id, epoch: 3, basis: String::new(), genes: Vec::new(), generation: 0, record: format!("{id}.abc.cpb"), kv: None, tokens: Tokens::Migrating(vec![1, 2]), checkpoint: Some(CheckpointV5Body { file: format!("{id}.abc.ckp"), end: 2 }), shadow: Some(shadow.clone()) };
        let mut body = Vec::new();
        continuum_saved_state::positional::encode(&vec![five], &mut body).expect("test: a format-5 body"); // expect: the test's own precondition
        let view = PreservedCheckpoint { file: format!("{id}.abc.ckp"), end: 2, slot: CheckpointSlot::View };
        let warm = vec![PreservedMind { checkpoints: vec![view], shadow: Some(shadow), ..migrated(format!("{id}.abc.cpb")).remove(0) }];
        assert_eq!(PreservedMinds::upgrade_body(5, &body), Some(Positional(warm.clone())));
        // format 6 (her ladder, no mark of the generation her blocks end with; what the M5 held at 9518f8bbac): every
        // field as it was, and no mark, so her first act after it is sent whole, once
        let six = PreservedMindV6Body { persona: id, epoch: 3, basis: String::new(), genes: Vec::new(), generation: 0, record: format!("{id}.abc.cpb"), kv: None, tokens: Tokens::Migrating(vec![1, 2]), checkpoints: warm[0].checkpoints.clone(), shadow: warm[0].shadow.clone() };
        let mut body = Vec::new();
        continuum_saved_state::positional::encode(&vec![six], &mut body).expect("test: a format-6 body"); // expect: the test's own precondition
        assert_eq!(PreservedMinds::upgrade_body(6, &body), Some(Positional(warm.clone())));
        // format 7 (her mark without its end; what the M5 held at 762234515e): saved only while her blocks ended exactly
        // with it, so its end is her saved count
        let answered = crate::ai::RequestId::mint();
        let seven = PreservedMindV7Body { persona: id, epoch: 3, basis: String::new(), genes: Vec::new(), generation: 0, record: format!("{id}.abc.cpb"), kv: None, tokens: Tokens::Migrating(vec![1, 2]), checkpoints: warm[0].checkpoints.clone(), shadow: warm[0].shadow.clone(), answered: Some(answered.to_string()) };
        let mut body = Vec::new();
        continuum_saved_state::positional::encode(&vec![seven], &mut body).expect("test: a format-7 body"); // expect: the test's own precondition
        let marked = vec![PreservedMind { answered: Some(PreservedAnswer { request: answered, end: 2 }), ..warm[0].clone() }];
        assert_eq!(PreservedMinds::upgrade_body(7, &body), Some(Positional(marked.clone())));
        // format 8 (her mark with its end, its request id as text; what the M5 held at 00df570fa2): read as she was,
        // the id parsed to the uuid it named
        let eight = |request: String| PreservedMindV8Body { persona: id, epoch: 3, basis: String::new(), genes: Vec::new(), generation: 0, record: format!("{id}.abc.cpb"), kv: None, tokens: Tokens::Migrating(vec![1, 2]), checkpoints: warm[0].checkpoints.clone(), shadow: warm[0].shadow.clone(), answered: Some(PreservedAnswerV8Body { request, end: 2 }) };
        let mut body = Vec::new();
        continuum_saved_state::positional::encode(&vec![eight(answered.to_string())], &mut body).expect("test: a format-8 body"); // expect: the test's own precondition
        assert_eq!(PreservedMinds::upgrade_body(8, &body), Some(Positional(marked)));
        // what this catches: a stored mark that names no uuid is not one the inference module minted; the body is
        // refused rather than given a mark it never had
        let mut body = Vec::new();
        continuum_saved_state::positional::encode(&vec![eight("act-1".into())], &mut body).expect("test: a format-8 body"); // expect: the test's own precondition
        assert_eq!(PreservedMinds::upgrade_body(8, &body), None);
    }

    // the format-8 entry as format 8 wrote it, field for field
    #[derive(serde::Serialize)]
    struct PreservedMindV8Body {
        persona: uuid::Uuid,
        epoch: u64,
        basis: String,
        genes: Vec<super::super::Gene>,
        generation: u64,
        record: String,
        kv: Option<String>,
        tokens: Tokens,
        checkpoints: Vec<PreservedCheckpoint>,
        shadow: Option<PreservedShadow>,
        answered: Option<PreservedAnswerV8Body>,
    }

    #[derive(serde::Serialize)]
    struct PreservedAnswerV8Body {
        request: String,
        end: u64,
    }

    // the format-7 entry as format 7 wrote it, field for field
    #[derive(serde::Serialize)]
    struct PreservedMindV7Body {
        persona: uuid::Uuid,
        epoch: u64,
        basis: String,
        genes: Vec<super::super::Gene>,
        generation: u64,
        record: String,
        kv: Option<String>,
        tokens: Tokens,
        checkpoints: Vec<PreservedCheckpoint>,
        shadow: Option<PreservedShadow>,
        answered: Option<String>,
    }

    // the format-6 entry as format 6 wrote it, field for field
    #[derive(serde::Serialize)]
    struct PreservedMindV6Body {
        persona: uuid::Uuid,
        epoch: u64,
        basis: String,
        genes: Vec<super::super::Gene>,
        generation: u64,
        record: String,
        kv: Option<String>,
        tokens: Tokens,
        checkpoints: Vec<PreservedCheckpoint>,
        shadow: Option<PreservedShadow>,
    }

    // the format-4 entry as format 4 wrote it, field for field
    #[derive(serde::Serialize)]
    struct PreservedMindV4Body {
        persona: uuid::Uuid,
        epoch: u64,
        basis: String,
        genes: Vec<super::super::Gene>,
        generation: u64,
        record: String,
        kv: Option<String>,
        tokens: Tokens,
        checkpoint: Option<CheckpointV5Body>,
    }

    // the format-5 entry as format 5 wrote it, field for field
    #[derive(serde::Serialize)]
    struct PreservedMindV5Body {
        persona: uuid::Uuid,
        epoch: u64,
        basis: String,
        genes: Vec<super::super::Gene>,
        generation: u64,
        record: String,
        kv: Option<String>,
        tokens: Tokens,
        checkpoint: Option<CheckpointV5Body>,
        shadow: Option<PreservedShadow>,
    }

    // a format-4 or format-5 checkpoint, field for field
    #[derive(serde::Serialize)]
    struct CheckpointV5Body {
        file: String,
        end: u64,
    }

    // what this catches: a published entry naming her shadow's pair while the sweep removes it, or a replaced pair
    // left forever beside the one her entry names
    #[test]
    fn her_entry_keeps_the_shadow_pair_it_names_and_the_publish_removes_the_one_it_replaced() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let mut preserved = Preserved::at(dir.path().to_path_buf()).expect("test: a store"); // expect: the test's own precondition
        let files = ["a.g2.cpb", "a.g1.iwa", "a.g1.iwo", "a.g2.iwa", "a.g2.iwo"];
        for file in files {
            std::fs::write(preserved.path(file), b"rows").expect("test: write"); // expect: the test's own precondition
        }
        let a = PreservedMind { shadow: Some(PreservedShadow { adapter: "a.g2.iwa".into(), optimizer: "a.g2.iwo".into() }), ..mind(1, "a.g2.cpb") };
        preserved.publish(&ServedModel { model: "m".into() }, &[a]).expect("test: publish"); // expect: the test's own precondition
        let mut left: Vec<String> = std::fs::read_dir(dir.path()).expect("test: list").filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| files.contains(&n.as_str())).collect(); // expect: the test's own precondition
        left.sort();
        assert_eq!(left, ["a.g2.cpb", "a.g2.iwa", "a.g2.iwo"].map(str::to_owned));
    }
}
