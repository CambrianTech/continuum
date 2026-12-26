//! The bridge as this core's own process: the program beside this one, started when something first needs it, connecting
//! back (`continuum_host::own_helper`), and gone when its connection is.
//!
//! One bridge belongs to one core. A deploy that replaces the core therefore replaces the bridge, from the same build,
//! with nothing told to stop or restart it; before this a bridge of an older build could outlive two cores (the 5090,
//! 2026-12-26, card 4f5d3eb3).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use continuum_host::own_helper::{self, Secret, Unstarted};
use continuum_host::owned_launch::Outputs;

use super::one_start::Owned;
use super::{Changed, Connection};

/// Why there is no bridge to connect to.
#[derive(Debug, thiserror::Error)]
pub(super) enum NoBridge {
    #[error("where this core runs from is unknown: {0}")]
    Placeless(#[source] std::io::Error),
    #[error("{0}")]
    Homeless(String),
    #[error("no livekit-bridge beside this core: {} is not there", .0.display())]
    Absent(PathBuf),
    #[error(transparent)]
    Unstarted(#[from] Unstarted),
    #[error("the bridge's owner could not run: {0}")]
    Owner(#[source] std::io::Error),
    #[error("the last call ended before the bridge connected, so its start was given up")]
    GivenUp,
    #[error("the bridge ended before it answered anything: it is started again when a call begins or ends")]
    Unanswering,
    #[error("the bridge's owner ended before it said what came of the start")]
    OwnerGone,
    #[error("the bridge's stream: {0}")]
    Stream(#[source] std::io::Error),
}

/// The bridge's program: beside this one, as every install and build places it.
fn beside(core: &Path) -> Result<PathBuf, NoBridge> {
    let program = core.with_file_name(format!("livekit-bridge{}", std::env::consts::EXE_SUFFIX));
    if program.is_file() { Ok(program) } else { Err(NoBridge::Absent(program)) }
}

/// Start the bridge on a thread that owns it for as long as it runs, and tell `owned` what came of that: connected, or
/// why not. Given up before it connects, the bridge is ended.
pub(super) fn start(owned: Owned, changed: Arc<Changed>) -> Result<(), NoBridge> {
    std::thread::Builder::new()
        .name("livekit-bridge-owner".into())
        .spawn(move || match place() {
            Ok(Place { program, sockets }) => own(&program, &sockets, owned, changed),
            Err(why) => {
                owned.tell(Err(why));
            }
        })
        .map_err(NoBridge::Owner)?;
    Ok(())
}

/// Where a bridge is started from, and where it connects back.
struct Place {
    program: PathBuf,
    sockets: PathBuf,
}

fn place() -> Result<Place, NoBridge> {
    let core = std::env::current_exe().map_err(NoBridge::Placeless)?;
    let home = continuum_base::home::continuum_home().map_err(NoBridge::Homeless)?;
    Ok(Place { program: beside(&core)?, sockets: home.join("sockets") })
}

/// The owner's thread: start it, hand its connection over, and hear its end. What it writes goes where the core's own
/// output goes.
fn own(program: &Path, sockets: &Path, mut owned: Owned, changed: Arc<Changed>) {
    let began = std::time::Instant::now();
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(why) => {
            owned.tell(Err(NoBridge::Owner(why)));
            return;
        }
    };
    let secret = Secret([uuid::Uuid::new_v4().into_bytes(), uuid::Uuid::new_v4().into_bytes()]); // 244 bits from the OS
    runtime.block_on(async {
        let started = tokio::select! {
            _ = &mut owned.given_up => Err(NoBridge::GivenUp),
            started = own_helper::start(program, Outputs::Inherited, sockets, secret) => started.map_err(NoBridge::from),
        };
        let connect_ms = began.elapsed().as_millis() as u64;
        match started {
            Ok(helper) => {
                let opened = Connection::open(helper.stream, Arc::clone(&changed)).map_err(NoBridge::Stream);
                if owned.tell(opened) {
                    changed.say(); // the bridge behind a new connection is in no room: every wanted one is owed on it
                }
                let exit = helper.ended.await;
                continuum_base::probe!(class = "live.bridge.ended", exit = ?exit, connect_ms, ran_ms = began.elapsed().as_millis() as u64,
                    "this core's bridge has ended; the next command that needs one starts another");
            }
            Err(why) => {
                owned.tell(Err(why)); // whoever asked for it says why there is none
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a core that starts some other build's bridge, or says nothing of why it has none.
    #[test]
    fn the_bridge_is_the_one_beside_the_core() {
        let slot = tempfile::tempdir().expect("test: a dir");
        let core = slot.path().join("continuum-core-server");
        let bridge = slot.path().join(format!("livekit-bridge{}", std::env::consts::EXE_SUFFIX));
        assert!(matches!(beside(&core), Err(NoBridge::Absent(at)) if at == bridge));
        std::fs::write(&bridge, b"").expect("test: written");
        assert_eq!(beside(&core).expect("test: there"), bridge);
    }
}
