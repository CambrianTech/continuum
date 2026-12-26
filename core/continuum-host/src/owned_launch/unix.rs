//! Unix: the child of this process, in its group, ended when its owner lets it go, its outputs redirected when the caller names files.

use std::io;
use std::process::{Child, Command, ExitStatus, Stdio};

use tokio::signal::unix::{signal, SignalKind};

use super::Outputs;

pub(super) struct Tree(Child);

impl Tree {
    pub(super) fn id(&self) -> u32 {
        self.0.id()
    }

    pub(super) async fn wait(mut self) -> io::Result<ExitStatus> {
        let mut ended = signal(SignalKind::child())?; // heard from before the first look, so no exit falls between them
        loop {
            if let Some(status) = self.0.try_wait()? {
                return Ok(status);
            }
            ended.recv().await;
        }
    }
}

/// A child is this process's until it is waited for, so its id names no other process here.
impl Drop for Tree {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(Some(_))) {
            return; // it ended by itself
        }
        match self.0.kill().and_then(|()| self.0.wait()) {
            Ok(_) => {}
            Err(why) => eprintln!("a launched process ({}) could not be ended with its owner: {why}", self.0.id()),
        }
    }
}

pub(super) fn launch(command: &mut Command, outputs: Outputs) -> io::Result<Tree> {
    if let Outputs::Files { stdout, stderr } = outputs {
        command.stdout(Stdio::from(stdout)).stderr(Stdio::from(stderr));
    }
    command.stdin(Stdio::null()).spawn().map(Tree)
}

#[cfg(test)]
mod tests {
    use super::super::{launch, Outputs};
    use std::process::Command;

    // what this catches (card dd66e5e0): a launch whose named log is not where its output goes, or whose
    // exit is not the child's, so a failed build reads as passed or leaves nothing to read.
    #[tokio::test]
    async fn a_launch_writes_to_the_files_it_is_given_and_reports_its_exit() {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let log = dir.path().join("build.log");
        let stdout = std::fs::File::create(&log).expect("test: log");
        let stderr = stdout.try_clone().expect("test: shared log");
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "echo out; echo err >&2; exit 3"]);
        let status = launch(&mut command, Outputs::Files { stdout, stderr }).expect("test: launched").wait().await.expect("test: exited");
        assert_eq!(status.code(), Some(3), "the child's own exit");
        assert_eq!(std::fs::read_to_string(&log).expect("test: read"), "out\nerr\n", "both outputs in the log");
    }
}
