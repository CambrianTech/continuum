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
    /// Her mind cycle's memory, sealed in this checkpoint: which one and its generation.
    mind: Option<(u64, u64)>,
    acting_card: Option<Uuid>,
    handoff: Option<crate::cognition::handoff::Handoff>,
}

/// The mark of each persona's last written checkpoint, one row per resident.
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
    mind: Option<&super::super::working_memory::WorkingMemory>,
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
        .unanswered_claim()
        .or_else(|| acting_card_of(persona_id));
    let mark = Mark {
        instance: wm.instance_id(),
        generation,
        mind: mind.map(|mind| (mind.instance_id(), mind.checkpoint_generation())),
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
    let part = snapshot.split_private(|room| crate::cognition::mind_room::is_private_room(persona_id, room));
    let part = match (part, mind.map(|mind| mind.snapshot()).filter(|mind| !mind.holds_nothing())) {
        (Some(part), Some(mind)) => Some(part.with_mind(mind)),
        (None, Some(mind)) => Some(crate::cognition::working_memory::PrivatePart::of_mind(mind)),
        (part, None) => part,
    };
    if let Some(part) = part {
        let plain = part.encode().map_err(std::io::Error::other)?; // sealed at once: never on disk plain
        let sealed = crate::cognition::mind_seal::seal(persona_id, PRIVATE_BINDING, &plain)?;
        snapshot.sealed_private = Some(crate::cognition::working_memory::SealedPrivate(sealed));
    }
    let persisted = PersistedVolatile { wm: snapshot, mind: None };
    let bytes = encode_checkpoint(&persisted)?;
    let before = match handles::listed(&path)? {
        Some(listed) => listed,
        // No list yet: the checkpoint on disk names its own handles (none when there is none, or it was older).
        None => match take_current(persona_id, &path)? {
            Some(old) => named_handles(&old),
            None => std::collections::HashSet::new(),
        },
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

/// Write the handle list beside a checkpoint that has none (her first save named no handle), from the checkpoint's
/// own handles, under the lock its saves take; a checkpoint of an older format is removed and protects nothing.
/// Installed into the result store at boot (`checkpoint_handles::list_with`), which calls it the first time
/// eviction meets such a checkpoint, including a dormant persona's.
pub(super) fn list_unlisted_checkpoint(path: &std::path::Path) -> std::io::Result<()> {
    let _lock = checkpoint_adoption::lock_checkpoint(path, true)?;
    if handles::listed(path)?.is_some() {
        return Ok(()); // a save listed it while this waited for the lock
    }
    let Some(persona_id) = persona_of(path) else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{} is not under a persona directory", path.display())));
    };
    let Some(old) = take_current(persona_id, path)? else { return Ok(()) }; // gone, or older and removed: it protects nothing
    let named = named_handles(&old);
    handles::write(path, &named)?;
    Ok(())
}

/// Load the previous life's volatile tier under the same owner lock as saves
/// and adoption. An absent checkpoint, or one of an older format (removed), permits a fresh resident;
/// inability to read or decode one of this format must reach the registration caller.
pub(super) fn load_volatile(persona_id: Uuid) -> std::io::Result<Option<PersistedVolatile>> {
    let path = volatile_path(persona_id)?;
    let _lock = checkpoint_adoption::lock_checkpoint(&path, true)?;
    let Some(mut persisted) = take_current(persona_id, &path)? else {
        return Ok(None);
    };
    // Her private part, opened under her seal and put back where it was taken from. A part that will
    // not open or decode refuses the restore: her memory is never restored without it.
    if let Some(sealed) = persisted.wm.sealed_private.take() {
        let plain = crate::cognition::mind_seal::open(persona_id, PRIVATE_BINDING, &sealed.0)?;
        let mut part = crate::cognition::working_memory::PrivatePart::decode(&plain, &persisted.wm.build_sha)?;
        persisted.mind = part.take_mind();
        persisted.wm.merge_private(part);
    }
    // What stood aside at an earlier load returns once this build reads it; what still does not is said by its count
    // alone, since a reason would quote her.
    for (memory, wm) in [("live", Some(&mut persisted.wm)), ("mind", persisted.mind.as_mut())] {
        let Some(wm) = wm else { continue };
        let before = wm.unread.len();
        wm.rejoin();
        if before > 0 {
            continuum_base::probe!(
                class = "persona.volatile.unread",
                persona = %persona_id,
                memory = memory,
                unread = wm.unread.len(),
                returned = before - wm.unread.len(),
                "entries of her checkpoint this build cannot read are kept as written, and the rest of her memory restored"
            );
        }
    }
    Ok(Some(persisted))
}

/// Delete the sidecar files beside checkpoint `name` in `dir` (`<checkpoint>.private.<sha256>`), which only
/// checkpoints of an older format named.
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

/// Her checkpoint's format. A field of what it holds changing its saved type bumps it; a checkpoint of another
/// format is removed at its next read and she starts without it (Joel 2026-12-10: "There is no legacy").
/// 2: request ids are their 16 bytes in her sealed private part (991b6e3082, 2234fddb76), and no sidecar.
pub(super) const FORMAT: u32 = 2;

/// Her checkpoint as written: its format beside what it holds.
#[derive(serde::Serialize)]
struct Stamped<'a> {
    format: u32,
    #[serde(flatten)]
    checkpoint: &'a PersistedVolatile,
}

/// The format a checkpoint names; absent on one written before formats.
#[derive(serde::Deserialize)]
struct Stamp {
    format: Option<u32>,
}

/// Her checkpoint's bytes: the one encoder, so every writer (tests included) stamps the format.
pub(super) fn encode_checkpoint(checkpoint: &PersistedVolatile) -> std::io::Result<Vec<u8>> {
    Ok(serde_json::to_vec(&Stamped { format: FORMAT, checkpoint })?) // file on disk: her checkpoint, read back at her next spawn
}

/// The persona whose directory holds `checkpoint` (`personas/<id>/volatile.json`).
fn persona_of(checkpoint: &std::path::Path) -> Option<Uuid> {
    checkpoint.parent()?.file_name()?.to_str()?.parse().ok()
}

/// Her checkpoint when it is of this format. Absent: `None`. Of another format: removed, with the handle list and
/// sidecars beside it, and `None`, so she starts without it. Called under the checkpoint lock. Unreadable bytes
/// of this format refuse.
fn take_current(persona_id: Uuid, path: &std::path::Path) -> std::io::Result<Option<PersistedVolatile>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let found = match decode_checkpoint(&bytes)? {
        Decoded::Current(persisted) => return Ok(Some(persisted)),
        Decoded::Other(found) => found,
    };
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{} names no checkpoint file", path.display())));
    };
    std::fs::remove_file(path)?;
    handles::clear(path)?;
    remove_orphan_sidecars(dir, name)?;
    continuum_base::probe!(
        class = "persona.volatile.older_removed",
        persona = %persona_id,
        found = ?found,
        format = FORMAT,
        "her checkpoint was of another format: removed, she starts without it"
    );
    Ok(None)
}

/// A checkpoint's bytes, decoded when they are of this format.
pub(super) enum Decoded {
    Current(PersistedVolatile),
    /// The format it names; `None` when written before formats.
    Other(Option<u32>),
}

/// The one decoder of her checkpoint's bytes (load and offline adoption).
pub(super) fn decode_checkpoint(bytes: &[u8]) -> std::io::Result<Decoded> {
    let stamp: Stamp = serde_json::from_slice(bytes).map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?; // disk boundary: her checkpoint's format
    if stamp.format != Some(FORMAT) {
        return Ok(Decoded::Other(stamp.format));
    }
    crate::cognition::working_memory::read_checkpoint(bytes).map(Decoded::Current)
}
