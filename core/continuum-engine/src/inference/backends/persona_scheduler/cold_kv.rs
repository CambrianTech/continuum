//! Cold stream KV retirement (card c80f527e, flash defect (1)): the top-level per-stream `.kv` attention files a
//! stop's handover leaves in the `persona-blocks` store directory. On the M5 they had grown to ~150 GB beside
//! the live generation while nothing retired them — each stop writes its own generation and names it, an entry
//! this core holds stays named forever, and a publish sweep only reclaims what no manifest names. This is relief's
//! holder for those files: it lists what stands, declares to relief what keeping each one is worth from the file's
//! own facts (`continuum_blocks::life`), and removes one named entry at release — but the removal itself belongs to
//! the store owner (Codex on fc2f6dd8): `release` re-reads nothing here, it hands the key to the world, and
//! [`PersonaBlocks`] reloads the published manifest fresh from disk under the store's gate — the same gate
//! `Preserved::publish` holds across its commit — verifies every fact at that moment, and only then unlinks. No
//! snapshot survives to the removal: an adoption committed after relief ranked a file can never be the file relief
//! removes.
//!
//! What the evidence is (Codex 02:20Z on 6d9799dd, with counts from the live M5 store): file names carry STREAM
//! ids — 50 `.kv` files, 50 distinct ids, on a node whose resident registry holds role-seat persona ids said by
//! role_seat.rs alone. The two id spaces never meet, so no residency or writer guard built on that registry can
//! ever match a stream's file; those claims are dropped rather than faked (Kimi's independent read confirmed the
//! same at code level). The published manifest is the only test — its entries' KV names are the committed evidence:
//! - [`Standing::Named`] — the manifest carries this very name: her current state, never ranked out;
//! - [`Standing::Superseded`] — the manifest carries ANOTHER name of the same stream id at a strictly newer stop
//!   generation: a committed replacement exists, so these attention rows are data nothing needs =>
//!   [`Remake::Record`] + [`NextRead::Unknown`], worth 0.0, ranked first out under any pressure;
//! - [`Standing::Unproven`] — anything else (no name of this stream's id at all, or none newer): [`Remake::Only`],
//!   whose cost is `None`, so `disk_relief::rank`'s filter never ranks it. A different name, or an older or random
//!   generation of hers, proves nothing (Codex on fc2f6dd8).
//!
//! What removal reports (Codex 02:20Z): these files are SPARSE — the M5 store measured 380.8 GB logical against
//! 110.4 GB allocated, 3.4x — so relief is told the ALLOCATED bytes through the host layer
//! (`continuum_host::durable`), never a unix call in this file, and zero for a name another link still holds:
//! removing that name frees no blocks. The inflated logical figure also fed `worth_of`'s ranking (Kimi), so both
//! the declaration and the receipt carry allocated bytes or neither. An OS whose accounting this build has not
//! measured refuses (fail closed); nothing is guessed.
//!
//! Tier rules (card body, authorized 09:2xZ): this holder lists top-level `.kv` files only — never anything under
//! `live/` (Tier C, never now) and never checkpoint material (`.ckp`/`.kept`, Tier B, held pending the durable-stop
//! pricing of card 42104320). A name this store's naming did not produce is not ours to sweep — the same rule the
//! publish sweep keeps in `preserve::unreferenced`.
//!
//! Which files this finds on the M5 today (Codex's question): none should rank. Every stream id there carries
//! exactly one generation after the 02:06Z stop sweep, so each top-level `.kv` is Named or Unproven; the holder
//! bites when a stop leaves an older generation of a stream whose newer one is committed and named — the pattern
//! that grew ~150 GB beside the live generation. When an owner of the stream-to-resident mapping exists, Tier A's
//! residency guard returns on real evidence; until then supersession in the published manifest is the only test.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use continuum_blocks::life::{NextRead, Remake};
use continuum_machine::disk_relief::{Holder, Kept, Stored};
use uuid::Uuid;

/// What the store's cold-KV holder cannot answer alone: the published manifest's KV names as they stand, and —
/// for removals — the store owner itself. Injected so boot wires the real registries ([`PersonaBlocks`] does:
/// fresh manifest reads from disk under the store's gate) while a unit test drives an invented world; relief only
/// ever sees the [`Holder`] surface.
pub trait ColdKVWorld: Send + Sync {
    /// The KV file names the published manifest carries, as they stand now — fresh at every call: nothing here
    /// caches across calls. Name is what matches: entry personas are role-seat ids in a space stream file names
    /// never live in (Codex 02:20Z), so no persona comparison below can ever be true of these files.
    fn published(&self) -> Vec<String>;
    /// The store owner removes one entry under its own custody: fresh manifest evidence loaded at the moment of
    /// removal, every fact re-verified there, and the unlink inside that same hold — never a check here followed
    /// by an unlink there (Codex on fc2f6dd8). Returns only bytes confirmed gone — allocated, and zero for a name
    /// another link still holds — or why the entry stays.
    fn retire_under_custody(&self, key: &str) -> Result<u64, Kept>;
}

/// One of this store's own file names as `(the stream id it carries, the stop generation)`, or `None` for any name
/// that is not ours: the round trip through [`Uuid`]'s display form and the 16-hex-digit generation is what makes a
/// lookalike someone else's to keep. Cold: enumeration happens once per relief pass, never in service.
fn parse(name: &str) -> Option<(Uuid, u64)> {
    let mut parts = name.split('.');
    let (stream, generation, kind) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || kind != "kv" {
        return None;
    }
    let stream = Uuid::parse_str(stream).ok()?;
    let generation = u64::from_str_radix(generation, 16).ok()?;
    (name == format!("{stream}.{generation:016x}.kv")).then_some((stream, generation))
}

/// What the published manifest's names say of one listed file.
enum Standing {
    /// The manifest carries a committed newer generation OF THE SAME STREAM ID: her attention rows here are
    /// replaced by committed evidence and nothing needs them — the only standing relief may rank out.
    Superseded,
    /// The manifest carries this very name: her current state, not superseded.
    Named,
    /// Nothing proves replacement — no name of this stream's id at all, or none newer. Relief never ranks these
    /// (their `Remake::Only` has no cost).
    Unproven,
}

/// The facts of one file against the manifest's names. An adoption outranks everything, WHEREVER in the list it
/// sits (Codex on 6574ac65: `next_manifest` explicitly preserves held records even for a replaced persona, so the
/// manifest can name both a newer generation of this stream and an older one — her refused mind's last saved state;
/// a loop returning Superseded at its first match would rank that file out without ever seeing its own name). Then
/// a committed newer generation of the same stream id — strictly newer, never merely different (Codex on fc2f6dd8:
/// a random or older generation proves nothing; Codex 02:20Z: same id, because the manifest's personas are not the
/// file names' ids).
fn standing(published: &[String], stream: Uuid, generation: u64, name: &str) -> Standing {
    if published.iter().any(|named| named == name) {
        return Standing::Named;
    }
    for named in published {
        if let Some((other_id, other_generation)) = parse(named) {
            if other_id == stream && other_generation > generation {
                return Standing::Superseded;
            }
        }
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
        let mut out = Vec::new();
        for entry in listing.flatten() {
            // top level only: `live/` and everything under it is Tier C (never now), so a directory named like ours
            // is not walked, and a name that is not UTF-8 or not ours to sweep is skipped whole
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else { continue };
            if !name.ends_with(".kv") || !entry.path().is_file() {
                continue;
            }
            let Some((stream, generation)) = parse(name) else { continue };
            // Codex 02:20Z: these files are sparse — the declaration relief ranks and the receipt removal returns
            // must both be what the drive holds (allocated), never the logical length. A file whose accounting this
            // build cannot perform is skipped whole, listed at the next pass: fail closed, never a guessed size.
            let Ok(allocated) = continuum_host::durable::allocated_len(&entry.path()) else { continue }; // cold: relief's pressured-volume listing, once per pass, off service
            let Ok(links) = continuum_host::durable::link_count(&entry.path()) else { continue }; // cold: the same pass; a name another link holds is declared at zero below
            // removing a linked name frees no blocks (Codex 02:20Z): declared at zero, so relief never believes
            // bytes it cannot have back — and its worth ranks on what removal would truly return
            let bytes = if links > 1 { 0 } else { allocated };
            let remake = if matches!(standing(&published, stream, generation, name), Standing::Superseded) { Remake::Record } else { Remake::Only };
            // no pin: the residency and writer guards this holder once carried matched nothing in production (Codex
            // 02:20Z — registry personas are not file names' stream ids); their protection is the manifest evidence
            // above plus the owner-side gate at removal, where an active hand shows as a newer committed name or none
            out.push(Stored { key: name.to_owned(), path: entry.path(), bytes, remake, next: NextRead::Unknown, pinned: None }); // cold: relief's receipt for one entry on a pressured volume — the listing runs once per pass, never in service
        }
        out
    }

    /// Remove one entry `stored` listed. Identity is checked here — a name this store's naming did not produce never
    /// reaches the owner — and everything else happens under the owner's custody: fresh manifest evidence at the
    /// moment of removal, every fact re-verified there, the unlink inside that same hold (Codex on fc2f6dd8). Only
    /// bytes confirmed gone come back: allocated through the host layer, zero for a linked name. Marginal physical
    /// bytes on APFS clones remain this card's design obligation, never guessed here.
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
/// adoption cannot land between this world's evidence and its unlink. A store that will not load proves nothing: no
/// name ranks anything out (fail closed).
pub struct PersonaBlocks {
    /// The owner's store handle, owned once (card 949e0c2d): `Store` is a path plus its medium, and its load
    /// reads the slot cache keyed by (kind, path) — an owned handle reads exactly what a per-call construction read.
    store: continuum_saved_state::Store<super::preserve::PreservedMinds>,
    /// The manifest's contract field, owned once beside it.
    contract: super::preserve::ServedModel,
}

impl PersonaBlocks {
    /// The world for the store at `dir`, valid against the model `model` — the manifest's own contract field.
    pub fn at(dir: &Path, model: &str) -> Self {
        let rooted = dir.to_path_buf(); // cold: once per engine start, beside relief's registration — this world's only directory copy
        let served = super::preserve::ServedModel { model: model.to_owned() }; // cold: as above; her model names the manifest this build may trust
        Self { store: continuum_saved_state::Store::<super::preserve::PreservedMinds>::at(rooted), contract: served }
    }

    /// The published manifest's KV names as the store holds it now. A load that is not `Matched` — absent, diverged,
    /// stale, corrupt — proves nothing: no name, so every file on disk stays unrankable until a commit loads again.
    /// Held entries ride every published manifest (`next_manifest` chains them beside their newer ones), so this
    /// fresh read carries the same exclusions `unreferenced()` keeps — held included (Codex 03:14Z).
    fn load_published(&self) -> Vec<String> {
        // Fresh at every call through the owned handle: the store's slot cache is keyed by (kind, path), so this
        // reads exactly what a per-call construction read — whatever the owner committed since the last pass.
        let loaded = self.store.load(&continuum_saved_state::Singleton, &self.contract);
        let mut names = Vec::new();
        if let continuum_saved_state::Loaded::Matched(minds) = loaded {
            // The verdict rides an `Arc` shared with the store's judged cache (`PreservedMinds` retains PerKey),
            // so a name is copied out, never moved: `minds.0.into_iter()` cannot move from behind that Arc and
            // `try_unwrap` can never own it while the cache holds its clone (measured — card 949e0c2d's PR body).
            for mind in minds.0.iter() {
                let kv = mind.kv.clone(); // cold: one KV file name per manifest entry, once per relief pass, never in service
                if let Some(kv) = kv {
                    names.push(kv);
                }
            }
        }
        names
    }
}

impl ColdKVWorld for PersonaBlocks {
    fn published(&self) -> Vec<String> {
        self.load_published()
    }

    /// The owner-side removal: the gate first, then fresh evidence, then accounting and unlink inside that same hold.
    /// A failure to account other than `NotFound` is a refusal, never a quiet number (Codex 02:20Z): only an absent
    /// file frees nothing by being gone; an OS this build has not measured refuses here until it can be.
    fn retire_under_custody(&self, key: &str) -> Result<u64, Kept> {
        let Some((stream, generation)) = parse(key) else { return Err(Kept::Changed) };
        // fail closed when the directory is absent (Benchy, card 949e0c2d): an unrooted store has no manifest to
        // verify against, and nothing is removed. Production always roots this world; the guard is for shape.
        let Some(dir) = self.store.dir() else { return Err(Kept::Refused(std::io::ErrorKind::Other)) };
        let gate = super::preserve::store_gate(dir);
        let _held = gate.lock();
        if !matches!(standing(&self.load_published(), stream, generation, key), Standing::Superseded) {
            // an adoption (Named) or nothing that proves replacement (Unproven): the entry is no longer what relief
            // ranked — Changed, and relief re-ranks from this holder's next list
            return Err(Kept::Changed);
        }
        let path = dir.join(key);
        let allocated = match continuum_host::durable::allocated_len(&path) {
            Ok(bytes) => bytes,
            Err(refused) if refused.kind() == std::io::ErrorKind::NotFound => return Err(Kept::Gone),
            Err(refused) => return Err(Kept::Refused(refused.kind())),
        };
        let links = match continuum_host::durable::link_count(&path) {
            Ok(links) => links,
            Err(refused) if refused.kind() == std::io::ErrorKind::NotFound => return Err(Kept::Gone),
            Err(refused) => return Err(Kept::Refused(refused.kind())),
        };
        // Codex 02:20Z: a name another link still holds frees no blocks when removed — the content stands under its
        // other names, and relief is told zero rather than bytes it will never see returned to the volume.
        let freed = if links > 1 { 0 } else { allocated };
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(freed),
            Err(refused) => Err(Kept::Refused(refused.kind())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::backends::persona_scheduler::preserve;
    use std::time::Duration;

    use continuum_blocks::life::{worth_of, Worth};
    use parking_lot::Mutex;

    /// A world a test drives by hand: the published manifest's names behind one lock, so a fact can move between
    /// `stored` and removal exactly as it does on a live store — deterministically, no threads.
    struct TestWorld {
        dir: PathBuf,
        published: Mutex<Vec<String>>,
    }

    impl ColdKVWorld for TestWorld {
        fn published(&self) -> Vec<String> {
            self.published.lock().clone() // cold: the test world's own facts, behind its lock, off every hot path
        }

        /// The owner-side removal the production world performs under its gate: fresh names read now, the verdict,
        /// then accounting and unlink — one hold here as there, so a fact moved between `stored` and this call is
        /// what decides. Accounting goes through the same host layer production uses.
        fn retire_under_custody(&self, key: &str) -> Result<u64, Kept> {
            let Some((stream, generation)) = parse(key) else { return Err(Kept::Changed) };
            if !matches!(standing(&self.published(), stream, generation, key), Standing::Superseded) {
                return Err(Kept::Changed);
            }
            let path = self.dir.join(key);
            let allocated = match continuum_host::durable::allocated_len(&path) {
                Ok(bytes) => bytes,
                Err(refused) if refused.kind() == std::io::ErrorKind::NotFound => return Err(Kept::Gone),
                Err(refused) => return Err(Kept::Refused(refused.kind())),
            };
            let links = match continuum_host::durable::link_count(&path) {
                Ok(links) => links,
                Err(refused) if refused.kind() == std::io::ErrorKind::NotFound => return Err(Kept::Gone),
                Err(refused) => return Err(Kept::Refused(refused.kind())),
            };
            let freed = if links > 1 { 0 } else { allocated };
            match std::fs::remove_file(&path) {
                Ok(()) => Ok(freed),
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

    // what this catches (card c80f527e): a superseded generation of a stream whose newer one the manifest names ranks
    // first out — its replacement is committed, so the file is a record worth 0.0 — and release frees exactly it,
    // reported as what the drive holds: her current state and an unprovable stranger's file both stand. A name this
    // store did not produce (notes.kv) or a directory shaped like ours (live/) is never listed at all.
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
        let published = vec![current.clone()]; // cold: the manifest entry owns its own name string, off every hot path
        let world = Arc::new(TestWorld { dir: dir.clone(), published: Mutex::new(published) }); // cold: the test's own store directory reference
        let holder = ColdKVRetirement::new(&dir, world);

        let stored = holder.stored();
        let keys: Vec<&str> = stored.iter().map(|s| s.key.as_str()).collect(); // cold: relief's listing assertion, in a test
        assert_eq!(keys.len(), 2, "only the two files of ours are listed: {keys:?}");
        let current_entry = stored.iter().find(|s| s.key == current);
        let old_entry = stored.iter().find(|s| s.key == old);
        assert_eq!(current_entry.map(|s| s.remake), Some(Remake::Only), "her manifest-named state is never ranked out");
        assert_eq!((old_entry.map(|s| s.remake), old_entry.map(|s| s.next), old_entry.map(|s| &s.pinned)), (Some(Remake::Record), Some(NextRead::Unknown), Some(&None)), "a superseded generation is a record, read by nobody, unpinned");
        // the seam into rank.rs: Record costs nothing and Unknown is no expected read, so this entry sits at Worth 0.0 —
        // ahead of every costed entry under any pressure (the ordering itself is disk_relief::rank's tested contract)
        assert_eq!(worth_of(Remake::Record.cost().unwrap_or(Duration::MAX), old_entry.map(|s| usize::try_from(s.bytes).unwrap_or(0)).unwrap_or(0), NextRead::Unknown, 1_000), Worth(0.0));

        let freed = match holder.release(&old) {
            Ok(freed) => freed,
            Err(kept) => panic!("release frees the superseded file: {kept:?}"),
        };
        // Codex 02:20Z: what comes back is the drive's allocation for those bytes — at least their logical length,
        // never more than the volume gave up; a dense 500-byte file holds its blocks and no fewer.
        assert!(freed >= 500, "the bytes this name held left the drive: {freed}");
        assert!(!dir.join(&old).exists(), "the superseded file is gone");
        assert!(dir.join(&current).is_file() && dir.join(not_ours).is_file(), "her current state and the stranger's file stand");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // what this catches (Codex on fc2f6dd8, the random-generation fallacy; Codex 02:20Z, same-id evidence): a manifest
    // name of an OLDER stop proves nothing about a newer file on disk — supersession is a strictly newer committed
    // generation OF THE SAME STREAM ID, never a difference of names. The old rule ranked this file out as "superseded"
    // by evidence that actually predates it; now it declares Unproven (never ranked) and release refuses Changed.
    #[test]
    fn an_older_generation_of_hers_does_not_prove_replacement() {
        let dir = temp_store("generation");
        let a = persona(4);
        let on_disk = format!("{a}.{}.kv", gen(0x55));
        touch(&dir.join(&on_disk), 200);
        // her only published name is at an older stop than the file on disk: nothing committed replaces this one
        let published = vec![format!("{a}.{}.kv", gen(0x11))]; // cold: a test's own manifest name, off every hot path
        let world = Arc::new(TestWorld { dir: dir.clone(), published: Mutex::new(published) }); // cold: the test's own store directory reference
        let holder = ColdKVRetirement::new(&dir, world);

        let stored = holder.stored();
        let entry = stored.iter().find(|s| s.key == on_disk);
        assert_eq!(entry.map(|s| s.remake), Some(Remake::Only), "an older manifest generation proves nothing: the file is unproven, not a record");
        assert!(Remake::Only.cost().is_none(), "and Only never ranks");

        assert_eq!(holder.release(&on_disk), Err(Kept::Changed), "release refuses what ranking never declared");
        assert!(dir.join(&on_disk).is_file(), "the file stands");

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
        let published = vec![current.clone()]; // cold: a test's own manifest name, off every hot path
        let world = Arc::new(TestWorld { dir: dir.clone(), published: Mutex::new(published) }); // cold: the test's own store directory reference
        // Two-step binding (Codex's rustc-verified form): a single annotated binding still fails E0308
        // because rustc infers Arc::clone's Self from the expected type; binding concrete first lets the
        // argument-site coercion in new() fire.
        let concrete = Arc::clone(&world);
        let holder = ColdKVRetirement::new(&dir, concrete);

        assert!(holder.stored().iter().any(|s| s.key == old && s.remake == Remake::Record), "superseded while relief ranked it");
        // the adoption lands: a held entry re-published, or her state rolled back to this generation
        let adopted = old.clone(); // cold: a test's own manifest name, off every hot path
        world.published.lock().push(adopted);

        assert_eq!(holder.release(&old), Err(Kept::Changed), "the manifest now names it: not a superseded record anymore");
        assert!(dir.join(&old).is_file() && dir.join(&current).is_file(), "nothing was removed under the adoption");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // what this catches (release's remake re-check): a fact that moves between stored and release another way — the
    // published manifest carries no name of her stream anymore, so the very evidence `stored` declared this file a
    // record has gone. At release it is an unproven stranger again: Kept::Changed, and relief sees it only on the
    // next list — where it declares Remake::Only and never ranks.
    #[test]
    fn a_manifest_that_drops_her_between_stored_and_release_keeps_the_entry_changed() {
        let dir = temp_store("dropped");
        let a = persona(11);
        let (current, old) = (format!("{a}.{}.kv", gen(0xbb)), format!("{a}.{}.kv", gen(0xaa)));
        touch(&dir.join(&current), 100);
        touch(&dir.join(&old), 200);
        let published = vec![current.clone()]; // cold: a test's own manifest name, off every hot path
        let world = Arc::new(TestWorld { dir: dir.clone(), published: Mutex::new(published) }); // cold: the test's own store directory reference
        // Two-step binding (Codex's rustc-verified form): a single annotated binding still fails E0308
        // because rustc infers Arc::clone's Self from the expected type; binding concrete first lets the
        // argument-site coercion in new() fire.
        let concrete = Arc::clone(&world);
        let holder = ColdKVRetirement::new(&dir, concrete);

        assert!(holder.stored().iter().any(|s| s.key == old && s.remake == Remake::Record), "superseded while relief ranked it");
        // her manifest name vanishes: the replacement evidence that made `old` a record is gone with it
        world.published.lock().clear();

        assert_eq!(holder.release(&old), Err(Kept::Changed), "without her in the manifest, nothing proves this file was replaced");
        assert!(dir.join(&old).is_file(), "the unproven stranger stands until a fresh list re-declares it");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // what this catches (Codex on 6574ac65, the ordering bug): `next_manifest` explicitly preserves held records
    // even for a replaced persona — the manifest can name both a newer generation of this stream and an older one,
    // her refused mind's last saved state. An adoption must dominate wherever it sits in the list: with the newer
    // entry FIRST, a loop returning Superseded at its first match never sees the file's own name and ranks its
    // protector out. Both permutations declare Named, and release refuses Changed for the held file.
    #[test]
    fn a_held_older_name_is_protected_whatever_order_the_manifest_lists() {
        let dir = temp_store("held-order");
        let a = persona(13);
        let (newer, held) = (format!("{a}.{}.kv", gen(0x66)), format!("{a}.{}.kv", gen(0x55)));
        touch(&dir.join(&newer), 100);
        touch(&dir.join(&held), 200);
        // both orders of the same two names: newer first (the bug's shape) and held first
        let newer_first = vec![newer.clone(), held.clone()]; // cold: a test's own manifest names, off every hot path
        let held_first = vec![held.clone(), newer.clone()]; // cold: as above
        for published in [newer_first, held_first] {
            let world = Arc::new(TestWorld { dir: dir.clone(), published: Mutex::new(published) }); // cold: the test's own store directory reference
            let holder = ColdKVRetirement::new(&dir, world);
            let stored = holder.stored();
            assert!(stored.iter().all(|s| s.remake == Remake::Only), "both named files stand unranked in every order");
            assert_eq!(holder.release(&held), Err(Kept::Changed), "the held name protects its file whatever order the manifest lists");
        }
        assert!(dir.join(&newer).is_file() && dir.join(&held).is_file(), "both files stand after both orders");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // what this catches: the safe default. An entry whose provenance cannot be shown — no manifest name of its own
    // stream id at a newer generation — declares Remake::Only, which has no cost, so disk_relief::rank's filter never
    // ranks it: relief cannot ask for an unprovable file. A stranger's file and her current named state both stand.
    #[test]
    fn entries_without_provable_replacement_never_rank() {
        let dir = temp_store("unproven");
        let (a, stranger) = (persona(7), persona(8));
        let current = format!("{a}.{}.kv", gen(0x88));
        let old = format!("{a}.{}.kv", gen(0x77));
        let unprovable = format!("{stranger}.{}.kv", gen(0x99));
        touch(&dir.join(&current), 100);
        touch(&dir.join(&old), 200);
        touch(&dir.join(&unprovable), 300);
        let published = vec![current.clone()]; // cold: a test's own manifest name, off every hot path
        let world = Arc::new(TestWorld { dir: dir.clone(), published: Mutex::new(published) }); // cold: the test's own store directory reference
        let holder = ColdKVRetirement::new(&dir, world);

        let stored = holder.stored();
        let unproven_entry = stored.iter().find(|s| s.key == unprovable);
        assert_eq!(unproven_entry.map(|s| s.remake), Some(Remake::Only), "a stranger's file has no manifest evidence");
        assert!(Remake::Only.cost().is_none(), "and Only costs nothing to rank: filter_map drops it from droppable()");
        let current_entry = stored.iter().find(|s| s.key == current);
        assert_eq!(current_entry.map(|s| s.remake), Some(Remake::Only), "her named state stands beside it, unranked");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One manifest entry as a stop publishes it: her persona, her generation, her KV name when her storage was one.
    fn mind(persona: u128, generation: u64, kv: Option<&str>) -> preserve::PreservedMind {
        let persona = uuid::Uuid::from_u128(persona);
        preserve::PreservedMind {
            persona,
            epoch: 1,
            basis: "served:1".into(),
            genes: Vec::new(),
            generation,
            record: format!("{persona}.{generation:016x}.cpb"),
            kv: kv.map(str::to_owned),
            tokens: preserve::Tokens { name: format!("{persona}.{generation:016x}.tok"), count: 3 },
            checkpoints: Vec::new(),
            answered: None,
        }
    }

    // what this catches (card 949e0c2d): the production world against a real committed store — the seam no test drove
    // while its copies were still per call. The owned handle must read exactly what a stop committed and re-read it
    // fresh after every republish; a diverged contract proves nothing; retirement turns only on names the manifest
    // carries at that moment, held entries chained back in included.
    #[test]
    fn the_production_world_reads_the_committed_manifest_and_retires_under_it() {
        let dir = temp_store("real-store");
        let a = persona(21);
        let (old, current) = (format!("{a}.{}.kv", gen(0x31)), format!("{a}.{}.kv", gen(0x32)));
        touch(&dir.join(&current), 100);
        touch(&dir.join(&old), 500);
        let store = continuum_saved_state::Store::<preserve::PreservedMinds>::at(dir.clone()); // cold: the fixture's own handle to its directory, off every hot path
        let contract = preserve::ServedModel { model: "m".into() }; // cold: as above — the fixture manifest's contract field
        let world = PersonaBlocks::at(&dir, "m");

        // her first stop commits her current generation; the owned handle reads it back fresh
        store.save(&continuum_saved_state::Singleton, &contract, &continuum_saved_state::Positional(vec![mind(21, 0x32, Some(&current))])).expect("the fixture manifest saves");
        assert_eq!(world.published(), vec![current.clone()], "her committed name is the evidence"); // cold: an assertion's own expected value

        // a diverged contract proves nothing: another model reads no names and every file stays unrankable
        assert!(PersonaBlocks::at(&dir, "other-model").published().is_empty(), "a diverged manifest names nothing");

        // her next stop chains the older generation back in — as `next_manifest` chains held entries. The fresh read
        // must see it: the adoption dominates wherever it sits, retirement refuses Changed, and both files stand.
        store.save(&continuum_saved_state::Singleton, &contract, &continuum_saved_state::Positional(vec![mind(21, 0x32, Some(&current)), mind(21, 0x31, Some(&old))])).expect("the republished manifest saves");
        assert_eq!(world.published(), vec![current.clone(), old.clone()], "both names ride the republished manifest"); // cold: as above
        assert_eq!(world.retire_under_custody(&old), Err(Kept::Changed), "the held name protects its file whatever order the manifest lists");

        // the stop after publishes only her current generation: the older one is superseded by committed evidence,
        // and retirement frees exactly it — allocated bytes as the receipt, under the owner's gate.
        store.save(&continuum_saved_state::Singleton, &contract, &continuum_saved_state::Positional(vec![mind(21, 0x32, Some(&current))])).expect("the final manifest saves");
        assert_eq!(world.published(), vec![current.clone()], "her older name left the published manifest"); // cold: as above
        let freed = world.retire_under_custody(&old).expect("the superseded file goes under its own gate");
        assert!(freed >= 500, "what the drive held for that name left the volume: {freed}");
        assert!(!dir.join(&old).exists(), "only the superseded name is gone");
        assert!(dir.join(&current).is_file(), "her committed state stands");

        let _ = std::fs::remove_dir_all(&dir);
    }

}
