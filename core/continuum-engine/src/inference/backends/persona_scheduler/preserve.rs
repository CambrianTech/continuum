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
// the one-shot format-11 to 12 migration (slice B): test-only until its effectful half (reown and write) lands on this branch
#[cfg(test)]
mod migrate;
pub(super) mod served_rooms;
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

/// Why a format-11 entry has no place in format 12 (preserve/migrate.rs): it stays under the id format 11 wrote, held in
/// every manifest, and nothing binds or moves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, serde::Serialize, serde::Deserialize)]
pub(super) enum Unplaced {
    #[error("no citizen on this node's roster owns stream {stream}")]
    NotOnRoster { stream: uuid::Uuid },
    #[error("no served-rooms entry names stream {stream} at generation {generation}: its room is unknown")]
    NoServedRoom { stream: uuid::Uuid, generation: u64 },
    #[error("stream {stream} at generation {generation} is named with {rooms} different rooms")]
    Ambiguous { stream: uuid::Uuid, generation: u64, rooms: usize },
    #[error("{entries} entries would hold stream {to} (moved there, or kept there unplaced)")]
    Collides { to: uuid::Uuid, entries: usize },
    #[error("stream {stream} is both a citizen's id and a citizen's mind room on the roster")]
    TwoIdentities { stream: uuid::Uuid },
    #[error("open stream {stream} at generation {generation} is recorded as serving mind room {room}, where only its owner is a member and never through an open stream")]
    ServedMindRoom { stream: uuid::Uuid, generation: u64, room: uuid::Uuid },
}

/// Whose stream an entry is: the citizen it belongs to, or, for an entry the format-12 migration could not place, why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum Owner {
    Of(uuid::Uuid),
    Unplaced(Unplaced),
}

/// One preserved mind: who she is, her genes, the stop that handed her over, and her three files in
/// the store's directory (UNIFIED-PAGING slice 2): her record, her KV file when her storage was one, and
/// her token history (exactly what her blocks hold).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct PreservedMind {
    /// The stream her blocks belong to (`Stream::id`), the id the fork stamped them with.
    pub persona: uuid::Uuid,
    /// Whose stream it is: her genes are said and her learning kept by who she is, whichever stream of hers runs.
    pub owner: Owner,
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
    pub request: crate::ai::RequestId,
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

/// Where a checkpoint lives in her history (driver/history.rs): one of her kept boundaries, or a rung of her ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum CheckpointSlot {
    View,
    PreviousView,
    Learned,
    EarliestLearned,
    Settled,
    Rung,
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
    /// 12: a stream per room she acts in, each entry naming its owner (slice B); an 11 is refused, and moved only by the
    /// explicit one-shot migration (preserve/migrate.rs), never read by this kind.
    const FORMAT: u32 = 12;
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

/// The files in `dir` that `manifest` does not name: removable once it is published. Records, KV files
/// and token histories (and a record's own staging), never a custody lock or the live directory.
fn unreferenced(dir: &Path, manifest: &[PreservedMind]) -> std::io::Result<Vec<PathBuf>> {
    let named: HashSet<&str> = manifest.iter().flat_map(PreservedMind::files).collect();
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        // every file of ours is named in UTF-8: any other name is not ours to sweep
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        let ours = [".cpb", ".cpb.tmp", ".kv", ".tok", ".ckp", ".ckp.tmp"].iter().any(|suffix| name.ends_with(suffix));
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
        std::iter::once(self.record.as_str()).chain(self.kv.as_deref()).chain([self.tokens.name.as_str()]).chain(checkpoints)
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
    /// Entries this core could not read at its resume (another layout, a smaller window): what each of those minds last
    /// had. Every manifest it publishes carries them as they are, beside her newer entry, so their files are never
    /// swept, and a core that can read one resumes her from it (the M5, 2026-12-12 14:02Z: a build that refused four
    /// minds' 300-800k-token state served them cold, and its next stop deleted that state as unnamed).
    held: Vec<PreservedMind>,
    /// The room each stream's blocks last served, saved with each stop before its manifest (preserve/served_rooms.rs).
    pub rooms: served_rooms::ServedRooms,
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
        Ok(Self { store: Store::at(dir.to_path_buf()), rooms: served_rooms::ServedRooms::at(dir.to_path_buf()), dir, last: Vec::new(), custody: std::collections::HashMap::new(), held: Vec::new() })
    }

    /// The last complete generation, as loaded at start.
    pub(super) fn remember(&mut self, minds: &[PreservedMind]) {
        self.last = minds.to_vec();
        self.rooms.resume(minds);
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

    /// Hold every entry the stream migration could not place, before any entry is resumed or skipped, and return the
    /// rest: an unplaced entry is never bound, and every manifest this core publishes carries it with its files.
    pub(super) fn hold_unplaced(&mut self, minds: Vec<PreservedMind>) -> Vec<PreservedMind> {
        let (unplaced, bindable): (Vec<_>, Vec<_>) = minds.into_iter().partition(|mind| matches!(mind.owner, Owner::Unplaced(_))); // cold: once, at start
        for mind in unplaced {
            if let Owner::Unplaced(why) = mind.owner {
                continuum_base::probe!(class = "persona.engine.entry_unplaced", stream = %mind.persona, tokens = mind.tokens.count, why = %why,
                    "a preserved entry the stream migration could not place is held as it is: nothing binds it");
            }
            self.hold(mind);
        }
        bindable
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
        continuum_persona_llama::LiveFiles::over(instance).map_err(|source| StoreError::Dir { dir: root, source })
    }

    /// This node's directory for what outlives its engine: minds' files and the lane's learned state.
    pub(super) fn dir(&self) -> &Path {
        &self.dir
    }

    pub(super) fn path(&self, file: &str) -> PathBuf {
        self.dir.join(file)
    }

    /// The rooms `manifest`'s streams served, saved before it is published (preserve/served_rooms.rs): a stop that dies
    /// between the two leaves entries no manifest names, and the standing generation's are carried in the same save.
    /// A refusal is the stop's to report and never stops the publish: that generation's blocks are then in no known
    /// room, which moves nothing later.
    pub(super) fn keep_rooms(&mut self, manifest: &[PreservedMind]) -> Result<(), SaveError> {
        let standing: Vec<&PreservedMind> = self.last.iter().chain(&self.held).collect(); // cold: once per stop
        self.rooms.keep(manifest, &standing)
    }

    /// Publish `manifest` (its every block file already written), then remove the block files it no
    /// longer names. A refused save publishes nothing and removes nothing: the last generation stands.
    /// Once the save returns, `manifest` IS the last complete generation, whatever cleanup does after
    /// (Codex on #6159: a failed directory listing after the commit must not leave `last` stale or
    /// report the save as lost). Returns what cleanup could not do, named, never fatal: the next
    /// publish retries it.
    pub(super) fn publish(&mut self, served: &ServedModel, manifest: &[PreservedMind]) -> Result<Vec<(PathBuf, std::io::Error)>, StoreError> {
        let manifest = Positional(manifest.to_vec()); // cold: once per stop, beside the manifest's durable write
        self.store.save(&Singleton, served, &manifest)?;
        self.last = manifest.0;
        let unnamed = match unreferenced(&self.dir, &self.last) {
            Ok(unnamed) => unnamed,
            Err(listing) => return Ok(vec![(self.dir.clone(), listing)]), // cold: a store directory that would not list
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
        PreservedMind { persona: uuid::Uuid::from_u128(n), owner: Owner::Of(uuid::Uuid::from_u128(n)), epoch: 1, basis: String::new(), genes: Vec::new(), generation: 1, record: blocks.to_owned(), kv: None, tokens: Tokens { name: format!("{n}.tok"), count: 1 }, checkpoints: Vec::new(), answered: None }
    }

    // what this catches (Codex on 760d02857a): an unplaced entry sharing its stream id with a placed one that resumes
    // first never being held, so the next manifest drops it and the sweep deletes its files. Two stop/reopen cycles,
    // with the unplaced entry deeper, equal and shallower, listed before and after the placed one.
    #[test]
    fn an_unplaced_entry_and_its_files_outlive_every_stop_whatever_resumes_beside_it() {
        let served = ServedModel { model: "m".into() };
        let stream = uuid::Uuid::from_u128(5);
        for (unplaced_depth, unplaced_first) in [(9, true), (9, false), (3, true), (3, false), (5, true), (5, false)] {
            let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
            let mut preserved = Preserved::at(dir.path().to_path_buf()).expect("test: a store"); // expect: the test's own precondition
            let unplaced = PreservedMind { owner: Owner::Unplaced(Unplaced::NotOnRoster { stream }), record: "u.cpb".into(), tokens: Tokens { name: "u.tok".into(), count: unplaced_depth }, ..mind(5, "u.cpb") };
            let placed = |generation: Generation| PreservedMind { generation: generation.number(), record: generation.record(stream), tokens: Tokens { name: generation.tokens(stream), count: 5 }, ..mind(5, "") };
            let first = Generation::fresh();
            for file in ["u.cpb", "u.tok"].into_iter().map(String::from).chain([first.record(stream), first.tokens(stream)]) {
                std::fs::write(preserved.path(&file), b"bytes").expect("test: write"); // expect: the test's own precondition
            }
            let manifest = if unplaced_first { vec![unplaced.clone(), placed(first)] } else { vec![placed(first), unplaced.clone()] };
            preserved.publish(&served, &manifest).expect("test: publish"); // expect: the test's own precondition
            for _cycle in 0..2 {
                let mut next = Preserved::at(dir.path().to_path_buf()).expect("test: reopen"); // expect: the test's own precondition
                let Loaded::Matched(minds) = next.store.load(&continuum_saved_state::Singleton, &served) else { panic!("test: the manifest loads") }; // panic: the test's own precondition
                let minds = std::sync::Arc::unwrap_or_clone(minds).0;
                next.remember(&minds);
                let bindable = next.hold_unplaced(minds);
                assert!(bindable.iter().all(|mind| matches!(mind.owner, Owner::Of(_))), "nothing unplaced is offered to bind");
                // the placed stream resumes and is written again by this life's stop
                let generation = Generation::fresh();
                for file in [generation.record(stream), generation.tokens(stream)] {
                    std::fs::write(next.path(&file), b"bytes").expect("test: write"); // expect: the test's own precondition
                }
                let manifest = next_manifest(next.last(), next.held(), &[placed(generation)]);
                assert!(manifest.contains(&unplaced), "the unplaced entry is in every manifest (depth {unplaced_depth}, first {unplaced_first})");
                next.publish(&served, &manifest).expect("test: publish"); // expect: the test's own precondition
                assert!(next.path("u.cpb").exists() && next.path("u.tok").exists(), "its files are never swept (depth {unplaced_depth}, first {unplaced_first})");
            }
        }
    }

    // what this catches (Codex on #6472): a stop whose publish and cleanup both succeed losing the room its blocks
    // served, the room of one generation read for another after the reopen, or cleanup sweeping the record.
    #[test]
    fn a_published_stop_reads_back_each_streams_room_for_its_own_generation() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let served = ServedModel { model: "m".into() };
        let (her, a, b) = (uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(0xa), uuid::Uuid::from_u128(0xb));
        let mut preserved = Preserved::at(dir.path().to_path_buf()).expect("test: a store"); // expect: the test's own precondition
        let entry = |generation: Generation| PreservedMind { generation: generation.number(), ..mind(1, &generation.record(her)) };
        let first = Generation::fresh();
        std::fs::write(preserved.path(&first.record(her)), b"one").expect("test: write"); // expect: the test's own precondition
        preserved.rooms.served(her, a);
        preserved.keep_rooms(&[entry(first)]).expect("test: the rooms save"); // expect: the test's own precondition
        let unremoved = preserved.publish(&served, &[entry(first)]).expect("test: publish"); // expect: the test's own precondition
        assert!(unremoved.is_empty(), "cleanup ran: {unremoved:?}");

        // the next life resumes generation one in room A, works in room B, and its stop publishes and cleans up
        let mut next = Preserved::at(dir.path().to_path_buf()).expect("test: reopen"); // expect: the test's own precondition
        next.remember(&[entry(first)]);
        assert_eq!(next.rooms.room(her), Some(a), "her resumed blocks are in the room they were published with");
        let second = Generation::fresh();
        std::fs::write(next.path(&second.record(her)), b"two").expect("test: write"); // expect: the test's own precondition
        next.rooms.served(her, b);
        next.keep_rooms(&[entry(second)]).expect("test: the rooms save"); // expect: the test's own precondition
        let unremoved = next.publish(&served, &[entry(second)]).expect("test: publish"); // expect: the test's own precondition
        assert!(unremoved.is_empty(), "cleanup ran: {unremoved:?}");
        assert!(!next.path(&first.record(her)).exists(), "the first generation's blocks were swept");

        let mut last = Preserved::at(dir.path().to_path_buf()).expect("test: reopen"); // expect: the test's own precondition
        let loaded = last.store.load(&Singleton, &served);
        assert!(matches!(loaded, Loaded::Matched(_)), "the manifest loads: {}", loaded.describe());
        let Loaded::Matched(loaded) = loaded else { return };
        last.remember(&loaded.0);
        assert_eq!((loaded.0[0].generation, last.rooms.room(her)), (second.number(), Some(b)), "the published generation, joined to its own room");
        // the swept generation's entry is still carried until the next stop (it stood while this one was written): it
        // pairs only with its own generation, which no manifest names, and never with the published one
        last.remember(&[entry(first)]);
        assert_eq!(last.rooms.room(her), Some(a), "an entry answers only for its own generation");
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
        let kept = preserved.publish(&ServedModel { model: "m".into() }, &manifest).expect("test: publish"); // expect: the test's own precondition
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
        let original = vec![PreservedMind { persona: her, owner: Owner::Of(her), epoch: 1, basis: "served:1".into(), genes, generation: 1, record: file.clone(), kv: None, tokens: Tokens { name: format!("{her}.tok"), count: 3 }, checkpoints: Vec::new(), answered: None }];
        saved_at.publish(&served, &original).expect("test: publish"); // expect: the test's own precondition

        // the smaller boot: her manifest loads, her read is refused, so she never enters the warm
        // table; the stop before her next turn writes nobody
        let mut refused_at = Preserved::at(dir.path().to_path_buf()).expect("test: reopen"); // expect: the test's own precondition
        let loaded = refused_at.store.load(&Singleton, &served);
        assert!(matches!(loaded, Loaded::Matched(_)), "her manifest loads: {}", loaded.describe());
        let Loaded::Matched(loaded) = loaded else { return };
        refused_at.remember(&loaded.0);
        let manifest = next_manifest(refused_at.last(), refused_at.held(), &[]);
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
        let a = PreservedMind { kv: Some("a.g2.kv".into()), tokens: Tokens { name: "a.g2.tok".into(), count: 1 }, checkpoints: vec![PreservedCheckpoint { file: "a.g2.ckp".into(), end: 1, slot: CheckpointSlot::View }], ..mind(1, "a.g2.cpb") };
        let kept = preserved.publish(&ServedModel { model: "m".into() }, &[a, mind(2, "b.g1.cpb")]).expect("test: publish"); // expect: the test's own precondition
        assert!(kept.is_empty(), "{kept:?}");
        let mut left: Vec<String> = std::fs::read_dir(dir.path()).expect("test: list").filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| files.contains(&n.as_str())).collect(); // expect: the test's own precondition
        left.sort();
        assert_eq!(left, ["a.custody", "a.g2.ckp", "a.g2.cpb", "a.g2.kv", "a.g2.tok", "b.g1.cpb"].map(str::to_owned));
    }
}
