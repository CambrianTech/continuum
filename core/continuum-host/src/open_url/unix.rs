use std::io;

pub(super) fn open_url(url: &str) -> io::Result<bool> {
    let program = match std::env::consts::OS {
        "macos" => "open",
        "linux" => "xdg-open",
        _ => return Ok(false),
    };
    std::process::Command::new(program).arg(url).status()?;
    Ok(true)
}
