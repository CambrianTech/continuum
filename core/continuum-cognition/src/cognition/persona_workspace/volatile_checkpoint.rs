use super::*;
use crate::cognition::result_store::checkpoint_handles as handles;

/// Her checkpoint's path, under the one continuum home (`paths::continuum_home`: `$CONTINUUM_HOME`,
/// a test build's home, else `~/.continuum`), never a home built by hand.
pub(super) fn volatile_path(persona_id: Uuid) -> std::io::Result<std::path::PathBuf> {
    crate::cognition::result_store::checkpoint_handles::checkpoint_path(persona_id)
}

/// What one checkpoint did: nothing (her state is where the last one left it), or wrote this many
/// bytes, and what her archive's tick did first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Checkpointed {
    Unchanged { archive: crate::cognition::working_memory::ArchiveTick },
    Written { bytes: usize, archive: crate::cognition::working_memory::ArchiveTick },
}

/// Everything a checkpoint writes, as the last write found it: her memory's generation and what
/// the writer stamps from outside it (`acting_card`, the handoff without its clock).
/// Compared, never serialized: an unmoved mark is a skipped write.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Mark {
    /// Which working memory (a respawn builds a new one, whose generation starts over).
    instance: u64,
    generation: u64,
    acting_card: Option<Uuid>,
    handoff: Option<crate::cognition::handoff::Handoff>,
}

/// The mark of each persona's last written checkpoint, one row per resident.
/// MIGRATION, ONE RELEASE: each persona's sidecar file her restored memory merged, deleted only once a checkpoint
/// that carries her private part inline has replaced the one naming it (Cormac on #6334, 6fd550ebdc: deleted at
/// load, a crash before her first save left a checkpoint naming a file that was gone, and every respawn refused her).
fn superseded_sidecars() -> &'static parking_lot::Mutex<std::collections::HashMap<Uuid, std::path::PathBuf>> {
    static SIDECARS: std::sync::OnceLock<parking_lot::Mutex<std::collections::HashMap<Uuid, std::path::PathBuf>>> = std::sync::OnceLock::new();
    SIDECARS.get_or_init(Default::default)
}

fn last_marks() -> &'static parking_lot::Mutex<std::collections::HashMap<Uuid, Mark>> {
    static MARKS: std::sync::OnceLock<parking_lot::Mutex<std::collections::HashMap<Uuid, Mark>>> = std::sync::OnceLock::new();
    MARKS.get_or_init(Default::default)
}

/// Persist the volatile tier — atomic tmp+rename so a crash mid-write never
/// leaves a torn file. Called under the registry checkpoint gate, on a blocking
/// worker. Failures propagate to both periodic and shutdown lifecycle receipts.
///
/// Her archive ticks first: an act that left RAM is on disk before the checkpoint that no longer
/// carries it replaces the one that did (an archive failure keeps the old checkpoint). The
/// checkpoint carries only her resident part, bounded by her view's fold edge, and a periodic one
/// whose [`Mark`] has not moved since the last write is skipped: no snapshot, no JSON, no bytes
/// (the M5, 2026-11-10: 12-46 MB rewritten whole every ~15 s per mind, 120 writes per 30 min at
/// 51-161 ms each).
pub(super) fn save_volatile(
    persona_id: Uuid,
    reason: SaveReason,
    staged_deadline: Option<std::time::Instant>,
    wm: &super::super::working_memory::WorkingMemory,
) -> std::io::Result<Checkpointed> {
    let path = volatile_path(persona_id)?;
    // The registry checkpoint gate serializes this tick. Archive retirement reads the
    // previous checkpoint to protect live bodies, so finish it before locking the replacement.
    let archive = wm.tick_archive()?;
    let _checkpoint_lock = checkpoint_adoption::lock_checkpoint(&path, true)?;
    let generation = wm.checkpoint_generation();
    // THE HANDOFF (card 49b5e806): composed from what her turns already stamped (rooting,
    // work/note, the seam walk) plus the two things only the seam knows — what tears this
    // life, read from the deploy claim the reboot holds, and what stands on disk at her root.
    let now_ms = EpochMs::now().millis();
    let home = crate::paths::continuum_home().ok();
    let torn_by = crate::cognition::handoff::torn_by_for(reason, home.as_deref(), now_ms);
    let acting_root = acting_root_of(persona_id);
    let handoff = crate::cognition::handoff::compose(
        persona_id,
        torn_by,
        acting_root.as_deref(),
        staged_deadline,
        now_ms,
    );
    // What she believes she holds, stamped by the one writer that knows whose memory this
    // is: her next wake compares it to the board (card c8303c32). A belief the board has
    // NOT yet answered (restored, then `Unknown` on every read so far) outranks where her
    // hands stand now: the card she stands at is on the board and recoverable from it, the
    // pending comparison is recoverable from nowhere else — a checkpoint that wrote the
    // ambient root would settle it by forgetting (Astra on #4315, round 2).
    let acting_card = wm
        .peek_restored_acting_card()
        .or_else(|| acting_card_of(persona_id));
    let mark = Mark {
        instance: wm.instance_id(),
        generation,
        acting_card,
        handoff: handoff.clone().map(|mut handoff| {
            handoff.written_ms = 0;
            handoff
        }),
    };
    if matches!(reason, SaveReason::Periodic) && last_marks().lock().get(&persona_id) == Some(&mark) {
        return Ok(Checkpointed::Unchanged { archive });
    }
    let mut snapshot = wm.snapshot();
    snapshot.handoff = handoff;
    snapshot.acting_card = acting_card;
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{} names no checkpoint file", path.display())));
    };
    // The list beside it never names fewer handles than the checkpoint on disk: the old one's and
    // this one's before the replace, this one's alone after (`spill::checkpoint_handles`). Her whole
    // memory names them, private part included.
    let names = snapshot.reachable_handles();
    // What she did and thought in her mind room is sealed under her key (CONTINUUM-ENGINE 5.1) and
    // carried in this same file: one atomic write, no file of its own.
    if let Some(part) = snapshot.split_private(|room| crate::cognition::mind_room::is_private_room(persona_id, room)) {
        let plain = part.encode().map_err(std::io::Error::other)?; // sealed at once: never on disk plain
        let sealed = crate::cognition::mind_seal::seal(persona_id, PRIVATE_BINDING, &plain)?;
        snapshot.sealed_private = Some(crate::cognition::working_memory::SealedPrivate(sealed));
    }
    let persisted = PersistedVolatile { wm: snapshot };
    let bytes = serde_json::to_vec(&persisted)?; // file on disk: her checkpoint, read back at her next spawn
    let before = match handles::listed(&path)? {
        Some(listed) => listed,
        // No list yet (a checkpoint from before lists): the old checkpoint's own handles.
        None => read_volatile(&path).ok().flatten().map(|old| named_handles(&old)).unwrap_or_default(), // JUSTIFIED: an unreadable old checkpoint names nothing a restore could reach
    };
    // The list is rewritten only when the handles it names change: two staged writes per checkpoint
    // were file churn even when nothing moved (Joel 2026-12-01, the fsevents incident).
    let list_moves = before != names;
    if list_moves {
        handles::write(&path, &before.union(&names).cloned().collect())?;
    }
    // Staged beside it in her held directory, synced, and renamed over it: a reader sees the last
    // checkpoint or this one, never half, and the placement survives power loss.
    let root = continuum_host::confine::open_root(dir)?;
    let mut staging = continuum_host::durable::Staging::new(&root)?;
    staging.write_all(&bytes)?;
    staging.replace(std::path::Path::new(name))?;
    // the checkpoint just placed carries her private part inline: the sidecar it superseded goes now, never before
    if let Some(file) = superseded_sidecars().lock().remove(&persona_id) {
        match std::fs::remove_file(&file) {
            Ok(()) => continuum_base::probe!(class = "persona.volatile.sidecar_migrated", persona = %persona_id, "her private part moved from its sidecar file into her checkpoint"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    if list_moves {
        handles::write(&path, &names)?;
    }
    last_marks().lock().insert(persona_id, mark);
    Ok(Checkpointed::Written { bytes: bytes.len(), archive })
}

/// The saved results a checkpoint names: its results ring AND its collapsed pointers (each pointer
/// is how she reopens a result that left the ring, so it is a reference exactly as a ring entry is).
/// The checkpoint's writer keeps this set in the list beside it, which eviction reads, so a saved
/// result survives the restart a deploy performs, a mind that has not restored yet, and a persona
/// that is offline (Astra on card 9197cd01).
pub(super) fn named_handles(persisted: &PersistedVolatile) -> std::collections::HashSet<String> {
    persisted.wm.reachable_handles()
}

/// MIGRATION, ONE RELEASE: write the handle list beside a checkpoint written before lists existed, from the
/// checkpoint's own handles, under the lock its saves take. Installed into the result store at boot
/// (`checkpoint_handles::list_with`), which calls it the first time eviction meets such a checkpoint.
pub(super) fn list_unlisted_checkpoint(path: &std::path::Path) -> std::io::Result<()> {
    let _lock = checkpoint_adoption::lock_checkpoint(path, true)?;
    if handles::listed(path)?.is_some() {
        return Ok(()); // a save listed it while this waited for the lock
    }
    // The rule `save_volatile` already keeps for the checkpoint it replaces: one this code cannot decode names nothing a
    // restore could reach (her restore refuses it), so it protects nothing. A read that fails for any other reason
    // keeps failing closed.
    let named = match read_volatile(path) {
        Ok(Some(old)) => named_handles(&old),
        Ok(None) => return Ok(()), // gone since it was seen: it protects nothing
        Err(undecodable) if undecodable.kind() == std::io::ErrorKind::InvalidData => {
            continuum_base::probe!(class = "persona.volatile.undecodable", checkpoint = %path.display(), error = %undecodable,
                "a checkpoint this code cannot decode names nothing a restore could reach: listed empty");
            std::collections::HashSet::new()
        }
        Err(other) => return Err(other),
    };
    handles::write(path, &named)?;
    continuum_base::probe!(class = "persona.volatile.handles_listed", checkpoint = %path.display(), handles = named.len(), "a checkpoint from before handle lists now has its list");
    Ok(())
}

/// Load the previous life's volatile tier under the same owner lock as saves
/// and adoption. Only an absent checkpoint permits a fresh resident; inability
/// to read or decode an existing one must reach the registration caller.
pub(super) fn load_volatile(persona_id: Uuid) -> std::io::Result<Option<PersistedVolatile>> {
    let path = volatile_path(persona_id)?;
    let _lock = checkpoint_adoption::lock_checkpoint(&path, true)?;
    let Some(mut persisted) = read_volatile(&path)? else {
        return Ok(None);
    };
    // Her private part, opened under her seal and put back where it was taken from. A part that will
    // not open or decode refuses the restore: her memory is never restored without it.
    if let Some(sealed) = persisted.wm.sealed_private.take() {
        let plain = crate::cognition::mind_seal::open(persona_id, PRIVATE_BINDING, &sealed.0)?;
        let part = crate::cognition::working_memory::PrivatePart::decode(&plain).map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        persisted.wm.merge_private(part);
    }
    // MIGRATION, ONE RELEASE: a checkpoint written by 717cefbd07..40a15a9a93 named a sidecar file (JSON
    // inside the seal). Read it and merge it; it is deleted once her next checkpoint, which carries it inline,
    // has replaced this one (`save_volatile`). A checkpoint that names none leaves no sidecar of its own: any
    // beside it is one a crash left between that replacement and its deletion.
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{} names no checkpoint file", path.display())));
    };
    let Some(sidecar) = persisted.wm.private_sidecar.take() else {
        remove_orphan_sidecars(dir, name)?;
        return Ok(Some(persisted));
    };
    {
        let file = dir.join(sidecar.file_name(name));
        let sealed = std::fs::read(&file)?;
        let plain = crate::cognition::mind_seal::open(persona_id, PRIVATE_BINDING, &sealed)?;
        let part: crate::cognition::working_memory::PrivatePart =
            serde_json::from_slice(&plain).map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?; // disk boundary: the one-release sidecar's format
        persisted.wm.merge_private(part);
        superseded_sidecars().lock().insert(persona_id, file);
    }
    Ok(Some(persisted))
}

/// Delete the sidecar files beside checkpoint `name` in `dir` (`<checkpoint>.private.<sha256>`): called only for a
/// checkpoint that names none, so each is one its replacement superseded.
fn remove_orphan_sidecars(dir: &std::path::Path, name: &std::ffi::OsStr) -> std::io::Result<()> {
    let mut prefix = name.to_os_string();
    prefix.push(".private.");
    let prefix = prefix.as_encoded_bytes();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().as_encoded_bytes().starts_with(prefix) {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// What her seal binds her checkpoint's private part to, so it never opens as any other state of hers.
pub(super) const PRIVATE_BINDING: &[u8] = b"volatile-checkpoint/private";

fn read_volatile(path: &std::path::Path) -> std::io::Result<Option<PersistedVolatile>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}
