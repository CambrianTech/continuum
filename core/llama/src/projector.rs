//! A projector's facts from its file alone: what one image costs a describe, before any text model
//! is loaded or a lane is spawned.
use std::ffi::{c_char, CString};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

extern "C" {
    fn continuum_projector_image_max_tokens(mmproj: *const c_char) -> i32;
}

/// Why a projector's image bound could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProjectorRefused {
    /// The path is not UTF-8 or holds a NUL byte, so mtmd cannot open it.
    #[error("projector path {0:?} is not UTF-8 without NUL")]
    Path(PathBuf),
    /// mtmd could not read a vision encoder from the file.
    #[error("projector {0:?} has no readable vision encoder")]
    NoVision(PathBuf),
}

/// The most tokens one image becomes under `mmproj`: the bound mtmd applies to every image it
/// encodes, from the projector's metadata (or its type's rule when the metadata names none).
pub fn image_max_tokens(mmproj: &Path) -> Result<NonZeroU32, ProjectorRefused> {
    let refused = || ProjectorRefused::Path(mmproj.to_path_buf());
    let path = CString::new(mmproj.to_str().ok_or_else(refused)?).map_err(|_| refused())?;
    // SAFETY: a NUL-terminated path the call only reads; the boundary catches every C++ exception.
    let tokens = unsafe { continuum_projector_image_max_tokens(path.as_ptr()) };
    u32::try_from(tokens).ok().and_then(NonZeroU32::new).ok_or_else(|| ProjectorRefused::NoVision(mmproj.to_path_buf()))
}
