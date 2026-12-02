/// `cp --reflink=auto` clones on btrfs/XFS and copies elsewhere.
pub(super) fn command(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<std::process::Command> {
    let mut command = std::process::Command::new("cp");
    command.args(["--reflink=auto", "-R"]).arg(from).arg(to);
    Ok(command)
}
