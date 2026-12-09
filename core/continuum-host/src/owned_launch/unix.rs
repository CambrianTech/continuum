//! Unix: the child of this process, in its group, its outputs redirected when the caller names files.

use std::io;
use std::process::{Child, Command, ExitStatus, Stdio};

use super::Outputs;

pub(super) struct Tree(Child);

impl Tree {
    pub(super) fn id(&self) -> u32 {
        self.0.id()
    }

    pub(super) async fn wait(self) -> io::Result<ExitStatus> {
        let mut child = self.0;
        tokio::task::spawn_blocking(move || child.wait())
            .await
            .map_err(io::Error::other)?
    }
}

pub(super) fn launch(command: &mut Command, outputs: Outputs) -> io::Result<Tree> {
    if let Outputs::Files { stdout, stderr } = outputs {
        command
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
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
        let status = launch(&mut command, Outputs::Files { stdout, stderr })
            .expect("test: launched")
            .wait()
            .await
            .expect("test: exited");
        assert_eq!(status.code(), Some(3), "the child's own exit");
        assert_eq!(
            std::fs::read_to_string(&log).expect("test: read"),
            "out\nerr\n",
            "both outputs in the log"
        );
    }
}
