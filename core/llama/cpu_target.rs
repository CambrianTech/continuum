//! CPU instruction contract for binaries distributed beyond their build host.

pub const PORTABLE_ENV: &str = "CONTINUUM_PORTABLE_CPU";

// GGML_NATIVE=OFF alone enables AVX2 by default, and a reused CMake cache may
// still contain AVX512 options from a native build. Explicitly overwrite every
// optional x86 extension. SSE2 is the x86_64 target baseline; no newer CPU floor
// is implied by the hardware on which CI happens to execute.
const X86_EXTENSIONS: &[&str] = &[
    "GGML_SSE42",
    "GGML_AVX",
    "GGML_AVX2",
    "GGML_AVX_VNNI",
    "GGML_BMI2",
    "GGML_FMA",
    "GGML_F16C",
    "GGML_AVX512",
    "GGML_AVX512_VBMI",
    "GGML_AVX512_VNNI",
    "GGML_AVX512_BF16",
    "GGML_AMX_TILE",
    "GGML_AMX_INT8",
    "GGML_AMX_BF16",
];

// The fork's static CPU variants (ggml-cpu/cmake/static-variants.cmake): one binary carries the
// SSE2 baseline and an AVX2 build of the CPU kernels and runs the best this CPU supports. On an
// i7-8850H the AVX2 kernels prefill 11-14x and generate 3.4-3.9x faster than SSE2 alone (2026-12-22).
// The fork partial-links them with ld64, so a published macOS x86_64 build carries them; any
// other build says OFF, which also clears a variant list a reused CMake cache still holds.
const STATIC_VARIANTS: &str = "GGML_CPU_STATIC_VARIANTS";
const MACOS_X86_VARIANTS: &str = "x64;haswell";

pub fn definitions(os: &str, arch: &str, portable: bool) -> Vec<(&'static str, &'static str)> {
    if arch != "x86_64" {
        return Vec::new();
    }
    if !portable {
        // Switching the same Cargo/CMake output back to a local build must not
        // inherit portable mode's disabled host probing.
        return vec![("GGML_NATIVE", "ON"), (STATIC_VARIANTS, "OFF")];
    }
    let variants = if os == "macos" { MACOS_X86_VARIANTS } else { "OFF" };
    std::iter::once(("GGML_NATIVE", "OFF"))
        .chain(X86_EXTENSIONS.iter().map(|name| (*name, "OFF")))
        .chain(std::iter::once((STATIC_VARIANTS, variants)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    // what this catches: a published x86 build that inherits a native cache (AVX-512 crashed a
    // Windows host, #4870), a macOS x86 build that ships only SSE2 kernels, and a non-macOS or
    // local build that keeps a variant list it cannot link.
    #[test]
    fn portable_target_overrides_a_previous_native_cache_and_carries_variants_only_on_macos() {
        let publisher = include_str!("../../.github/workflows/core-binaries.yml");
        assert!(publisher.contains(&format!("{PORTABLE_ENV}: \"1\"")));
        for os in ["macos", "windows", "linux"] {
            let mut cache: BTreeMap<_, _> = X86_EXTENSIONS.iter().map(|key| (*key, "ON")).collect();
            cache.insert("GGML_NATIVE", "ON");
            cache.insert("GGML_CUDA", "ON");
            cache.insert(STATIC_VARIANTS, MACOS_X86_VARIANTS);
            cache.extend(definitions(os, "x86_64", true));
            assert_eq!(cache["GGML_NATIVE"], "OFF", "{os}");
            for extension in X86_EXTENSIONS {
                assert_eq!(cache[extension], "OFF", "{os} {extension}");
            }
            assert_eq!(cache["GGML_CUDA"], "ON", "{os}");
            let expected = if os == "macos" { MACOS_X86_VARIANTS } else { "OFF" };
            assert_eq!(cache[STATIC_VARIANTS], expected, "{os}");
            cache.extend(definitions(os, "x86_64", false));
            assert_eq!(cache["GGML_NATIVE"], "ON", "{os}");
            assert_eq!(cache[STATIC_VARIANTS], "OFF", "{os}");
        }
        assert!(definitions("macos", "aarch64", true).is_empty());
    }

    // what this catches: the Windows engine publisher (win-engine.ps1) accepts only -DGGML_*=OFF
    // definitions, so the policy it reads must never hand it a variant list.
    #[test]
    fn the_windows_engine_policy_is_all_off() {
        for (name, value) in definitions("windows", "x86_64", true) {
            assert!(name.starts_with("GGML_") && value == "OFF", "{name}={value}");
        }
    }
}
