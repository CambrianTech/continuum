//! Cold stream KV retirement (card c80f527e, flash defect (1)): the top-level per-stream `.kv` attention files a
//! stop's handover leaves in the `persona-blocks` store directory. On the M5 they had grown to ~150 GB beside
//! the live generation while nothing retired them — each stop writes its own generation and names it, an entry
//! this core holds stays named forever, and a publish sweep only reclaims what no manifest names. This is relief's
//! holder for those files: it lists what stands, declares to relief what keeping each one is worth from the file's
//! own facts (`continuum_blocks::life`), and removes one named entry at release only while the facts still hold.
//!
//! The declaration mapping (card ledger, confirmed 2026-12-31):
//! - a superseded `.kv` whose replacement generation is committed and manifest-referenced => [`Remake::Record`] +
//!   [`NextRead::Unknown`]: worth 0.0, ranked first out under any pressure — data nothing needs;
//! - an entry whose provenance cannot be shown (no manifest evidence a replacement covers it) => [`Remake::Only`]:
//!   `cost()` is `None`, so `disk_relief::rank`'s filter drops the entry from the ranking entirely — relief can
//!   never ask for an unproven one, and the safe default falls out of the worth computation itself;
//! - a file the manifest names now is likewise [`Remake::Only`]: her last complete state, with no committed proof
//!   yet that anything replaces it. The card's replay-verification obligation (a retired stream's attention rows
//!   regenerable from preserved inputs) is what would one day let these be costed; until then they stay unrankable;
//! - [`Pinned::Writing`] while any mind's stream writer or custody lock is active on that generation, else `None`.
//!   A Writing pin keeps the entry out of `droppable()` until a release-time re-check.
//!
//! Tier rules (card body, authorized 09:2xZ): this holder lists top-level `.kv` files only — never anything under
//! `live/` (Tier C, never now) and never checkpoint material (`.ckp`/`.kept`, Tier B, held pending the durable-stop
//! pricing of card 42104320). A name this store's naming did not produce is not ours to sweep — the same rule the
//! publish sweep keeps in `preserve::unreferenced`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use continuum_blocks::life::{NextRead, Remake};
use continuum_machine::disk_relief::{Holder, Kept, Pinned, Stored};
use uuid::Uuid;

/// What the store's cold-KV holder cannot answer alone: which minds the published manifest carries and what KV file
/// names each of hers now, who is resident this moment, and whose stream writer or custody lock is active. Injected
/// so boot wires the real registries (the driver's residents, `preserve`'s custody locks) while a unit test drives
/// an invented world; relief only ever sees the [`Holder`] surface.
pub trait ColdKVWorld: Send + Sync {
    /// The last complete published generation as `(persona, her KV file name when she has one)` — the manifest's
    /// own entries, never the held ones (a held entry is not evidence a replacement committed).
    fn manifest(&self) -> Vec<(Uuid, Option<String>)>;
    /// Personas this core hosts now: restored and running. Tier A retires only minds no longer resident here.
    fn residents(&self) -> Vec<Uuid>;
    /// `(persona, generation)` pairs with an active stream writer or custody lock on them.
    fn writers(&self) -> Vec<(Uuid, u64)>;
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

/// Relief's holder for the cold stream KV of one `persona-blocks` store directory. It decides nothing about when or
/// how much goes — relief ranks every entry on a pressured volume against every other holder's — it only says what
/// each file is, from facts this holder can show, and re-says them at release (Codex, 2026-12-11: another reader, a
/// write or an adoption can change them after `stored`).
pub struct ColdKVRetirement {
    dir: PathBuf,
    world: Arc<dyn ColdKVWorld>,
}

impl ColdKVRetirement {
    /// The holder for the store directory at `dir`, reading its facts from `world`.
    pub fn new(dir: PathBuf, world: Arc<dyn ColdKVWorld>) -> Self {
        Self { dir, world }
    }
}

impl Holder for ColdKVRetirement {
    fn name(&self) -> &str {
        "cold-stream-kv"
    }

    /// Everything the store directory holds at its top level that is ours and a `.kv`: one entry per file, declared
    /// from the manifest this holder's world says stands. A directory that will not list has nothing to retire; the
    /// next pass lists again. Per-entry listing errors are skipped for the same reason — an enumeration never waits.
    fn stored(&self) -> Vec<Stored> {
        let Ok(listing) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        let manifest = self.world.manifest();
        let writers: HashSet<(Uuid, u64)> = self.world.writers().into_iter().collect();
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
            // a file that will not stat lists as 0 bytes: worth_of gives zero bytes Worth(0.0), and release re-measures —
            // an undercount never ranks a file into removal it was not declared for
            let bytes = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
            let named = manifest.iter().any(|(p, kv)| *p == persona && kv.as_deref() == Some(name));
            // superseded: the published manifest carries a newer generation of hers (its own KV file or none — her rows
            // moved into her record), so this file's attention state is replaced by committed evidence and nothing needs it
            let superseded = !named && manifest.iter().any(|(p, _)| *p == persona);
            let remake = if superseded { Remake::Record } else { Remake::Only };
            out.push(Stored { key: name.to_owned(), path: entry.path(), bytes, remake, next: NextRead::Unknown, pinned: writers.contains(&(persona, generation)).then_some(Pinned::Writing) });
        }
        out
    }

    /// Remove one entry `stored` listed and say how many bytes left the drive — only what is confirmed gone. Every fact
    /// this holder declared from is re-checked here at the release, since an adoption, a return or a writer can move
    /// between `stored` and now (holder.rs: "its pin, identity and remake are checked again"): a name this holder did
    /// not list is not ours to remove ([`Kept::Changed`]), a file already gone frees nothing ([`Kept::Gone`]), an active
    /// writer keeps it pinned, the manifest naming it again — or her coming back as a resident, which Tier A forbids
    /// retiring against — leaves it for relief to rank from the next list, and the manifest carrying no generation of
    /// hers anymore takes the entry back to an unproven stranger: `stored` declared it a record because a newer
    /// committed generation replaced it, and without that replacement the remake is no longer what was listed. The
    /// bytes are APFS's logical length; marginal physical bytes on clones are this card's design obligation, never
    /// guessed here.
    fn release(&self, key: &str) -> Result<u64, Kept> {
        let Some((persona, generation)) = parse(key) else { return Err(Kept::Changed) };
        if self.world.writers().contains(&(persona, generation)) {
            return Err(Kept::Pinned(Pinned::Writing));
        }
        let path = self.dir.join(key);
        let bytes = match std::fs::metadata(&path) {
            Ok(meta) => meta.len(),
            // already gone (or never there): nothing to free, and a listing error is not a removal
            Err(_) => return Err(Kept::Gone),
        };
        let manifest = self.world.manifest();
        if manifest.iter().any(|(p, kv)| *p == persona && kv.as_deref() == Some(key)) {
            // an adoption: the published manifest names this file again — it is her current state, not a superseded record
            return Err(Kept::Changed);
        }
        if !manifest.iter().any(|(p, _)| *p == persona) {
            // the remake re-check: nothing of hers stands in the published manifest anymore, so this entry is an
            // unproven stranger again — `Remake::Only` territory relief never ranks, and not ours to remove here
            return Err(Kept::Changed);
        }
        if self.world.residents().contains(&persona) {
            // she returned while relief walked; Tier A retires only minds no longer resident here
            return Err(Kept::Changed);
        }
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(bytes),
            Err(refused) => Err(Kept::Refused(refused.kind())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::Duration;

    use continuum_blocks::life::{worth_of, Worth};
    use parking_lot::Mutex;

    /// A world a test drives by hand: the manifest, the residents and the active writers behind locks, so a fact can
    /// move between `stored` and `release` exactly as it does on a live store.
    struct TestWorld {
        manifest: Mutex<Vec<(Uuid, Option<String>)>>,
        residents: Mutex<Vec<Uuid>>,
        writers: Mutex<Vec<(Uuid, u64)>>,
    }

    impl ColdKVWorld for TestWorld {
        fn manifest(&self) -> Vec<(Uuid, Option<String>)> {
            self.manifest.lock().clone()
        }
        fn residents(&self) -> Vec<Uuid> {
            self.residents.lock().clone()
        }
        fn writers(&self) -> Vec<(Uuid, u64)> {
            self.writers.lock().clone()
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
    // replacement is committed and manifest-referenced, so the file is a record worth 0.0 — and release frees exactly
    // it: her current state and an unprovable stranger's file both stand. A name this store did not produce (notes.kv)
    // or a directory shaped like ours (live/) is never listed at all.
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
        let world = Arc::new(TestWorld { manifest: Mutex::new(vec![(a, Some(current.clone()))]), residents: Mutex::new(Vec::new()), writers: Mutex::new(Vec::new()) });
        let holder = ColdKVRetirement::new(dir.clone(), world);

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
        let world = Arc::new(TestWorld { manifest: Mutex::new(vec![(a, Some(current))]), residents: Mutex::new(Vec::new()), writers: Mutex::new(vec![(a, 0x33)]) });
        let holder = ColdKVRetirement::new(dir.clone(), world);

        let stored = holder.stored();
        let old_entry = stored.iter().find(|s| s.key == old);
        assert_eq!(old_entry.map(|s| &s.pinned), Some(&Some(Pinned::Writing)), "the writer's generation is pinned");
        assert_eq!(old_entry.map(|s| s.remake), Some(Remake::Record), "and still declared for what it is under the pin");

        assert_eq!(holder.release(&old), Err(Kept::Pinned(Pinned::Writing)), "release re-checks the writer and keeps it");
        assert!(dir.join(&old).is_file(), "the pinned file stands");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // what this catches (holder.rs, Codex 2026-12-11): a fact that moves between stored and release. The manifest
    // adopted this generation back — it names the file again — so at release the entry is no longer what was listed:
    // Kept::Changed, relief re-ranks from the holder's next list, and the bytes stand.
    #[test]
    fn an_adoption_between_stored_and_release_keeps_the_entry_changed() {
        let dir = temp_store("adoption");
        let a = persona(5);
        let (current, old) = (format!("{a}.{}.kv", gen(0x66)), format!("{a}.{}.kv", gen(0x55)));
        touch(&dir.join(&current), 100);
        touch(&dir.join(&old), 200);
        let world = Arc::new(TestWorld { manifest: Mutex::new(vec![(a, Some(current.clone()))]), residents: Mutex::new(Vec::new()), writers: Mutex::new(Vec::new()) });
        let holder = ColdKVRetirement::new(dir.clone(), Arc::clone(&world) as Arc<dyn ColdKVWorld>);

        assert!(holder.stored().iter().any(|s| s.key == old && s.remake == Remake::Record), "superseded while relief ranked it");
        // the adoption lands: a held entry re-published, or her state rolled back to this generation
        world.manifest.lock().push((a, Some(old.clone())));

        assert_eq!(holder.release(&old), Err(Kept::Changed), "the manifest now names it: not a superseded record anymore");
        assert!(dir.join(&old).is_file() && dir.join(&current).is_file(), "nothing was removed under the adoption");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // what this catches (release's remake re-check): a fact that moves between stored and release another way — the
    // published manifest carries no generation of hers anymore (her entry withdrawn, or rolled back to where she is not
    // named), so the very evidence `stored` declared this file a record has gone. At release it is an unproven stranger
    // again: Kept::Changed, and relief sees it only on the next list — where it declares Remake::Only and never ranks.
    #[test]
    fn a_manifest_that_drops_her_between_stored_and_release_keeps_the_entry_changed() {
        let dir = temp_store("dropped");
        let a = persona(11);
        let (current, old) = (format!("{a}.{}.kv", gen(0xbb)), format!("{a}.{}.kv", gen(0xaa)));
        touch(&dir.join(&current), 100);
        touch(&dir.join(&old), 200);
        let world = Arc::new(TestWorld { manifest: Mutex::new(vec![(a, Some(current.clone()))]), residents: Mutex::new(Vec::new()), writers: Mutex::new(Vec::new()) });
        let holder = ColdKVRetirement::new(dir.clone(), Arc::clone(&world) as Arc<dyn ColdKVWorld>);

        assert!(holder.stored().iter().any(|s| s.key == old && s.remake == Remake::Record), "superseded while relief ranked it");
        // her manifest entry vanishes: the replacement evidence that made `old` a record is gone with it
        world.manifest.lock().clear();

        assert_eq!(holder.release(&old), Err(Kept::Changed), "without her in the manifest, nothing proves this file was replaced");
        assert!(dir.join(&old).is_file(), "the unproven stranger stands until a fresh list re-declares it");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // what this catches: the safe default. An entry whose provenance cannot be shown — no manifest evidence a
    // replacement covers it — declares Remake::Only, which has no cost, so disk_relief::rank's filter never ranks it:
    // relief cannot ask for an unprovable file. And Tier A retires only minds no longer resident: a persona who came
    // back while relief walked is kept Changed at release even though her old generation still looks superseded.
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
        let world = Arc::new(TestWorld { manifest: Mutex::new(vec![(a, Some(current))]), residents: Mutex::new(Vec::new()), writers: Mutex::new(Vec::new()) });
        let holder = ColdKVRetirement::new(dir.clone(), Arc::clone(&world) as Arc<dyn ColdKVWorld>);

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