//! A node's durable ROOM DIRECTORY: every member this node has ever seen in each room, one
//! JSON file per room under `~/.continuum/state/`. Membership is durable, presence is live
//! (#258/#262): the presence emitter (`ipc::positron_presence`) folds live sightings in and
//! writes it back; a mind reads it to ask who exists and who is human. The store lives with
//! the mind that reads it, so the mind never reaches into the socket layer for a fact.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::path::PathBuf;

use continuum_positron::chat::RosterSlotView;
use uuid::Uuid;

/// On-disk room directory: every `RosterSlotView` this node has ever
/// projected for the room, keyed by member id. The sibling of the airc
/// attach-cursor file — node-local durable state under `~/.continuum/state/`.
fn directory_path(room_id: &Uuid) -> Option<PathBuf> {
    // The one continuum home (it honours $CONTINUUM_HOME and a test's own home), never a
    // hand-built ~/.continuum: none means no directory to read or write, said by the caller.
    continuum_kernel::paths::continuum_home()
        .ok()
        .map(|home| home.join("state").join(format!("room-directory-{room_id}.json")))
}

/// Every slot in EVERY room directory on this node — the scope-wide "who
/// exists" read `presence/directory` unions (duplicates across rooms
/// included; the caller merges by member id, newest sighting winning).
/// Files, not daemon paging: existence must survive restarts and benchmark
/// bursts, and the recent-events page provably doesn't (2026-08-31: a
/// 4000-event page during a solve burst hid every quiet peer).
pub fn scope_directory_slots() -> Vec<RosterSlotView> {
    directory_rooms().iter().flat_map(|room| load_directory(room).into_values()).collect()
}

/// Every room this node keeps a directory for: the rooms named by its `room-directory-<room>.json`
/// files (none when there is no continuum home or no state directory yet).
fn directory_rooms() -> Vec<Uuid> {
    let Some(state) = continuum_kernel::paths::continuum_home().ok().map(|home| home.join("state")) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&state) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let room = name.to_str()?.strip_prefix("room-directory-")?.strip_suffix(".json")?;
            Uuid::parse_str(room).ok()
        })
        .collect()
}

/// Who is human on this node, by room: each room's directory read once, at the first question, then
/// replaced by every write of that room by its one writer ([`persist_directory`]). An answer is never
/// older than the last write and no period decides when it is read again (before this, a 60 s memo:
/// a human who joined waited up to a minute to wake anyone). A work-holding citizen wakes for a human
/// line or an @mention, never for agent status traffic (2026-09-04: every agent line in #academy woke
/// all twelve holders, 8 work turns an hour), so every reader asks this one set.
static HUMANS: std::sync::LazyLock<parking_lot::RwLock<HashMap<Uuid, HashSet<Uuid>>>> =
    std::sync::LazyLock::new(|| parking_lot::RwLock::new(directory_rooms().into_iter().map(|room| (room, humans_in(load_directory(&room).values()))).collect()));

/// Moves each time the human set changes: a reader that memoizes per speaker keeps its answer while
/// this stands, so its memo and the set never disagree and its hot path takes no lock.
static HUMANS_REVISION: AtomicU64 = AtomicU64::new(0);

/// The members of a room's directory whose runtime is the interactive client (`SenderKind::from_runtime`).
fn humans_in<'a>(slots: impl Iterator<Item = &'a RosterSlotView>) -> HashSet<Uuid> {
    slots.filter(|s| matches!(s.kind, continuum_positron::SenderKind::Human)).map(|s| s.member_id).collect()
}

/// The human set's revision (see [`HUMANS_REVISION`]).
pub fn humans_revision() -> u64 {
    HUMANS_REVISION.load(Ordering::Acquire)
}

/// Is this peer a HUMAN on this node: a member some room's directory holds as the interactive client.
pub fn is_human_peer(peer: Uuid) -> bool {
    HUMANS.read().values().any(|humans| humans.contains(&peer))
}

pub fn load_directory(room_id: &Uuid) -> HashMap<Uuid, RosterSlotView> {
    let Some(path) = directory_path(room_id) else {
        return HashMap::new();
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return HashMap::new(); // first boot — honest empty, filled by the deep scan
    };
    match serde_json::from_slice::<Vec<RosterSlotView>>(&bytes) {
        Ok(slots) => slots.into_iter().map(|s| (s.member_id, s)).collect(),
        Err(err) => {
            tracing::warn!(%err, ?path, "room directory unreadable — starting fresh (will re-seed from the deep scan)");
            HashMap::new()
        }
    }
}

pub fn persist_directory(room_id: &Uuid, dir: &HashMap<Uuid, RosterSlotView>) {
    let humans = humans_in(dir.values());
    {
        let mut all = HUMANS.write();
        if all.get(room_id) != Some(&humans) {
            all.insert(*room_id, humans);
            HUMANS_REVISION.fetch_add(1, Ordering::Release);
        }
    }
    let Some(path) = directory_path(room_id) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut slots: Vec<&RosterSlotView> = dir.values().collect();
    slots.sort_by_key(|s| s.member_id); // deterministic file → clean diffs
    match serde_json::to_vec_pretty(&slots) {
        Ok(bytes) => {
            if let Err(err) = continuum_host::durable::write_replace(&path, &bytes) {
                tracing::warn!(%err, ?path, "room directory persist failed — membership survives in memory only this session");
            }
        }
        Err(err) => tracing::warn!(%err, "room directory serialize failed"),
    }
}

