//! The captures' retention (card 699578cb): the one owner that frees capture bytes when the volume
//! holding them is under pressure. It has no budget of its own (disk relief asks it by its volume's
//! pressure, `paging::pool::ResourcePool::root`): asked for bytes, it removes closed generations
//! oldest first across every owner, and never a generation an open log is appending to. A generation's
//! index goes before its frames, so a removal cut short leaves frames no reader lists, never an index
//! pointing at nothing.

use std::path::{Path, PathBuf};

use continuum_kernel::paging::pool::{ResourcePool, ResourcePoolEntry};
use continuum_kernel::system_resources::disk_reporters::ClassWriter;

use continuum_base::time::EpochMs;

use crate::capture_log;

#[cfg(test)]
thread_local! {
    /// Have another pool's roll land between this thread's next eviction's first look and its own roll.
    static ANOTHER_ROLL_FIRST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Run once just before this thread's next roll: a writer appending between a sweep and the roll.
    static BEFORE_ROLL: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = std::cell::RefCell::new(None);
}

/// How much of one owner's history is its measured need, never offered under pressure (ONE-BUDGET.md: a claim's floor
/// is the need its consumer measured).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Horizon {
    pub owner: uuid::Uuid,
    pub need: Need,
}

/// The two shapes of a reader's need, each counted from what a generation's index already holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Its newest generations until they hold this many records. A decider's is two for each decision it is judged
    /// over (an issue and an outcome); records, never bytes, because each generation's index counts them exactly.
    Records(u64),
    /// Every generation holding a record said within this many ms of now: a reader of windows over time (the run
    /// account compares a deploy with the build before it, across the restart between them).
    WithinMs(u64),
}

/// The captures held in one disk class, freed oldest first under pressure, past each owner's horizon.
pub struct CapturesPool {
    class: ClassWriter,
    /// The owners whose newest history is kept whatever is asked (none for prompt captures).
    keep: Vec<Horizon>,
    /// Each closed generation's newest record time, by its frames file and the index length it was read at: a
    /// generation takes no records once closed, so under permanent pressure each pass stats its files and reads an
    /// index only when it grew, never the whole history again.
    newest: parking_lot::Mutex<std::collections::HashMap<PathBuf, (u64, u64)>>,
}

/// What the horizons protect: generations by their frames file, and whole owners whose generations did not list (an
/// owner whose history cannot be listed is protected whole, never treated as holding nothing).
#[derive(Default)]
struct Protection {
    files: std::collections::HashSet<PathBuf>,
    unlisted: std::collections::HashSet<uuid::Uuid>,
}

impl Protection {
    fn covers(&self, gen: &Generation) -> bool {
        self.files.contains(&gen.frames) || self.unlisted.contains(&gen.owner)
    }
}

/// One closed generation that may be removed: its files, their bytes and when it was last written.
struct Closed {
    index: PathBuf,
    frames: PathBuf,
    index_bytes: u64,
    frames_bytes: u64,
    modified: std::time::SystemTime,
    /// Its owner's newest generation: emptied, never removed, so the owner's next opens at a higher
    /// number. A number reused after eviction would let a stored cursor, or an index that already read
    /// that generation's first entries, point into different records.
    newest: bool,
    /// Its owner's class writer and its number: what empties the newest in place, through the class.
    scoped: ClassWriter,
    generation: u64,
}

/// When a generation's newest record was said.
#[derive(Clone, Copy)]
enum Newest {
    At(u64),
    /// It holds no record (emptied under pressure, or opened and never written).
    Empty,
    /// Its index did not read: kept, never assumed old.
    Unread,
}


/// One generation of one owner, as the class holds it now.
struct Generation {
    owner: uuid::Uuid,
    index: PathBuf,
    frames: PathBuf,
    /// Its owner's newest generation.
    newest: bool,
    scoped: ClassWriter,
    number: u64,
}

/// A file's bytes; `None` for one already gone.
fn size(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|m| m.len())
}

impl CapturesPool {
    pub fn new(class: &ClassWriter) -> Self {
        Self { class: class.clone(), keep: Vec::new(), newest: Default::default() }
    }

    /// A pool that keeps each of `keep`'s owners' horizons: under any pressure, only history past them is offered.
    pub fn keeping(class: &ClassWriter, keep: &[Horizon]) -> Self {
        Self { class: class.clone(), keep: keep.to_vec(), newest: Default::default() }
    }

    /// Every generation of every owner, live ones included.
    fn generations(&self) -> Vec<Generation> {
        let owners = self.class.owners().unwrap_or_default(); // unwrap_or_default: an unreadable class root holds nothing this pool can free
        owners
            .into_iter()
            .flat_map(|owner| {
                let scoped = self.class.owned_by(owner);
                let gens = capture_log::generations(&scoped).unwrap_or_default(); // unwrap_or_default: an unreadable owner holds nothing this pool can free
                let newest = gens.last().copied();
                gens.into_iter()
                    .filter_map(move |number| {
                        let index = scoped.path(Path::new(&format!("{number:016}.index"))).ok()?;
                        let frames = scoped.path(Path::new(&format!("{number:016}.frames"))).ok()?;
                        Some(Generation { owner, index, frames, newest: Some(number) == newest, scoped: scoped.clone(), number })
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// The generations each horizon keeps, newest back: until they hold its records, or any that holds a record said
    /// within its span of `now` (every generation is looked at: no order between generations is assumed). A
    /// generation whose count or times cannot be read is kept (a need not measured is never assumed away).
    fn kept(&self, now: u64) -> Protection {
        let mut kept = Protection::default();
        for horizon in &self.keep {
            let scoped = self.class.owned_by(horizon.owner);
            let gens = match capture_log::generations(&scoped) {
                Ok(gens) => gens,
                Err(_) => {
                    kept.unlisted.insert(horizon.owner); // fail closed: nothing of an owner whose history did not list is offered
                    continue;
                }
            };
            let mut held = 0u64;
            for generation in gens.into_iter().rev() {
                let keep = match horizon.need {
                    Need::Records(records) if held >= records => break,
                    Need::Records(records) => {
                        held += capture_log::entry_count(&scoped, generation).map_or(records, u64::from); // map_or: an unreadable count holds the horizon
                        true
                    }
                    Need::WithinMs(span) => match self.newest_at(&scoped, generation) {
                        Newest::Empty => false, // an emptied generation holds nothing to keep
                        Newest::At(at) => at.saturating_add(span) >= now,
                        Newest::Unread => true,
                    },
                };
                if keep {
                    match scoped.path(Path::new(&format!("{generation:016}.frames"))) {
                        Ok(frames) => {
                            kept.files.insert(frames);
                        }
                        Err(_) => {
                            kept.unlisted.insert(horizon.owner); // a kept generation with no path: its owner is kept whole
                        }
                    }
                }
            }
        }
        kept
    }

    /// The latest time any of a generation's records says, over every entry (records need not arrive in time order).
    /// Read once per index length: a stat when nothing changed.
    fn newest_at(&self, scoped: &ClassWriter, generation: u64) -> Newest {
        let (Ok(frames), Ok(index)) = (scoped.path(Path::new(&format!("{generation:016}.frames"))), scoped.path(Path::new(&format!("{generation:016}.index")))) else {
            return Newest::Unread;
        };
        let Some(length) = size(&index) else { return Newest::Unread };
        if length == 0 {
            return Newest::Empty;
        }
        if let Some(&(read_at, at)) = self.newest.lock().get(&frames) {
            if read_at == length {
                return Newest::At(at);
            }
        }
        match capture_log::entries(scoped, generation) {
            Ok(entries) => match entries.iter().map(|entry| entry.captured_at_ms).max() {
                Some(at) => {
                    self.newest.lock().insert(frames, (length, at));
                    Newest::At(at)
                }
                None => Newest::Empty,
            },
            Err(_) => Newest::Unread,
        }
    }

    /// The closed generations past every horizon, oldest written first. The closed set is frozen FIRST and the
    /// horizons are read after it: a closed generation never takes another record, so its protection read after it
    /// closed is final, while a snapshot taken before a roll could miss records the writer appended before closing it.
    fn closed(&self) -> Vec<Closed> {
        let frozen: Vec<Generation> = self.generations().into_iter().filter(|gen| !capture_log::is_live(&gen.frames)).collect();
        let kept = self.kept(EpochMs::now().millis());
        let mut closed: Vec<Closed> = frozen
            .into_iter()
            .filter(|gen| !kept.covers(gen))
            .filter_map(|gen| {
                let modified = std::fs::metadata(&gen.frames).and_then(|m| m.modified()).ok()?;
                let (index_bytes, frames_bytes) = (size(&gen.index)?, size(&gen.frames)?);
                // an emptied newest holds nothing to free
                (index_bytes + frames_bytes > 0).then_some(Closed { index_bytes, frames_bytes, index: gen.index, frames: gen.frames, modified, newest: gen.newest, scoped: gen.scoped, generation: gen.number })
            })
            .collect();
        closed.sort_by(|a, b| a.modified.cmp(&b.modified).then_with(|| a.frames.cmp(&b.frames))); // equal times: the lower generation first
        closed
    }
}

impl ResourcePool for CapturesPool {
    fn root(&self) -> Option<PathBuf> {
        Some(self.class.dir())
    }

    fn tier_name(&self) -> &str {
        self.class.class()
    }

    /// No budget of its own: relief asks it by its volume's pressure.
    fn capacity_bytes(&self) -> u64 {
        0
    }

    /// What relief can take: every byte past the horizons, live generations included (a roll closes them). The
    /// history a reader needs is not offered, so relief never weighs this pool by bytes it will not give.
    fn usage_bytes(&self) -> u64 {
        let kept = self.kept(EpochMs::now().millis());
        self.generations().iter().filter(|gen| !kept.covers(gen)).flat_map(|gen| [size(&gen.index), size(&gen.frames)]).flatten().sum()
    }

    fn evict_at_least(&self, want_bytes: u64) -> u64 {
        let freed = self.evict_closed(want_bytes, 0);
        if freed >= want_bytes {
            return freed;
        }
        // not enough closed history: close the open generations past every horizon, so a running writer's own history
        // becomes evictable too (Codex on #6236). Only their owners roll: a roll that closes only kept history frees
        // nothing and leaves a new generation behind on every pass, and a protected writer is never rolled for nothing
        let kept = self.kept(EpochMs::now().millis());
        let eligible: std::collections::HashSet<uuid::Uuid> = self.generations().into_iter().filter(|gen| capture_log::is_live(&gen.frames) && !kept.covers(gen)).map(|gen| gen.owner).collect();
        #[cfg(test)]
        if ANOTHER_ROLL_FIRST.with(|first| first.replace(false)) {
            capture_log::roll_open(); // a concurrent pool's roll, landing between this pool's two looks
        }
        #[cfg(test)]
        if let Some(append) = BEFORE_ROLL.with(|hook| hook.borrow_mut().take()) {
            append();
        }
        let rolled = if eligible.is_empty() { 0 } else { capture_log::roll_owners(&self.class, &eligible) };
        // swept again, on a freshly frozen set with the horizons read after it: whatever a roll (this one or a
        // concurrent pool's) closed is weighed with every record it took before closing
        let freed = self.evict_closed(want_bytes, freed);
        let kept = self.kept(EpochMs::now().millis());
        let protected: u64 = self.generations().iter().filter(|gen| kept.covers(gen)).flat_map(|gen| [size(&gen.index), size(&gen.frames)]).flatten().sum();
        continuum_base::probe!(class = "capture.retention.short", class_name = %self.class.class(), want_bytes, freed, rolled = rolled as u64, protected,
            "relief asked more than this class holds past its readers' horizons: it gave what was past them and kept the rest");
        freed
    }

    fn snapshot(&self) -> Vec<ResourcePoolEntry> {
        Vec::new()
    }
}

impl CapturesPool {
    /// Remove closed generations past every horizon, oldest first, until `want_bytes` (counting `freed` already) are free.
    fn evict_closed(&self, want_bytes: u64, mut freed: u64) -> u64 {
        for gen in self.closed() {
            if freed >= want_bytes {
                break;
            }
            if capture_log::is_live(&gen.frames) {
                continue; // a generation is never reopened once closed; checked again at the moment of removal all the same
            }
            // the index first: a removal cut short leaves frames no reader lists. The owner's newest is
            // emptied in place instead, so its number is never reused.
            let let_go = |path: &Path, suffix: &str| if gen.newest { gen.scoped.replace(Path::new(&format!("{:016}.{suffix}", gen.generation)), b"") } else { std::fs::remove_file(path) };
            if let_go(&gen.index, "index").is_err() {
                continue;
            }
            freed = freed.saturating_add(gen.index_bytes);
            match let_go(&gen.frames, "frames") {
                Ok(()) => freed = freed.saturating_add(gen.frames_bytes),
                // its index is gone, so no reader lists these frames, but their bytes are still held
                Err(error) => continuum_base::probe!(class = "capture.generation.frames_kept", frames = %gen.frames.display(), error = %error,
                    "a capture generation's index was removed but its frames file was not: unlisted bytes remain"),
            }
            self.newest.lock().remove(&gen.frames); // a removed or emptied generation's read time is forgotten with it
            continuum_base::probe!(class = "capture.generation.evicted", frames = %gen.frames.display(), bytes = gen.index_bytes + gen.frames_bytes,
                "a closed capture generation was removed under disk pressure, oldest first");
        }
        freed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture_log::CaptureLog;
    use crate::frame::FrameKind;
    use continuum_kernel::system_resources::disk_reporters::TrackedDir;

    // what this catches (the M5, 2026-11-29 04:47Z: relief asked 143.9 GB of a volume that could not reach its warning
    // line, and took the whole 108,943-byte decision log): a pool asked more than it can ever give, handing over the
    // history its consumer needs to be judged. A decider with a horizon of 5 records and four closed generations of 2
    // records each, beside an owner with no horizon: relief at an impossible target removes the decider's history past
    // its horizon (the oldest generation) and keeps the newest three (6 records), and removes all of the other owner's.
    #[test]
    fn relief_at_any_pressure_keeps_each_horizon_and_takes_only_what_is_past_it() {
        let dir = tempfile::tempdir().expect("test: dir");
        let class = TrackedDir::new("decisions-pool-test", dir.path().to_path_buf()).writer();
        let (decider, other) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        for owner in [decider, other] {
            for _ in 0..4 {
                let mut closed = CaptureLog::open(class.owned_by(owner)).expect("test: open");
                for at in 0..2 {
                    closed.append(FrameKind::DecisionIssued, &("r",), &[&[7u8; 256]], at).expect("test: append");
                }
            }
        }
        let pool = CapturesPool::keeping(&class, &[Horizon { owner: decider, need: Need::Records(5) }]);
        pool.evict_at_least(u64::MAX);
        let kept = |owner| capture_log::generations(&class.owned_by(owner)).expect("test: generations");
        assert_eq!(kept(decider), vec![1, 2, 3], "the decider keeps its newest generations until they hold its 5 records");
        let other_left: u64 = kept(other).iter().map(|g| u64::from(capture_log::entry_count(&class.owned_by(other), *g).expect("test: count"))).sum();
        assert_eq!(other_left, 0, "an owner with no horizon keeps nothing under pressure (its newest is emptied, never renumbered)");
    }

    // what this catches (the M5, 2026-12-23: relief asked 154,708,960,106 bytes on every pass and emptied the run
    // account's log each time, 2,664 generations all empty but the open one, so no window across a deploy compared): a
    // reader's time horizon given away to a want its bytes could never meet; a restart losing the window the build
    // before it measured; a pool weighed by bytes it will not give; and a class holding only kept history giving any.
    #[test]
    fn repeated_pressure_keeps_the_accounts_window_across_a_restart_and_takes_only_what_is_past_it() {
        use crate::capture_log::{CaptureRecord, OpenLogs};
        let dir = tempfile::tempdir().expect("test: dir");
        let class = TrackedDir::new("account-pool-test", dir.path().to_path_buf()).writer();
        let (account, other) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let (now, hour) = (EpochMs::now().millis(), 3_600_000);
        let record = |owner, at| CaptureRecord { owner, origin: crate::origin::Origin::Node, kind: FrameKind::AccountRecord, header: vec![0x90], runs: vec![std::sync::Arc::from(&[7u8; 256][..])], captured_at_ms: at };
        let times = |owner| {
            let mut said = Vec::new();
            for generation in capture_log::generations(&class.owned_by(owner)).expect("test: generations") {
                said.extend(capture_log::entries(&class.owned_by(owner), generation).expect("test: entries").iter().map(|e| e.captured_at_ms));
            }
            said
        };
        // two processes before this one: the oldest said a record 3 h ago (past the 2 h horizon), the build before
        // said one 1 h ago beside another owner's record; each stopped, closing its generations
        OpenLogs::default().append(&class, &record(account, now - 3 * hour)).expect("test: the oldest process");
        {
            let before = OpenLogs::default();
            before.append(&class, &record(account, now - hour)).expect("test: the build before");
            before.append(&class, &record(other, now - hour)).expect("test: the build before");
        }
        let pool = CapturesPool::keeping(&class, &[Horizon { owner: account, need: Need::WithinMs(2 * hour) }]);
        let everything = CapturesPool::new(&class);
        // this process records and relief asks the impossible, pass after pass
        let after = OpenLogs::default();
        for _ in 0..5 {
            after.append(&class, &record(account, now)).expect("test: this process");
            after.append(&class, &record(other, now)).expect("test: this process");
            pool.evict_at_least(u64::MAX);
        }
        assert_eq!(times(account), vec![now - hour, now, now, now, now, now], "the account keeps every record within its horizon, the build before's included, and only that");
        assert_eq!(times(other), vec![now; 5], "an owner with no horizon gives all its closed history: only its open generation is left");
        assert!(pool.usage_bytes() > 0 && pool.usage_bytes() < everything.usage_bytes(), "the pool offers the other owner's bytes and none of the account's");
        drop(after);
        let kept_only = tempfile::tempdir().expect("test: dir");
        let kept_class = TrackedDir::new("account-pool-kept-test", kept_only.path().to_path_buf()).writer();
        OpenLogs::default().append(&kept_class, &record(account, now)).expect("test: a recent record");
        let kept_pool = CapturesPool::keeping(&kept_class, &[Horizon { owner: account, need: Need::WithinMs(2 * hour) }]);
        assert_eq!((kept_pool.usage_bytes(), kept_pool.evict_at_least(u64::MAX)), (0, 0), "a class holding only kept history offers and gives nothing");
    }

    // what this catches (Codex on #6521): protection read once before a roll and reused after it. A protected writer's
    // open generation, old when relief first looked, takes a fresh record, the roll closes it, and a sweep weighing it
    // by the earlier look removes the fresh record. Also a generation whose records arrived out of time order judged
    // by its last entry instead of its newest.
    #[test]
    fn a_record_appended_before_the_roll_is_protected_in_the_sweep_after_it() {
        use crate::capture_log::{CaptureRecord, OpenLogs};
        let dir = tempfile::tempdir().expect("test: dir");
        let class = TrackedDir::new("account-pool-late-test", dir.path().to_path_buf()).writer();
        let (account, reordered) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let (now, hour) = (EpochMs::now().millis(), 3_600_000);
        let record = move |owner, at| CaptureRecord { owner, origin: crate::origin::Origin::Node, kind: FrameKind::AccountRecord, header: vec![0x90], runs: vec![std::sync::Arc::from(&[7u8; 256][..])], captured_at_ms: at };
        let times = |owner| {
            let mut said = Vec::new();
            for generation in capture_log::generations(&class.owned_by(owner)).expect("test: generations") {
                said.extend(capture_log::entries(&class.owned_by(owner), generation).expect("test: entries").iter().map(|e| e.captured_at_ms));
            }
            said
        };
        {
            let closed = OpenLogs::default();
            closed.append(&class, &record(reordered, now)).expect("test: the newer record first");
            closed.append(&class, &record(reordered, now - 3 * hour)).expect("test: then an older one");
        }
        let logs = OpenLogs::shared();
        logs.append(&class, &record(account, now - 3 * hour)).expect("test: an old record in the open generation");
        let (late, late_class) = (std::sync::Arc::clone(&logs), class.clone());
        BEFORE_ROLL.with(|hook| *hook.borrow_mut() = Some(Box::new(move || late.append(&late_class, &record(account, now)).expect("test: the late record"))));
        let within = Need::WithinMs(2 * hour);
        CapturesPool::keeping(&class, &[Horizon { owner: account, need: within }, Horizon { owner: reordered, need: within }]).evict_at_least(u64::MAX);
        assert!(times(account).contains(&now), "the record appended before the roll survives the sweep after it");
        assert_eq!(times(reordered), vec![now, now - 3 * hour], "a generation is judged by its newest record, wherever it sits in the index");
    }

    // what this catches (Codex on #6521): a protected owner whose generations did not list read as holding nothing, so
    // its frozen files were offered; and that fail-closed widening to an owner whose history did list and is eligible.
    #[test]
    fn an_unlisted_owner_is_protected_whole_and_an_eligible_owner_is_not() {
        let dir = tempfile::tempdir().expect("test: dir");
        let class = TrackedDir::new("protection-test", dir.path().to_path_buf()).writer();
        let (unlisted, eligible) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let gen = |owner, number: u64| Generation {
            owner,
            index: dir.path().join(format!("{owner}/{number:016}.index")),
            frames: dir.path().join(format!("{owner}/{number:016}.frames")),
            newest: false,
            scoped: class.owned_by(owner),
            number,
        };
        let protection = Protection { files: std::collections::HashSet::new(), unlisted: std::iter::once(unlisted).collect() };
        assert!(protection.covers(&gen(unlisted, 0)) && protection.covers(&gen(unlisted, 7)), "every generation of an owner that did not list is kept");
        assert!(!protection.covers(&gen(eligible, 0)), "an owner that listed and holds nothing kept stays reclaimable");
    }

    // what this catches: retention that deletes the generation a live log is still appending to (its
    // frames would vanish beneath the sink), that frees the newest history before the oldest, or that
    // reports bytes it did not free.
    #[test]
    fn eviction_frees_closed_generations_oldest_first_and_never_a_live_one() {
        let dir = tempfile::tempdir().expect("test: dir");
        let class = TrackedDir::new("captures-pool-test", dir.path().to_path_buf()).writer();
        let owner = uuid::Uuid::new_v4();
        for _ in 0..2 {
            let mut closed = CaptureLog::open(class.owned_by(owner)).expect("test: open");
            closed.append(FrameKind::Submitted, &("r",), &[&[7u8; 1024]], 1).expect("test: append");
        } // generations 0 and 1, both closed
        let mut live = CaptureLog::open(class.owned_by(owner)).expect("test: live");
        live.append(FrameKind::Submitted, &("r",), &[&[7u8; 1024]], 2).expect("test: append");

        let pool = CapturesPool::new(&TrackedDir::new("captures-pool-test", dir.path().to_path_buf()).writer());
        let before = pool.usage_bytes();
        let freed = pool.evict_at_least(1);
        assert!(freed > 0, "asked for bytes, it frees a closed generation");
        let left = capture_log::generations(&class.owned_by(owner)).expect("test: generations");
        assert_eq!(left, vec![1, 2], "the oldest closed generation went first");
        assert_eq!(pool.usage_bytes(), before - freed, "it frees exactly what it reports");

        pool.evict_at_least(u64::MAX);
        let left = capture_log::generations(&class.owned_by(owner)).expect("test: generations");
        assert_eq!(left, vec![2], "however much is asked, the live generation stays");
        drop(live);
    }

    // what this catches (Codex on #6236): two pools on two roots under pressure at once: the first's
    // roll closes every registered log, the second's own roll then closes none, and the second frees
    // nothing though its root's history just became reclaimable.
    #[test]
    fn a_pool_reclaims_history_another_pools_roll_closed() {
        let dir = tempfile::tempdir().expect("test: dir");
        let class = TrackedDir::new("captures-pool-concurrent-test", dir.path().to_path_buf()).writer();
        let owner = uuid::Uuid::new_v4();
        let logs = crate::capture_log::OpenLogs::shared();
        let record = crate::capture_log::CaptureRecord { owner, origin: crate::origin::Origin::Node, kind: FrameKind::Submitted, header: vec![0x90], runs: vec![std::sync::Arc::from(&[7u8; 1024][..])], captured_at_ms: 1 };
        logs.append(&class, &record).expect("test: a record");

        let pool = CapturesPool::new(&TrackedDir::new("captures-pool-concurrent-test", dir.path().to_path_buf()).writer());
        ANOTHER_ROLL_FIRST.with(|first| first.set(true)); // its first look finds the log open; the other roll lands next
        assert!(pool.evict_at_least(u64::MAX) > 1024, "this root's history, closed by the other roll, is still reclaimed");
    }

    // what this catches (Codex on #6236): a playback that has already read an owner's calls and,
    // after eviction emptied or removed their generations under pressure, keeps listing them (its
    // index kept the read count and places of history that is gone).
    #[test]
    fn a_warmed_playback_sees_eviction_on_its_next_page() {
        use crate::prompt_capture::{FramePromptCaptureSink, PromptCall, PromptCaptureSink};
        let dir = tempfile::tempdir().expect("test: dir");
        let persona = uuid::Uuid::new_v4();
        let sink = FramePromptCaptureSink::at(dir.path(), persona);
        let call = PromptCall { keep: continuum_engine::inference::lived::Keep::Whole, request_id: continuum_engine::ai::RequestId::mint(), persona_id: persona, room_id: uuid::Uuid::new_v4(), cycle_id: Some(1), context_window: Some(8192), cause: "synthetic", cause_root: None, replay_of: None, thread: None, terms: crate::call_frames::CapturedTerms { think: continuum_engine::ai::types::Think::ModelDefault, after: None } };
        let request = continuum_engine::ai::types::TextGenerationRequest::mint(Vec::new());
        let token = sink.submitted(&call, &request).expect("test: submitted");
        sink.terminal(token, crate::call_frames::CallStatus::Completed, None, None, 1);

        let playback = crate::call_playback::Playback::at(dir.path(), persona);
        let ten = std::num::NonZeroUsize::new(10).expect("ten");
        assert_eq!(playback.page(None, false, ten).expect("test: page").entries.len(), 1, "warmed: it has read the call");
        assert!(CapturesPool::new(&crate::capture::fixture_class(dir.path())).evict_at_least(u64::MAX) > 0, "pressure took it");
        let after = playback.page(None, false, ten).expect("test: the next page reads");
        assert!(after.entries.is_empty() && after.issues.is_empty(), "the next page lists nothing gone: {after:?}");
    }

    // what this catches (Codex on #6236): a long-running node that can never reclaim its own capture
    // history, because the writer holds every owner's generation open for its whole life and the pool
    // skips every open generation; and a writer that cannot record again after a roll.
    #[test]
    fn under_pressure_a_running_writers_own_history_is_reclaimed_and_it_keeps_recording() {
        let dir = tempfile::tempdir().expect("test: dir");
        let class = TrackedDir::new("captures-pool-roll-test", dir.path().to_path_buf()).writer();
        let owner = uuid::Uuid::new_v4();
        let logs = crate::capture_log::OpenLogs::shared();
        let record = || crate::capture_log::CaptureRecord { owner, origin: crate::origin::Origin::Node, kind: FrameKind::Submitted, header: vec![0x90], runs: vec![std::sync::Arc::from(&[7u8; 1024][..])], captured_at_ms: 1 };
        logs.append(&class, &record()).expect("test: the running writer's first record");

        let pool = CapturesPool::new(&TrackedDir::new("captures-pool-roll-test", dir.path().to_path_buf()).writer());
        assert!(pool.evict_at_least(u64::MAX) > 1024, "the writer's own open generation rolled and was reclaimed");
        assert_eq!(capture_log::generations(&class.owned_by(owner)).expect("test: generations"), vec![0], "its bytes are gone; its number stays, emptied, so it is never reused");

        logs.append(&class, &record()).expect("test: the writer records again after the roll");
        assert_eq!(capture_log::generations(&class.owned_by(owner)).expect("test: generations"), vec![0, 1], "into its next generation, the emptied one keeping its number");
    }
}
