/// No tree clone on this OS yet.
pub(super) fn command(_from: &std::path::Path, _to: &std::path::Path) -> std::io::Result<std::process::Command> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}
