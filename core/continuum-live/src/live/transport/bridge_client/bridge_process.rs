//! The bridge as this core's own process: the program beside this one, started when something first needs it, connecting
//! back (`continuum_host::own_helper`), and gone when its connection is.
//!
//! One bridge belongs to one core. A deploy that replaces the core therefore replaces the bridge, from the same build,
//! with nothing told to stop or restart it; before this a bridge of an older build could outlive two cores (the 5090,
//! 2026-12-26, card 4f5d3eb3).

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use continuum_host::own_helper::{self, Secret, Stream, Unstarted};
use continuum_host::owned_launch::Outputs;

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
    #[error("the bridge's owner ended before it said what came of the start")]
    OwnerGone,
}

/// The bridge's program: beside this one, as every install and build places it.
fn beside(core: &Path) -> Result<PathBuf, NoBridge> {
    let program = core.with_file_name(format!("livekit-bridge{}", std::env::consts::EXE_SUFFIX));
    if program.is_file() { Ok(program) } else { Err(NoBridge::Absent(program)) }
}

/// Start the bridge and wait until it has connected, or cannot. Blocks its caller for that long, as a bridge command
/// does. The bridge's exit is heard on the thread that owns it, for as long as it runs.
pub(super) fn start() -> Result<Stream, NoBridge> {
    let core = std::env::current_exe().map_err(NoBridge::Placeless)?;
    let program = beside(&core)?;
    let home = continuum_base::home::continuum_home().map_err(NoBridge::Homeless)?;
    let (says, said) = mpsc::channel();
    std::thread::Builder::new()
        .name("livekit-bridge-owner".into())
        .spawn(move || own(&program, &home.join("sockets"), &says))
        .map_err(NoBridge::Owner)?;
    said.recv().map_err(|_owner_gone| NoBridge::OwnerGone)?
}

/// The owner's thread: start it, hand its stream over, and hear its end. What it writes goes where the core's own
/// output goes.
fn own(program: &Path, sockets: &Path, says: &mpsc::Sender<Result<Stream, NoBridge>>) {
    let began = std::time::Instant::now();
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(why) => return tell(says, Err(NoBridge::Owner(why))),
    };
    let secret = Secret([uuid::Uuid::new_v4().into_bytes(), uuid::Uuid::new_v4().into_bytes()]); // 244 bits from the OS
    runtime.block_on(async {
        match own_helper::start(&mut std::process::Command::new(program), Outputs::Inherit, sockets, secret).await {
            Ok(helper) => {
                continuum_base::probe!(class = "live.bridge.started", program = %program.display(), ms = began.elapsed().as_millis() as u64,
                    "this core's bridge has connected");
                tell(says, Ok(helper.stream));
                let exit = helper.ended.await;
                continuum_base::probe!(class = "live.bridge.ended", exit = ?exit, ran_ms = began.elapsed().as_millis() as u64,
                    "this core's bridge has ended; the next command that needs one starts another");
            }
            Err(why) => {
                continuum_base::probe!(class = "live.bridge.unstarted", program = %program.display(), why = %why, "no bridge: calls have no media");
                tell(says, Err(why.into()));
            }
        }
    });
}

fn tell(says: &mpsc::Sender<Result<Stream, NoBridge>>, what: Result<Stream, NoBridge>) {
    match says.send(what) {
        Ok(()) | Err(mpsc::SendError(_)) => {} // the caller waits until it is told, so it is gone only with the process
    }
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
