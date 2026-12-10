//! MoltenVK runtime availability on macOS.
//!
//! On Apple Silicon, Metal is the native GPU path (always available when
//! `metal` feature is enabled). On Intel Macs, Vulkan support comes from
//! MoltenVK — a static dylib installed to `~/.continuum/tools/moltenvk/`.
//!
//! This module provides `available()` which checks that:
//! 1. The MoltenVK dylib exists at the known install path
//! 2. It can be loaded by the dynamic linker (dlopen probe)
//!
//! Used as a registration gate in `backend_init.rs`: if unavailable, Vulkan
//! is not registered and inference falls back to Metal (on Apple Silicon) or
//! CPU (if even Metal is absent).

use std::ffi::CString;
use std::os::raw::{c_char, c_int, c_void};
use std::path::Path;

// ── libc FFI for dlopen/dlsym/dlclose ────────────────────────────────────────

#[link(name = "c")]
extern "C" {
    #[allow(dead_code)]
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    #[allow(dead_code)]
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    #[allow(dead_code)]
    fn dlclose(handle: *mut c_void) -> c_int;
}

const RTLD_LAZY: c_int = 0x0001;

/// Check whether MoltenVK is available at runtime on this macOS.
///
/// Looks for `libMoltenVK.dylib` in the continuum tools directory, then probes
/// it with dlopen + a lightweight symbol check (vkEnumerateInstanceExtensionProperties)
/// to confirm it's actually loadable — not just present on disk.
///
/// Returns true if the dylib loads and exposes Vulkan entry points; false otherwise.
pub fn available() -> bool {
    #[cfg(not(target_os = "macos"))]
    {
        // MoltenVK is macOS-only; on other platforms this function should not be called.
        return false;
    }

    let moltenvk_path = continuum_moltenvk_dylib_path();
    if !Path::new(&moltenvk_path).is_file() {
        return false;
    }

    // Convert to C string for dlopen.
    let c_path = match CString::new(&*moltenvk_path) {
        Ok(s) => s,
        Err(_) => return false, // path contains NUL byte — invalid
    };

    unsafe {
        let handle = dlopen(c_path.as_ptr(), RTLD_LAZY);
        if handle.is_null() {
            return false;
        }

        // Check for a key Vulkan entry point to confirm the library is functional.
        // vkEnumerateInstanceExtensionProperties is present in every Vulkan 1.0+ runtime.
        let sym = dlsym(handle, b"vkEnumerateInstanceExtensionProperties\0".as_ptr() as *const c_char);
        dlclose(handle);

        !sym.is_null()
    }
}

/// Resolve the path to MoltenVK's libMoltenVK.dylib.
///
/// Follows the install-manifest.toml moltenvk module layout:
/// `~/.continuum/tools/moltenvk/MoltenVK.dylib` (strip-top-dir from the macOS zip).
fn continuum_moltenvk_dylib_path() -> String {
    let home = std::env::var("HOME").unwrap_or_else(|_| "~".to_string());
    format!("{home}/.continuum/tools/moltenvk/MoltenVK.dylib")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What this catches: MoltenVK path resolves to a valid string even when the
    /// file doesn't exist (the check should fail gracefully, not panic).
    #[test]
    fn moltenvk_path_is_valid_string() {
        let p = continuum_moltenvk_dylib_path();
        assert!(p.ends_with("MoltenVK.dylib"), "path={p}");
        // Should contain a valid home component.
        assert!(p.contains(".continuum/tools/moltenvk"));
    }

    /// What this catches: `available()` never panics, even when MoltenVK is absent.
    /// On a machine without MoltenVK installed (e.g., CI), it returns false cleanly.
    #[test]
    fn available_never_panics() {
        let _ = available(); // should not panic regardless of system state
    }
}
