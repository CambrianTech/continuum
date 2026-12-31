//! Windows spelling: uv places the interpreter at `Scripts\python.exe`. The forward-slash
//! form joins identically on Windows (PathBuf normalizes it) and keeps one literal shape
//! across both adapters.
pub const INTERPRETER_SUBPATH: &str = "Scripts/python.exe";