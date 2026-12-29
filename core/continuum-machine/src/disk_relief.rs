//! Disk relief: a SAGE component that gives a volume back its room when the volume is under pressure.
//!
//! The disk monitor publishes every poll's drives as one frame on the node's bus (`resources/disk`).
//! This component watches those frames. When a volume reaches High it asks the pools living on THAT
//! volume, the most to give first, for the bytes that bring it back below Warning, and publishes what
//! each gave (`resources/disk_relief`).
//!
//! It replaces asking pools by their own budgets (the broker's `relieve`): on the M5 (2026-11-22) the
//! volume sat at 92% while every pool read itself as under budget (the KV page store: own pressure 0.0,
//! volume 0.92), so nothing was asked, every five seconds, and 42 GB of finished worktrees and build
//! output stayed. A pool joins by being registered with the broker with a `root()`; the broker leaves
//! such pools to this component.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use continuum_sage::component::{node, Component, Ctx, Key, Owner, Source, Urgency, Wiring};
use continuum_flow::dataflow::{Publisher, Snapshot, TopicName};
use continuum_flow::Qos;

mod drains;
mod holder;
mod rank;
mod reach;

pub use holder::{Holder, Kept, Pinned, Stored};
pub use reach::{Ask, Held, Reach, Room};

use super::disk_pressure::DiskPressureLevel;
use super::drives::{drive_holding, DriveInfo};
use crate::paging::pool::{FreesBy, Recovery, ResourcePool};

/// Every drive, as the disk monitor measured it on one poll.
pub const DISK: TopicName = TopicName("resources/disk");
/// What one relief pass asked of each pool on a pressured volume, and what each gave.
pub const RELIEF: TopicName = TopicName("resources/disk_relief");

/// One poll's drives.
#[derive(Debug, Clone)]
pub struct Volumes(pub Vec<DriveInfo>);

/// One pressured volume's relief.
#[derive(Debug, Clone, PartialEq)]
pub struct Relief {
    pub mount: PathBuf,
    /// Its level, the bytes that take it out of High, and the bytes that take it below Warning.
    pub room: Room,
    /// Whether what this pass may ask keeps enough to take it out of High.
    pub reach: Reach,
    /// Each holder's entry dropped, in order.
    pub dropped: Vec<Ask>,
    /// Each pool asked, in order, what it kept and what it freed.
    pub asked: Vec<Ask>,
    /// Pools on the volume left alone: what they free cannot be made again, and the volume is not critical.
    pub spared: Vec<String>,
    pub freed: u64,
}

static POOLS: parking_lot::RwLock<Vec<Arc<dyn ResourcePool>>> = parking_lot::RwLock::new(Vec::new());
static HOLDERS: parking_lot::RwLock<Vec<Arc<dyn Holder>>> = parking_lot::RwLock::new(Vec::new());

/// A holder of bytes on a drive joins relief (a second one under its name replaces it).
pub fn hold(holder: Arc<dyn Holder>) {
    let mut holders = HOLDERS.write();
    holders.retain(|h| h.name() != holder.name());
    holders.push(holder);
}

/// A pool whose bytes live on a disk joins relief (a second registration under its name replaces it).
pub fn register(pool: Arc<dyn ResourcePool>) {
    let mut pools = POOLS.write();
    pools.retain(|p| p.tier_name() != pool.tier_name());
    pools.push(pool);
}

/// The relief each pressured volume in `drives` needs, asking `pools` (a whole model's worth of file
/// work: call it off the async runtime).
pub fn relieve(drives: &[DriveInfo], holders: &[Arc<dyn Holder>], pools: &[Arc<dyn ResourcePool>], now: u64) -> Vec<Relief> {
    let mut reliefs = Vec::new();
    for drive in drives {
        let Some(room) = Room::short_on(drive) else { continue };
        let on_volume = |path: &std::path::Path| drive_holding(drives, path).is_some_and(|holder| holder.mount == drive.mount);
        let (mut dropped, mut asked, mut spared) = (Vec::new(), Vec::new(), Vec::new());
        let mut freed = 0u64;
        // Every holder's entries on this volume, ranked together: the least worth leaves first, whoever keeps it.
        let entries: Vec<(usize, Stored)> = holders.iter().enumerate().flat_map(|(at, holder)| holder.stored().into_iter().map(move |stored| (at, stored))).collect();
        let ranked = rank::droppable(entries, now, on_volume);
        let mut held: u64 = ranked.iter().map(|entry| entry.stored.bytes).sum();
        for entry in ranked {
            if freed >= room.wish {
                break;
            }
            let holder = &holders[entry.holder];
            match holder.release(&entry.stored.key) {
                Ok(gave) => {
                    continuum_base::probe!(class = "disk.relief.dropped", holder = holder.name(), key = %entry.stored.key, gave, remake = ?entry.stored.remake, worth = entry.worth.0, "relief dropped the least worth entry on a pressured volume");
                    dropped.push(Ask { pool: holder.name().to_owned(), held: Held(entry.stored.bytes), gave });
                    freed = freed.saturating_add(gave);
                }
                Err(kept) => continuum_base::probe!(class = "disk.relief.kept", holder = holder.name(), key = %entry.stored.key, kept = ?kept, "a ranked entry stayed"),
            }
        }
        // Each pool on the volume, sized once. Remakeable bytes go first and toward the low water. Bytes that cannot
        // be made again are spared while the volume is only High, and at Critical are asked last, only for what
        // takes it out of High, and only when they can: a volume something else filled is no reason to lose a record.
        let sizing = std::time::Instant::now();
        type Sized<'p> = Vec<(u64, &'p Arc<dyn ResourcePool>)>;
        let (mut remade, mut records): (Sized<'_>, Sized<'_>) = pools
            .iter()
            .filter(|pool| pool.frees_by() == FreesBy::OwnFiles && pool.root().is_some_and(|root| on_volume(&root)))
            .map(|pool| (pool.usage_bytes(), pool))
            .partition(|(_, pool)| pool.recovery() == Recovery::Remade);
        // The most to give first: the fewest pools disturbed for the room.
        remade.sort_by_key(|(keeps, _)| std::cmp::Reverse(*keeps));
        records.sort_by_key(|(keeps, _)| std::cmp::Reverse(*keeps));
        continuum_base::probe!(class = "disk.relief.sized", mount = %drive.mount.display(), pools = (remade.len() + records.len()) as u64, took_ms = sizing.elapsed().as_millis() as u64, "relief read the size of every pool on a pressured volume");
        let mut ask = |sized: Sized<'_>, toward: u64, freed: &mut u64, held: &mut u64| {
            for (keeps, pool) in sized {
                *held = held.saturating_add(keeps);
                if *freed >= toward {
                    continue;
                }
                let asking = std::time::Instant::now();
                let gave = pool.evict_at_least(toward - *freed);
                continuum_base::probe!(class = "disk.relief.asked", pool = pool.tier_name(), gave = gave, took_ms = asking.elapsed().as_millis() as u64, "relief asked one pool for room");
                asked.push(Ask { pool: pool.tier_name().to_owned(), held: Held(keeps), gave });
                *freed = freed.saturating_add(gave);
            }
        };
        ask(remade, room.wish, &mut freed, &mut held);
        // Records leave only when they can take the volume out of High: asked for a need beyond everything they hold,
        // a record pool gives all of it and the level does not move (the M5, 2026-12-27: each stop wrote minds' K/V
        // out, the volume crossed Critical, and megabytes of captures went for a 51 GB need).
        let records_hold = records.iter().fold(0u64, |sum, (keeps, _)| sum.saturating_add(*keeps));
        if room.level == DiskPressureLevel::Critical && freed.saturating_add(records_hold) >= room.need {
            ask(records, room.need, &mut freed, &mut held);
        } else {
            spared.extend(records.into_iter().map(|(_, pool)| pool.tier_name().to_owned()));
        }
        reliefs.push(Relief { mount: drive.mount.clone(), room, reach: room.reach(Held(held)), dropped, asked, spared, freed });
    }
    reliefs
}

/// What wakes relief: a disk frame, or a pass it handed off coming back finished.
pub enum Frame {
    Disk(Arc<Volumes>),
    Relieved { reliefs: Vec<Relief>, available: HashMap<PathBuf, u64>, pools: Arc<[String]> },
}

impl From<Snapshot<Volumes>> for Frame {
    fn from(snapshot: Snapshot<Volumes>) -> Self {
        Frame::Disk(snapshot.value)
    }
}

struct DiskRelief {
    said: Publisher<Vec<Relief>>,
    /// Per volume, what the last pass that could not bring it back left: asked again only on news.
    spent: HashMap<PathBuf, Spent>,
    /// A pass is running off its worker; frames meanwhile coalesce to the newest.
    relieving: bool,
}

/// A pass that asked every pool on a volume and could not free what it wanted. Asking the same
/// pools again changes nothing until the volume loses more room (a pool grew) or the pools change
/// (the M5, 2026-11-23: a 24 s pass every frame, wanting 112 GB, freeing 0 to 1,791 bytes, because
/// 160 GB of card worktrees sit in no pool).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Spent {
    /// The volume's free bytes after that pass.
    available: u64,
    /// The pools it asked, by name.
    pools: Arc<[String]>,
}

impl Spent {
    /// News since this pass: the volume has less room now, or a different set of pools could help.
    fn moved(&self, drive: &DriveInfo, pools: &[String]) -> bool {
        drive.available_bytes < self.available || *self.pools != *pools
    }
}

impl Component for DiskRelief {
    type Input = Frame;
    const NAME: &'static str = "disk-relief";
    const QOS: Qos = Qos::Utility;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.watch::<Volumes>(DISK, Key::ONE);
    }

    async fn handle(&mut self, frame: Frame, ctx: &mut Ctx<Self>) {
        match frame {
            Frame::Disk(volumes) => self.frame(&volumes, ctx),
            Frame::Relieved { reliefs, available, pools } => self.relieved(reliefs, available, pools, ctx),
        }
    }
}

impl DiskRelief {
    /// A disk frame: hand a pass off when a volume is pressured and there is news on it. The pass
    /// walks pools on disk, so it never runs on relief's worker (`Ctx::off`).
    fn frame(&mut self, volumes: &Volumes, ctx: &mut Ctx<Self>) {
        if self.relieving {
            return;
        }
        let pools: Vec<Arc<dyn ResourcePool>> = POOLS.read().clone();
        let holders: Vec<Arc<dyn Holder>> = HOLDERS.read().clone();
        let names: Arc<[String]> = holders.iter().map(|holder| holder.name().to_owned()).chain(pools.iter().map(|pool| pool.tier_name().to_owned())).collect();
        // A volume under pressure, unless the last pass on it came up short and nothing moved since.
        let drives: Vec<DriveInfo> = volumes
            .0
            .iter()
            .filter(|d| {
                let used = d.total_bytes.saturating_sub(d.available_bytes) as f64;
                d.total_bytes > 0 && used / d.total_bytes as f64 >= DiskPressureLevel::HIGH_AT
            })
            .filter(|d| self.spent.get(&d.mount).is_none_or(|spent| spent.moved(d, &names)))
            .cloned()
            .collect();
        if drives.is_empty() {
            ctx.need(Urgency::Content);
            return;
        }
        ctx.need(Urgency::Urgent);
        self.relieving = true;
        let available: HashMap<PathBuf, u64> = drives.iter().map(|d| (d.mount.clone(), d.available_bytes)).collect();
        ctx.off(move || relieve(&drives, &holders, &pools, continuum_base::time::EpochMs::now().millis() / 1000), move |reliefs| Frame::Relieved { reliefs, available, pools: names });
    }

    /// A handed-off pass came back: say what it freed, and remember a volume it could not bring back.
    fn relieved(&mut self, reliefs: Vec<Relief>, available: HashMap<PathBuf, u64>, pools: Arc<[String]>, ctx: &mut Ctx<Self>) {
        self.relieving = false;
        for relief in &reliefs {
            continuum_base::probe!(
                class = "disk.relief",
                mount = %relief.mount.display(),
                level = ?relief.room.level,
                need = relief.room.need,
                wish = relief.room.wish,
                reach = ?relief.reach,
                freed = relief.freed,
                dropped = relief.dropped.len() as u64,
                asked = ?relief.asked,
                spared = ?relief.spared,
                "a pressured volume asked the pools on it for room"
            );
        }
        // Each volume the pass was handed: remembered when it came up short, forgotten when it did not.
        for (mount, before) in available {
            match reliefs.iter().find(|relief| relief.mount == mount) {
                Some(relief) if relief.freed < relief.room.wish => {
                    self.spent.insert(mount, Spent { available: before.saturating_add(relief.freed), pools: Arc::clone(&pools) });
                }
                // Brought back below High, or no longer pressured by the time it ran.
                _ => {
                    self.spent.remove(&mount);
                }
            }
        }
        ctx.publish(&mut self.said, reliefs);
        ctx.need(Urgency::Content);
    }
}

/// Start disk relief as one of the node's parts, at boot: it runs until the node's owner drops
/// (SAGE.md: a component's lifetime is owned by its node, never started by its first caller).
pub fn start_on(node: &mut Owner) {
    match node.bus().publisher::<Vec<Relief>>(RELIEF, Key::ONE) {
        Ok(said) => {
            node.start(DiskRelief { said, spent: HashMap::new(), relieving: false });
            node.start(drains::Drains::default());
        }
        Err(taken) => continuum_base::probe!(class = "disk.relief.not_started", topic = taken.0 .0, "disk relief's topic is claimed elsewhere; it does not run"),
    }
}

/// Where the disk monitor's polls are said: a publisher, not a task, claimed on first use.
static FRAMES: OnceLock<Option<parking_lot::Mutex<Source<Volumes>>>> = OnceLock::new();

/// The disk monitor's poll, said on the node's bus for relief to watch. Never waits.
pub fn frame(drives: Vec<DriveInfo>) {
    let Some(frames) = FRAMES.get_or_init(|| Source::on(node(), DISK, Key::ONE, "disk-monitor").ok().map(parking_lot::Mutex::new)) else {
        return;
    };
    frames.lock().say(Volumes(drives));
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::paging::pool::ResourcePoolEntry;
    use crate::system_resources::drives::{DriveKind, DriveRole};

    struct Pool {
        name: &'static str,
        root: PathBuf,
        bytes: AtomicU64,
        asked: AtomicU64,
        frees_by: FreesBy,
        recovery: Recovery,
    }

    impl ResourcePool for Pool {
        fn tier_name(&self) -> &str {
            self.name
        }
        // A generous budget, ten times what it holds: by its own pressure this pool never needs
        // relief (the M5's shape); only the volume's pressure asks it.
        fn capacity_bytes(&self) -> u64 {
            self.bytes.load(Ordering::Relaxed).saturating_mul(10)
        }
        fn usage_bytes(&self) -> u64 {
            self.bytes.load(Ordering::Relaxed)
        }
        fn evict_at_least(&self, want: u64) -> u64 {
            self.asked.store(want, Ordering::Relaxed);
            let gave = want.min(self.bytes.load(Ordering::Relaxed));
            self.bytes.fetch_sub(gave, Ordering::Relaxed);
            gave
        }
        fn snapshot(&self) -> Vec<ResourcePoolEntry> {
            Vec::new()
        }
        fn root(&self) -> Option<PathBuf> {
            Some(self.root.clone())
        }
        fn frees_by(&self) -> FreesBy {
            self.frees_by
        }
        fn recovery(&self) -> Recovery {
            self.recovery
        }
    }

    fn held(name: &'static str, root: &str, bytes: u64) -> Arc<Pool> {
        Arc::new(Pool { name, root: root.into(), bytes: AtomicU64::new(bytes), asked: AtomicU64::new(0), frees_by: FreesBy::OwnFiles, recovery: Recovery::Remade })
    }

    // what this catches: the M5 at 92% with every pool under its own budget and nothing asked
    // (2026-11-22). A volume at High asks the pools ON IT, the most to give first, for exactly the
    // bytes that bring it below Warning; a pool on another volume is not asked; a volume below High
    // asks nothing.
    #[test]
    fn a_volume_at_high_asks_the_pools_on_it_for_the_room_back_below_warning() {
        let drive = |mount: &str, total: u64, available: u64| DriveInfo { mount: mount.into(), total_bytes: total, available_bytes: available, role: DriveRole::System, kind: DriveKind::Flash };
        let drives = vec![drive("/", 1_000, 80), drive("/Volumes/cold", 1_000, 500)];
        let worktrees = held("worktrees", "/home/.continuum/worktrees", 150);
        let builds = held("build-output", "/home/.continuum/cache/cargo-target", 50);
        let archive = held("archive", "/Volumes/cold/models", 400);
        let pools: Vec<Arc<dyn ResourcePool>> = vec![builds.clone(), worktrees.clone(), archive.clone()];

        let reliefs = relieve(&drives, &[], &pools, 0);
        assert_eq!(reliefs.len(), 1, "only the pressured volume");
        let relief = &reliefs[0];
        assert_eq!(relief.room, Room { level: DiskPressureLevel::High, need: 21, wish: 121 }, "920 used: 21 back is 899, below High at 900; 121 back is 799, below Warning at 800");
        assert_eq!(relief.asked, vec![Ask { pool: "worktrees".to_owned(), held: Held(150), gave: 121 }], "the pool with the most gives first, and is enough");
        assert_eq!(relief.reach, Reach::Within);
        assert_eq!(builds.asked.load(Ordering::Relaxed), 0, "no pool is disturbed past the room needed");
        assert_eq!(archive.asked.load(Ordering::Relaxed), 0, "a pool on another volume is never asked");

        let short = held("worktrees", "/home/.continuum/worktrees", 100);
        let pools: Vec<Arc<dyn ResourcePool>> = vec![short.clone(), builds.clone()];
        let relief = &relieve(&drives, &[], &pools, 0)[0];
        assert_eq!(relief.asked, vec![Ask { pool: "worktrees".to_owned(), held: Held(100), gave: 100 }, Ask { pool: "build-output".to_owned(), held: Held(50), gave: 21 }], "the next pool gives the rest");
        assert_eq!(relief.freed, 121);

        assert!(relieve(&[drive("/", 1_000, 300)], &[], &pools, 0).is_empty(), "70% used asks nothing");
    }

    // what this catches (the M5 2026-12-11 and 2026-12-17): a drain that takes minutes asked inside relief's pass, so
    // every later pass waits for it. Relief asks only pools that delete their own files, and says what is still short.
    #[test]
    fn a_drain_is_never_asked_inside_a_relief_pass() {
        let drives = vec![DriveInfo { mount: "/".into(), total_bytes: 1_000, available_bytes: 80, role: DriveRole::System, kind: DriveKind::Flash }];
        let drain = Arc::new(Pool { name: "card-worktrees", root: "/home/.airc/worktrees".into(), bytes: AtomicU64::new(500), asked: AtomicU64::new(0), frees_by: FreesBy::Drain, recovery: Recovery::Remade });
        let builds = held("build-output", "/home/.continuum/cache/cargo-target", 50);
        let pools: Vec<Arc<dyn ResourcePool>> = vec![drain.clone(), builds];
        let relief = &relieve(&drives, &[], &pools, 0)[0];
        assert_eq!((relief.asked.as_slice(), relief.room.wish, relief.freed), ([Ask { pool: "build-output".to_owned(), held: Held(50), gave: 50 }].as_slice(), 121, 50));
        assert_eq!(drain.asked.load(Ordering::Relaxed), 0);
    }

    // what this catches: the M5's relief loop (2026-11-23): every frame a 24 s pass asked every pool,
    // wanted 112 GB and freed nothing, because the room was in no pool. A pass that came up short is
    // repeated only on news: the volume lost more room, or the pools changed.
    #[test]
    fn a_pass_that_came_up_short_waits_for_news() {
        let drive = |available: u64| DriveInfo { mount: "/".into(), total_bytes: 1_000, available_bytes: available, role: DriveRole::System, kind: DriveKind::Flash };
        let spent = Spent { available: 80, pools: Arc::from(["worktrees".to_owned()]) };
        let same = vec!["worktrees".to_owned()];
        assert!(!spent.moved(&drive(80), &same), "nothing changed: no new pass");
        assert!(!spent.moved(&drive(90), &same), "room came back by itself: still nothing to ask for");
        assert!(spent.moved(&drive(70), &same), "the volume lost more room: a pool grew, ask again");
        assert!(spent.moved(&drive(80), &["worktrees".to_owned(), "card-worktrees".to_owned()]), "a new pool can help: ask again");
    }

    // what this catches (the M5, 2026-12-23 07:35-08:29Z; the 5090 the same morning): a volume something else filled
    // took captured prompts and decision records. It wanted 124 GB, the pools could give 0.1 GB, and relief emptied
    // the record stores for 96 MB while the level never moved: 24 lesson reads then found no capture. A pool whose
    // bytes cannot be made again, or that has not said, is spared at High and named; the record says the need was
    // beyond what the pass could ask. At Critical it is asked, last, and only for what leaves High.
    #[test]
    fn a_record_is_spared_at_high_and_asked_last_at_critical_only_to_leave_high() {
        let drive = |available: u64| vec![DriveInfo { mount: "/".into(), total_bytes: 1_000, available_bytes: available, role: DriveRole::System, kind: DriveKind::Flash }];
        let kept = |name: &'static str, bytes: u64, recovery: Recovery| Arc::new(Pool { name, root: PathBuf::from("/home/.continuum").join(name), bytes: AtomicU64::new(bytes), asked: AtomicU64::new(0), frees_by: FreesBy::OwnFiles, recovery });
        let (captures, logs, builds) = (kept("captures", 300, Recovery::Record), kept("logs", 200, Recovery::Unknown), kept("builds", 5, Recovery::Remade));
        let pools: Vec<Arc<dyn ResourcePool>> = vec![captures.clone(), logs.clone(), builds.clone()];

        // High (920 used): only the build output is asked; 5 kept against a need of 21 is beyond reach.
        let high = relieve(&drive(80), &[], &pools, 0).remove(0);
        assert_eq!((high.asked.as_slice(), high.freed), ([Ask { pool: "builds".to_owned(), held: Held(5), gave: 5 }].as_slice(), 5));
        assert_eq!(high.spared, vec!["captures".to_owned(), "logs".to_owned()], "a record and an unsaid pool are both left alone, and named");
        assert_eq!(high.reach, Reach::Beyond { held: Held(5) }, "an unreachable target is said, apart from the level");
        assert_eq!((captures.bytes.load(Ordering::Relaxed), logs.bytes.load(Ordering::Relaxed)), (300, 200));

        // Critical (960 used, need 61, wish 161): records are asked after remakeable bytes, and for the need only.
        let critical = relieve(&drive(40), &[], &pools, 0).remove(0);
        assert_eq!(critical.room, Room { level: DiskPressureLevel::Critical, need: 61, wish: 161 });
        assert_eq!(critical.asked, vec![Ask { pool: "builds".to_owned(), held: Held(0), gave: 0 }, Ask { pool: "captures".to_owned(), held: Held(300), gave: 61 }], "the largest record gives what leaves High, not the 161 wished");
        assert_eq!((critical.reach, critical.spared.is_empty(), logs.asked.load(Ordering::Relaxed)), (Reach::Within, true, 0), "and no further record is disturbed");

        // Critical, and the records hold less than leaves High (regression for the M5, 2026-12-27 07:02Z and 07:36Z):
        // giving all of them would not move the level, so none is asked, and the record says the need was beyond reach.
        let (few, some) = (kept("captures", 30, Recovery::Record), kept("logs", 20, Recovery::Unknown));
        let short: Vec<Arc<dyn ResourcePool>> = vec![few.clone(), some.clone(), builds.clone()];
        let beyond = relieve(&drive(40), &[], &short, 0).remove(0);
        assert_eq!(beyond.spared, vec!["captures".to_owned(), "logs".to_owned()], "50 against a need of 61: spared and named");
        assert_eq!((few.bytes.load(Ordering::Relaxed), some.bytes.load(Ordering::Relaxed), few.asked.load(Ordering::Relaxed)), (30, 20, 0));
        assert_eq!(beyond.reach, Reach::Beyond { held: Held(0) }, "what the pass could ask held nothing");
    }
}
