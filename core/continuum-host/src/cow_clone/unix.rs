#[cfg(target_os = "macos")]
pub fn cp_args() -> &'static [&'static str] {
    &["-cR"]
}

#[cfg(not(target_os = "macos"))]
pub fn cp_args() -> &'static [&'static str] {
    &["--reflink=auto", "-R"]
}
