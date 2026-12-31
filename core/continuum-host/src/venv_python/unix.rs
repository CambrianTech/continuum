//! Unix spelling: uv places the interpreter at `bin/python` (the versioned `python3` symlink
//! sits beside it; a caller that needs exactly one asks for it explicitly — this adapter owns
//! only "where the venv's interpreter is", not which name within it).
pub const INTERPRETER_SUBPATH: &str = "bin/python";