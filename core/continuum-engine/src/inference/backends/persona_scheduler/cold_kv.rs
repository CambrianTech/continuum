//! Cold stream KV retirement (card c80f527e, flash defect (1)): the top-level per-stream `.kv` attention files a
//! stop's handover leaves in the `persona-blocks` store directory. On the M5 they had grown to ~150 GB beside
//! the live generation while nothing retired them — each stop writes its own generation and names it, an entry
//! this core holds stays named forever, and a publish sweep only reclaims what no manifest names. This is relief's
//! holder for those files: it lists what stands, declares to relief what keeping each one is worth from the file's
//! own facts (`continuum_blocks::life`), and removes one named entry at release — but the removal itself belongs to
//! the store owner (Codex on fc2f6dd8): `release` re-reads nothing here, it hands the key to the world, and
//! [`PersonaBlocks`] reloads the published manifest fresh from disk under the store's gate — the same gate
//! `Preserved::publish` holds across its commit — verifies every fact this holder declared at that moment, and only
//! then unlinks. No snapshot survives to the removal: an adoption committed after relief ranked a file can never be
//! the file relief removes.
//!
//! The declaration mapping (card ledger, confirmed 2026-12-31; the generation rule is Codex's on fc2f6dd8):
//! - a superseded `.kv` — the published manifest carries an entry of hers at a strictly NEWER stop generation =>
//!   [`Remake::Record`] + [`NextRead::Unknown`]: worth 0.0, ranked first out under any pressure — data nothing needs.
//!   A different name, or an older or unrelated generation of hers, is not proof of replacement: only a committed
//!   newer generation supersedes her attention rows;
//! - anything else (her current named state, files of personas the manifest does not carry at all, lookalikes this
//!   store's naming did not produce) => [`Remake::Only`]: `cost()` is `None`, so `disk_relief::rank`'s filter drops
//!   the entry from the ranking entirely — relief can never ask for an unproven one;
//! - [`Pinned::Writing`] while any mind's stream writer or custody lock is active on that generation, else `None`.
//!
//! Tier rules (card body, authorized 09:2xZ): this holder lists top-level `.kv` files only — never anything under
//! `live/` (Tier C, never now) and never checkpoint material (`.ckp`/`.kept`, Tier B, held pending the durable-stop
//! pricing of card 42104320). A name this store's naming did not produce is not ours to sweep — the same rule the
//! publish sweep keeps in `preserve::unreferenced`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use continuum_blocks::life::{NextRead, Remake};
use continuum_machine::disk_relief::{Holder, Kept, Pinned, Stored};
use uuid::Uuid;

/// One published manifest entry as relief reads it: who she is, the stop generation her files carry, and her KV file's
/// name when the manifest carries one.
pub type Published = (Uuid, u64, Option<String>);

/// What the store's cold-KV holder cannot answer alone: which minds the published manifest carries at what
/// generation, who is resident this moment, whose stream writer or custody lock is active — and, for removals, the
/// store owner itself. Injected so boot wires the real registries ([`PersonaBlocks`] does: fresh manifest reads from
/// disk under the store's gate, residency from the node registry) while a unit test drives an invented world; relief
/// only ever sees the [`Holder`] surface.
pub trait ColdKVWorld: Send + Sync {
    /// The published manifest as it stands now — the owner's own entries, never the held ones (a held entry is not
    /// evidence a replacement committed). Fresh at every call: nothing here caches across calls.
    fn published(&self) -> Vec<Published>;
    /// Personas this core hosts now: restored and running. Tier A retires only minds no longer resident here.
    fn residents(&self) -> Vec<Uuid>;
    /// `(persona, generation)` pairs with an active stream writer or custody lock on them.
    fn writers(&self) -> Vec<(Uuid, u64)>;
    /// The store owner removes one entry under its own custody: fresh manifest evidence loaded at the moment of
    /// removal, every fact re-verified there, and the unlink inside that same hold — never a check here followed by
    /// an unlink there (Codex on fc2f6dd8). Returns only bytes confirmed gone, or why the entry stays.
    fn retire_under_custody(&self, key: &str) -> Result<u64, Kept>;
}

/// One of this store's own file names as `(persona, the stop generation it carries)`, or `None` for any name that is
/// not ours: the round trip through [`Uuid`]'s display form and the 16-hex-digit generation is what makes a lookalike
/// someone else's to keep. Cold: enumeration happens once per relief pass, never in service.
fn parse(name: &str) -> Option<(Uuid, u64)> {
    let mut parts = name.split('.');
    let (persona, generation, kind) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || kind != "kv" {
        return None;
    }
    let persona = Uuid::parse_str(persona).ok()?;
    let generation = u64::from_str_radix(generation, 16).ok()?;
    (name == format!("{persona}.{generation:016x}.kv")).then_some((persona, generation))
}

/// What the manifest and the resident registry say of one listed file.
enum Standing {
    /// The published manifest carries a newer stop generation of hers: her attention rows here are replaced by
    /// committed evidence and nothing needs them — the only standing relief may rank out.
    Superseded,
    /// The manifest names this very file as her current KV state: her last complete state, not superseded.
    Named,
    /// She hosts here now: Tier A retires only minds no longer resident, whatever her old files otherwise look like.
    Resident,
    /// Nothing proves replacement — the manifest carries no entry of hers at a newer generation, or none of hers at
    /// all. Relief never ranks these (their `Remake::Only` has no cost).
    Unproven,
}

/// The fresh facts one file is judged against: the published manifest and the resident registry, read together at
/// one moment (the owner-side hold in [`PersonaBlocks::retire_under_custody`] is what makes "together" true).
struct Evidence<'a> {
    published: &'a [Published],
    residents: &'a [Uuid],
}

/// The facts of one file against fresh evidence. Named first (an adoption outranks everything), then residency
/// (Tier A), then the generation comparison — strictly newer, never merely different (Codex on fc2f6dd8: a random or
/// older generation of hers does not prove this file was replaced).
fn standing(evidence: &Evidence<'_>, persona: Uuid, generation: u64, name: &str) -> Standing {
    if evidence.published.iter().any(|(p, _, kv)| *p == persona && kv.as_deref() == Some(name)) {
        return Standing::Named;
    }
    if evidence.residents.contains(&persona) {
        return Standing::Resident;
    }
    if evidence.published.iter().any(|(p, g, _)| *p == persona && *g > generation) {
        return Standing::Superseded;
    }
    Standing::Unproven
}

/// Relief's holder for the cold stream KV of one `persona-blocks` store directory. It decides nothing about when or
/// how much goes — relief ranks every entry on a pressured volume against every other holder's — it only says what
/// each file is, from facts this holder can show, and routes removal to the store owner under custody (Codex,
/// 2026-12-11: another reader, a write or an adoption can change them after `stored`; Codex on fc2f6dd8: the re-check
/// and the unlink must be one hold by the owner, never two snapshots joined here).
pub struct ColdKVRetirement {
    dir: PathBuf,
    world: Arc<dyn ColdKVWorld>,
}

impl ColdKVRetirement {
    /// The holder for the store directory at `dir`, reading its facts from `world`.
    pub fn new(dir: &Path, world: Arc<dyn ColdKVWorld>) -> Self {
        Self { dir: dir.to_path_buf(), world }
    }
}

impl Holder for ColdKVRetirement {
    fn name(&self) -> &str {
        "cold-stream-kv"
    }

    /// Everything the store directory holds at its top level that is ours and a `.kv`: one entry per file, declared
    /// from the manifest as it stands when relief asks. A directory that will not list has nothing to retire; the
    /// next pass lists again. Per-entry listing errors are skipped for the same reason — an enumeration never waits.
    fn stored(&self) -> Vec<Stored> {
        let Ok(listing) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        let published = self.world.published();
        let residents = self.world.residents();
        let writers = self.world.writers();
        let evidence = Evidence { published: &published, residents: &residents };
        let mut out = Vec::new();
        for entry in listing.flatten() {
            // top level only: `live/` and everything under it is Tier C (never now), so a directory named like ours
            // is not walked, and a name that is not UTF-8 or not ours to sweep is skipped whole
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else { continue };
            if !name.ends_with(".kv") || !entry.path().is_file() {
                continue;
            }
            let Some((persona, generation)) = parse(name) else { continue };
            // a file that will not stat is listed at the next pass, never at a guessed size: an undercount must not
            // rank a file into removal it was not declared for (Codex on fc2f6dd8: no default for unknown)
            let Ok(meta) = entry.metadata() else { continue };
            let remake = if matches!(standing(&evidence, persona, generation, name), Standing::Superseded) { Remake::Record } else { Remake::Only };
            let pinned = writers.iter().any(|(p, g)| *p == persona && *g == generation).then_some(Pinned::Writing);
            out.push(Stored { key: name.to_owned(), path: entry.path(), bytes: meta.len(), remake, next: NextRead::Unknown, pinned }); // cold: relief's receipt for one entry on a pressured volume — the listing runs once per pass, never in service
        }
        out
    }

    /// Remove one entry `stored` listed. Identity is checked here — a name this store's naming did not produce never
    /// reaches the owner — and everything else happens under the owner's custody: fresh manifest evidence at the
    /// moment of removal, every fact re-verified there, the unlink inside that same hold (Codex on fc2f6dd8). Only
    /// bytes confirmed gone come back. The bytes are APFS's logical length; marginal physical bytes on clones are
    /// this card's design obligation, never guessed here.
    fn release(&self, key: &str) -> Result<u64, Kept> {
        if parse(key).is_none() {
            return Err(Kept::Changed);
        }
        self.world.retire_under_custody(key)
    }
}

/// The production world: the `persona-blocks` store directory itself. Its manifest is read fresh from disk at every
/// call — what the owner committed, never a snapshot taken earlier — and its removal holds
/// [`store_gate`](super::preserve::store_gate), the same gate `Preserved::publish` holds across save-and-sweep, so an
/// adoption cannot land between this world's evidence and its unlink. Residency is the node registry's latest
/// hosting; a store that will not load proves nothing and ranks nothing out (fail closed).
pub struct PersonaBlocks {
    dir: PathBuf,
    model: String,
}

impl PersonaBlocks {
    /// The world for the store at `dir`, valid against the model `model` — the manifest's own contract field.
    pub fn at(dir: &Path, model: &str) -> Self {
        Self { dir: dir.to_path_buf(), model: model.to_owned() } // cold: once per engine start, beside relief's registration
    }

    /// The published manifest as the store holds it now. A load that is not `Matched` — absent, diverged, stale,
    /// corrupt — proves nothing: no entry, so every file on disk stays unrankable until a commit loads again.
    fn load_published(&self) -> Vec<Published> {
        let store = continuum_saved_state::Store::<super::preserve::PreservedMinds>::at(self.dir.clone()); // cold: relief's pressured-volume pass reads the owner's committed manifest fresh — that freshness is the point, and it runs off service
        let contract = super::preserve::ServedModel { model: self.model.clone() }; // cold: the same pass; her model names the manifest this build may trust
        let loaded = store.load(&continuum_saved_state::Singleton, &contract);
        let mut published = Vec::new();
        if let continuum_saved_state::Loaded::Matched(minds) = loaded {
            for mind in minds.0.iter() {
                published.push((mind.persona, mind.generation, mind.kv.clone())); // cold: one KV file name per resident entry, once per relief pass
            }
        }
        published
    }
}

impl ColdKVWorld for PersonaBlocks {
    fn published(&self) -> Vec<Published> {
        self.load_published()
    }

    /// Who this node hosts now, as minds' own registrations stand — the same registry relief's horizon reads.
    fn residents(&self) -> Vec<Uuid> {
        crate::inference::resident_need::Residents::node().hosted()
    }

    /// Every hosted mind's current published generation: her live stream is under an active hand while she hosts, so
    /// that generation is pinned out of the ranking. Her older generations need no pin here — residency keeps them at
    /// removal, and only a committed newer generation makes them rankable at all.
    fn writers(&self) -> Vec<(Uuid, u64)> {
        let published = self.load_published();
        let mut pinned = Vec::new();
        for persona in crate::inference::resident_need::Residents::node().hosted() {
            if let Some((_, generation, _)) = published.iter().find(|(p, _, _)| *p == persona) {
                pinned.push((persona, *generation));
            }
        }
        pinned
    }

    /// The owner-side removal: the gate first, then fresh evidence, then the unlink inside that same hold. A metadata
    /// failure other than `NotFound` is a refusal, never a quiet zero (Codex on fc2f6dd8): only an absent file frees
    /// nothing by being gone; an unreadable one stays until it can be read or removed.
    fn retire_under_custody(&self, key: &str) -> Result<u64, Kept> {
        let Some((persona, generation)) = parse(key) else { return Err(Kept::Changed) };
        let gate = super::preserve::store_gate(&self.dir);
        let _held = gate.lock();
        if self.writers().iter().any(|(p, g)| *p == persona && *g == generation) {
            return Err(Kept::Pinned(Pinned::Writing));
        }
        let published = self.load_published();
        let residents = self.residents();
        let standing = standing(&Evidence { published: &published, residents: &residents }, persona, generation, key);
        if !matches!(standing, Standing::Superseded) {
            // an adoption (Named), evidence withdrawn or never there (Unproven), or her return (Resident): the entry
            // is no longer what relief ranked — Changed, and relief re-ranks from this holder's next list
            return Err(Kept::Changed);
        }
        let path = self.dir.join(key);
        let bytes = match std::fs::metadata(&path) {
            Ok(meta) => meta.len(),
            Err(refused) if refused.kind() == std::io::ErrorKind::NotFound => return Err(Kept::Gone),
            Err(refused) => return Err(Kept::Refused(refused.kind())),
        };
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(bytes),
            Err(refused) => Err(Kept::Refused(refused.kind())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use continuum_blocks::life::{worth_of, Worth};
    use parking_lot::Mutex;

    /// A world a test drives by hand: the published manifest, the residents and the active writers behind locks, so a
    /// fact can move between `stored` and removal exactly as it does on a live store — deterministically, no threads.
    struct TestWorld {
        dir: PathBuf,
        published: Mutex<Vec<Published>>,
        residents: Mutex<Vec<Uuid>>,
        writers: Mutex<Vec<(Uuid, u64)>>,
    }

    impl ColdKVWorld for TestWorld {
        fn published(&self) -> Vec<Published> {
            self.published.lock().clone() // cold: the test world's own facts, behind its lock
        }

        fn residents(&self) -> Vec<Uuid> {
            self.residents.lock().clone() // cold: as above
        }

        fn writers(&self) -> Vec<(Uuid, u64)> {
            self.writers.lock().clone() // cold: as above
        }

        /// The owner-side removal the production world performs under its gate: fresh facts read now, the verdict,
        /// then unlink — one hold here as there, so a fact moved between `stored` and this call is what decides.
        fn retire_under_custody(&self, key: &str) -> Result<u64, Kept> {
            let Some((persona, generation)) = parse(key) else { return Err(Kept::Changed) };
            if self.writers.lock().iter().any(|(p, g)| *p == persona && *g == generation) {
                return Err(Kept::Pinned(Pinned::Writing));
            }
            let published = self.published();
            let residents = self.residents();
            let standing = standing(&Evidence { published: &published, residents: &residents }, persona, generation, key);
            if !matches!(standing, Standing::Superseded) {
                return Err(Kept::Changed);
            }
            let path = self.dir.join(key);
            let bytes = match std::fs::metadata(&path) {
                Ok(meta) => meta.len(),
                Err(refused) if refused.kind() == std::io::ErrorKind::NotFound => return Err(Kept::Gone),
                Err(refused) => return Err(Kept::Refused(refused.kind())),
            };
            match std::fs::remove_file(&path) {
                Ok(()) => Ok(bytes),
                Err(refused) => Err(Kept::Refused(refused.kind())),
            }
        }
    }

    fn persona(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn gen(n: u64) -> String {
        format!("{n:016x}")
    }

    /// A fresh store directory under the temp dir, removed by the caller's cleanup.
    fn temp_store(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cold-kv-{tag}-{}", uuid::Uuid::new_v4()));
        assert!(std::fs::create_dir_all(&dir).is_ok(), "the test store creates");
        dir
    }

    fn touch(path: &Path, bytes: usize) {
        let wrote = std::fs::write(path, vec![0u8; bytes]);
        assert!(wrote.is_ok(), "the test file writes at {}", path.display());
    }

    // what this catches (card c80f527e): a superseded generation of a mind who has moved on ranks first out — its
    // replacement is committed and manifest-referenced at a newer stop, so the file is a record worth 0.0 — and
    // release frees exactly it: her current state and an unprovable stranger's file both stand. A name this store did
    // not produce (notes.kv) or a directory shaped like ours (live/) is never listed at all.
    #[test]
    fn a_superseded_generation_ranks_first_out_and_release_frees_exactly_it() {
        let dir = temp_store("superseded");
        let (a, _stranger) = (persona(1), persona(2));
        let current = format!("{a}.{}.kv", gen(0x22));
        let old = format!("{a}.{}.kv", gen(0x11));
        let not_ours = "notes.kv";
        touch(&dir.join(&current), 300);
        touch(&dir.join(&old), 500);
        touch(&dir.join(not_ours), 700);
        assert!(std::fs::create_dir_all(dir.join("live")).is_ok());
        let named_current = Some(current.clone()); // a binding, not an argument: the manifest entry owns its own name string
        let published = vec![(a, 0x22u64, named_current)];
        let world = Arc::new(TestWorld { dir: dir.clone(), published: Mutex::new(published), residents: Mutex::new(Vec::new()), writers: Mutex::new(Vec::new()) });
        let holder = ColdKVRetirement::new(&dir, world);

        let stored = holder.stored();
        let keys: Vec<&str> = stored.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys.len(), 2, "only the two files of ours are listed: {keys:?}");
        let current_entry = stored.iter().find(|s| s.key == current);
        let old_entry = stored.iter().find(|s| s.key == old);
        assert_eq!(current_entry.map(|s| s.remake), Some(Remake::Only), "her manifest-named state is never ranked out");
        assert_eq!((old_entry.map(|s| s.remake), old_entry.map(|s| s.next), old_entry.map(|s| &s.pinned)), (Some(Remake::Record), Some(NextRead::Unknown), Some(&None)), "a superseded generation is a record, read by nobody, unpinned");
        // the seam into rank.rs: Record costs nothing and Unknown is no expected read, so this entry sits at Worth 0.0 —
        // ahead of every costed entry under any pressure (the ordering itself is disk_relief::rank's tested contract)
        assert_eq!(worth_of(Remake::Record.cost().unwrap_or(Duration::MAX), old_entry.map(|s| usize::try_from(s.bytes).unwrap_or(0)).unwrap_or(0), NextRead::Unknown, 1_000), Worth(0.0));

        assert_eq!(holder.release(&old), Ok(500), "release frees exactly the bytes confirmed gone");
        assert!(!dir.join(&old).exists(), "the superseded file is gone");
        assert!(dir.join(&current).is_file() && dir.join(not_ours).is_file(), "her current state and the stranger's file stand");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // what this catches (Codex on fc2f6dd8, the random-generation fallacy): a manifest entry of hers at an OLDER stop
    // proves nothing about a newer file on disk — supersession is a strictly newer committed generation, never a
    // difference of names. The old rule ranked this file out as "superseded" by evidence that actually predates it;
    // now it declares Unproven (never ranked) and release refuses it Changed.
    #[test]
    fn an_older_generation_of_hers_does_not_prove_replacement() {
        let dir = temp_store("generation");
        let a = persona(4);
        let on_disk = format!("{a}.{}.kv", gen(0x55));
        touch(&dir.join(&on_disk), 200);
        // her only published entry is at an older stop than the file on disk: nothing committed replaces this one
        let published = vec![(a, 0x11u64, None)];
        let world = Arc::new(TestWorld { dir: dir.clone(), published: Mutex::new(published), residents: Mutex::new(Vec::new()), writers: Mutex::new(Vec::new()) });
        let holder = ColdKVRetirement::new(&dir, world);

        let stored = holder.stored();
        let entry = stored.iter().find(|s| s.key == on_disk);
        assert_eq!(entry.map(|s| s.remake), Some(Remake::Only), "an older manifest generation proves nothing: the file is unproven, not a record");
        assert!(Remake::Only.cost().is_none(), "and Only never ranks");

        assert_eq!(holder.release(&on_disk), Err(Kept::Changed), "release refuses what ranking never declared");
        assert!(dir.join(&on_disk).is_file(), "the file stands");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // what this catches: a mind whose stream writer or custody lock is active on the generation keeps its file out of
    // the ranking (a Writing pin), even when it is otherwise superseded — and release, asked while the writer still
    // holds, refuses with the pin rather than removing bytes under an active hand.
    #[test]
    fn an_active_writer_pins_its_generation_out_of_the_ranking() {
        let dir = temp_store("writing");
        let a = persona(3);
        let (current, old) = (format!("{a}.{}.kv", gen(0x44)), format!("{a}.{}.kv", gen(0x33)));
        touch(&dir.join(&current), 100);
        touch(&dir.join(&old), 200);
        let named_current = Some(current.clone()); // a binding, not an argument
        let published = vec![(a, 0x44u64, named_current)];
        let writers = vec![(a, 0x33u64)];
        let world = Arc::new(TestWorld { dir: dir.clone(), published: Mutex::new(published), residents: Mutex::new(Vec::new()), writers: Mutex::new(writers) });
        let holder = ColdKVRetirement::new(&dir, world);

        let stored = holder.stored();
        let old_entry = stored.iter().find(|s| s.key == old);
        assert_eq!(old_entry.map(|s| &s.pinned), Some(&Some(Pinned::Writing)), "the writer's generation is pinned");
        assert_eq!(old_entry.map(|s| s.remake), Some(Remake::Record), "and still declared for what it is under the pin");

        assert_eq!(holder.release(&old), Err(Kept::Pinned(Pinned::Writing)), "release re-checks the writer and keeps it");
        assert!(dir.join(&old).is_file(), "the pinned file stands");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // what this catches (Codex on fc2f6dd8, deterministically): a fact that moves between stored and removal. The
    // manifest adopted this generation back — it names the file again — so at release the entry is no longer what was
    // listed: Kept::Changed, relief re-ranks from the holder's next list, and the bytes stand. The adoption lands in
    // the world before the removal call, exactly as a live publish between two relief passes does; the owner-side
    // read inside retire_under_custody is what sees it.
    #[test]
    fn an_adoption_between_stored_and_release_keeps_the_entry_changed() {
        let dir = temp_store("adoption");
        let a = persona(5);
        let (current, old) = (format!("{a}.{}.kv", gen(0x66)), format!("{a}.{}.kv", gen(0x55)));
        touch(&dir.join(&current), 100);
        touch(&dir.join(&old), 200);
        let named_current = Some(current.clone()); // a binding, not an argument
        let published = vec![(a, 0x66u64, named_current)];
        let world = Arc::new(TestWorld { dir: dir.clone(), published: Mutex::new(published), residents: Mutex::new(Vec::new()), writers: Mutex::new(Vec::new()) });
        let holder = ColdKVRetirement::new(&dir, Arc::clone(&world) as Arc<dyn ColdKVWorld>);

        assert!(holder.stored().iter().any(|s| s.key == old && s.remake == Remake::Record), "superseded while relief ranked it");
        // the adoption lands: a held entry re-published, or her state rolled back to this generation
        let adopted = Some(old.clone()); // a binding, not an argument
        world.published.lock().push((a, 0x55u64, adopted));

        assert_eq!(holder.release(&old), Err(Kept::Changed), "the manifest now names it: not a superseded record anymore");
        assert!(dir.join(&old).is_file() && dir.join(&current).is_file(), "nothing was removed under the adoption");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // what this catches (release's remake re-check): a fact that moves between stored and release another way — the
    // published manifest carries no generation of hers anymore (her entry withdrawn, or rolled back to where she is
    // not named), so the very evidence `stored` declared this file a record has gone. At release it is an unproven
    // stranger again: Kept::Changed, and relief sees it only on the next list — where it declares Remake::Only and
    // never ranks.
    #[test]
    fn a_manifest_that_drops_her_between_stored_and_release_keeps_the_entry_changed() {
        let dir = temp_store("dropped");
        let a = persona(11);
        let (current, old) = (format!("{a}.{}.kv", gen(0xbb)), format!("{a}.{}.kv", gen(0xaa)));
        touch(&dir.join(&current), 100);
        touch(&dir.join(&old), 200);
        let named_current = Some(current.clone()); // a binding, not an argument
        let published = vec![(a, 0xbbu64, named_current)];
        let world = Arc::new(TestWorld { dir: dir.clone(), published: Mutex::new(published), residents: Mutex::new(Vec::new()), writers: Mutex::new(Vec::new()) });
        let holder = ColdKVRetirement::new(&dir, Arc::clone(&world) as Arc<dyn ColdKVWorld>);

        assert!(holder.stored().iter().any(|s| s.key == old && s.remake == Remake::Record), "superseded while relief ranked it");
        // her manifest entry vanishes: the replacement evidence that made `old` a record is gone with it
        world.published.lock().clear();

        assert_eq!(holder.release(&old), Err(Kept::Changed), "without her in the manifest, nothing proves this file was replaced");
        assert!(dir.join(&old).is_file(), "the unproven stranger stands until a fresh list re-declares it");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // what this catches: the safe default. An entry whose provenance cannot be shown — no manifest evidence a
    // replacement covers it at a newer generation — declares Remake::Only, which has no cost, so disk_relief::rank's
    // filter never ranks it: relief cannot ask for an unprovable file. And Tier A retires only minds no longer
    // resident: a persona who came back while relief walked is kept Changed at release even though her old generation
    // still looks superseded — residency outranks the generation comparison.
    #[test]
    fn entries_without_provable_replacement_never_rank_and_a_returned_resident_is_kept() {
        let dir = temp_store("unproven");
        let (a, stranger) = (persona(7), persona(8));
        let current = format!("{a}.{}.kv", gen(0x88));
        let old = format!("{a}.{}.kv", gen(0x77));
        let unprovable = format!("{stranger}.{}.kv", gen(0x99));
        touch(&dir.join(&current), 100);
        touch(&dir.join(&old), 200);
        touch(&dir.join(&unprovable), 300);
        let named_current = Some(current.clone()); // a binding, not an argument
        let published = vec![(a, 0x88u64, named_current)];
        let world = Arc::new(TestWorld { dir: dir.clone(), published: Mutex::new(published), residents: Mutex::new(Vec::new()), writers: Mutex::new(Vec::new()) });
        let holder = ColdKVRetirement::new(&dir, Arc::clone(&world) as Arc<dyn ColdKVWorld>);

        let stored = holder.stored();
        let unproven_entry = stored.iter().find(|s| s.key == unprovable);
        assert_eq!(unproven_entry.map(|s| s.remake), Some(Remake::Only), "a stranger's file has no manifest evidence");
        assert!(Remake::Only.cost().is_none(), "and Only costs nothing to rank: filter_map drops it from droppable()");

        // she comes back while relief walks
        world.residents.lock().push(a);
        assert_eq!(holder.release(&old), Err(Kept::Changed), "Tier A retires only minds no longer resident here");
        assert!(dir.join(&old).is_file(), "the returned mind's old generation stands");

        let _ = std::fs::remove_dir_all(&dir);
    }
}