//! The pools another process drains (`FreesBy::Drain`), apart from relief: airc's drain of finished cards takes
//! minutes and was asked inside relief's one pass, so the next pass waited for it whatever the volume did (the M5,
//! 2026-12-17: 1,113 s of 31 minutes in 4 drains that freed nothing).
//!
//! It watches what relief says. A pass that came up short starts each drain on that volume, off this worker and each
//! on its own, so no drain holds back relief or another drain. A drain then rests in proportion to what it took
//! ([`paced_delay`]): its answer changes when a card finishes, which nothing here can see, so its own cost paces it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use continuum_flow::dataflow::Snapshot;
use continuum_flow::Qos;
use continuum_sage::component::{Component, Ctx, Key, Wiring};

use super::{drive_holding, DriveInfo, Relief, Volumes, DISK, POOLS, RELIEF};
use crate::paging::pool::{FreesBy, ResourcePool};
use crate::runtime::daemon::paced_delay;
use crate::system_resources::disk_pressure::DiskPressureLevel;

pub(super) enum Heard {
    Disk(Arc<Volumes>),
    Relieved(Arc<Vec<Relief>>),
    /// A drain ended; the pool is named by its root, the directory it drains.
    Drained { pool: PathBuf, gave: u64, took: Duration },
    Rested { pool: PathBuf },
}

impl From<Snapshot<Volumes>> for Heard {
    fn from(snapshot: Snapshot<Volumes>) -> Self {
        Heard::Disk(snapshot.value)
    }
}

impl From<Snapshot<Vec<Relief>>> for Heard {
    fn from(snapshot: Snapshot<Vec<Relief>>) -> Self {
        Heard::Relieved(snapshot.value)
    }
}

/// What a pool's drain is doing; a pool (by its root) not in the map is ready to start.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Doing {
    Draining,
    Resting,
}

#[derive(Default)]
pub(super) struct Drains {
    drives: Vec<DriveInfo>,
    /// Per volume, what relief's last pass left to find.
    short: HashMap<PathBuf, u64>,
    doing: HashMap<PathBuf, Doing>,
}

impl Component for Drains {
    type Input = Heard;
    const NAME: &'static str = "disk-drains";
    const QOS: Qos = Qos::Utility;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.watch::<Volumes>(DISK, Key::ONE);
        wiring.watch::<Vec<Relief>>(RELIEF, Key::ONE);
    }

    async fn handle(&mut self, heard: Heard, ctx: &mut Ctx<Self>) {
        match heard {
            Heard::Disk(volumes) => {
                self.drives.clone_from(&volumes.0);
                // a volume no longer pressured needs no drain, whatever the last pass on it was short of
                let drives = &self.drives;
                self.short.retain(|mount, _| drives.iter().any(|drive| drive.mount == *mount && pressured(drive)));
            }
            Heard::Relieved(reliefs) => {
                for relief in reliefs.iter() {
                    match relief.room.wish.checked_sub(relief.freed) {
                        Some(left) if left > 0 => self.short.insert(relief.mount.clone(), left),
                        Some(_) | None => self.short.remove(&relief.mount),
                    };
                }
                self.start(ctx);
            }
            Heard::Drained { pool, gave, took } => {
                continuum_base::probe!(class = "disk.drain", pool = %pool.display(), gave, took_ms = took.as_millis() as u64, "a drain another process runs finished");
                // its entry was made when the drain started: it rests in place
                if let Some(doing) = self.doing.get_mut(&pool) {
                    *doing = Doing::Resting;
                }
                ctx.after(Key::of(uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, pool.as_os_str().as_encoded_bytes())), paced_delay(Duration::ZERO, took), Heard::Rested { pool });
            }
            Heard::Rested { pool } => {
                self.doing.remove(&pool);
                self.start(ctx);
            }
        }
    }
}

impl Drains {
    fn start(&mut self, ctx: &mut Ctx<Self>) {
        let pools: Vec<Arc<dyn ResourcePool>> = POOLS.read().iter().filter(|pool| pool.frees_by() == FreesBy::Drain).cloned().collect();
        for pool in pools {
            let Some(root) = pool.root() else { continue };
            let Some(want) = self.wanted(&root) else { continue };
            self.doing.insert(root.clone(), Doing::Draining); // cold: once per drain started, minutes apart
            ctx.off(
                move || {
                    let began = Instant::now();
                    (pool.evict_at_least(want), began.elapsed())
                },
                move |(gave, took)| Heard::Drained { pool: root, gave, took },
            );
        }
    }

    /// What the pool at `root` is wanted for: nothing while it drains or rests, or its volume is short of nothing.
    fn wanted(&self, root: &Path) -> Option<u64> {
        if self.doing.contains_key(root) {
            return None;
        }
        self.short.get(&drive_holding(&self.drives, root)?.mount).copied()
    }
}

fn pressured(drive: &DriveInfo) -> bool {
    let used = drive.total_bytes.saturating_sub(drive.available_bytes) as f64;
    drive.total_bytes > 0 && used / drive.total_bytes as f64 >= DiskPressureLevel::HIGH_AT
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_resources::drives::{DriveKind, DriveRole};

    // what this catches: a drain started while it already runs or rests, or for a volume relief already brought
    // back: the loop that ran airc's drain 4 times in 31 minutes for nothing (the M5, 2026-12-17).
    #[test]
    fn a_drain_is_wanted_only_while_its_volume_is_short_and_it_is_neither_draining_nor_resting() {
        let root = Path::new("/home/.airc/worktrees");
        let mut drains = Drains {
            drives: vec![DriveInfo { mount: "/".into(), total_bytes: 1_000, available_bytes: 80, role: DriveRole::System, kind: DriveKind::Flash }],
            ..Drains::default()
        };
        let another = Path::new("/home/.cache/another");
        assert_eq!(drains.wanted(root), None, "no pass came up short");
        drains.short.insert("/".into(), 120);
        assert_eq!(drains.wanted(root), Some(120));
        for doing in [Doing::Draining, Doing::Resting] {
            drains.doing.insert(root.to_path_buf(), doing);
            assert_eq!(drains.wanted(root), None);
            assert_eq!(drains.wanted(another), Some(120), "one drain never holds back another");
        }
    }
}
