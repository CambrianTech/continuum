/// `cp -c` clones through clonefile(2).
pub(super) fn command(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<std::process::Command> {
    let mut command = std::process::Command::new("cp");
    command.arg("-cR").arg(from).arg(to);
    Ok(command)
}
