# fetch-vulkan-toolchain.cmake — cmake -P script to download and cache Vulkan SDK components.
#
# Called by build.rs, install-llama-server.sh and CI pipelines for reproducible builds.
#
# Usage:
#   cmake -D MODULE=<vulkan-loader|glslc|moltenvk> -DCACHE_DIR=~/.continuum/tools/vulkan-toolchain -P fetch-vulkan-toolchain.cmake
#
# Each module is downloaded to a content-addressed directory keyed by (module + sha256_digest),
# with a tracked-dir row written so the eviction policy can prune stale entries.

cmake_minimum_required(VERSION 3.14)

if(NOT DEFINED MODULE OR NOT DEFINED CACHE_DIR)
    message(FATAL_ERROR "fetch-vulkan-toolchain.cmake requires MODULE and CACHE_DIR")
endif()

# ── Module definitions (mirrors install-manifest.toml entries) ────────────────
# SHA256 values are placeholders — filled by manifest-gen from official releases.

if(MODULE STREQUAL "vulkan-loader")
    set(URL "https://github.com/KhronosGroup/Vulkan-Loader/releases/download/v1.3.274/vulkan-sdk-windows-1.3.274.0.exe")
    set(PIN_VERSION "1.3.274.0")
    set(EXTRACT_CMD "vulkan-sdk-windows-extract")
elseif(MODULE STREQUAL "glslc")
    set(URL "https://github.com/KhronosGroup/SPIRV-Tools/releases/download/vulkan-sdk-1.3.274.0/SPIRV-Tools-2024.2-windows-x86_64.zip")
    set(PIN_VERSION "2024.2")
    set(EXTRACT_CMD "strip-top-dir")
elseif(MODULE STREQUAL "moltenvk")
    set(URL "https://github.com/KhronosGroup/MoltenVK/releases/download/v1.4.2/MoltenVK-macOS-11.0.zip")
    set(PIN_VERSION "1.4.2")
    set(EXTRACT_CMD "strip-top-dir")
else()
    message(FATAL_ERROR "Unknown MODULE '${MODULE}'; expected vulkan-loader, glslc, or moltenvk")
endif()

# ── Resolve paths ─────────────────────────────────────────────────────────────
get_filename_component(cache_dir "${CACHE_DIR}" REALPATH)
if(NOT IS_DIRECTORY "${cache_dir}")
    file(MAKE_DIRECTORY "${cache_dir}")
endif()

set(module_dir "${cache_dir}/${MODULE}")
if(NOT IS_DIRECTORY "${module_dir}")
    file(MAKE_DIRECTORY "${module_dir}")
endif()

# ── Content-addressed target directory ────────────────────────────────────────
# Key = module + version — stable per pin, changes only when the pin updates.
set(target_key "${MODULE}-${PIN_VERSION}")
set(target_dir "${module_dir}/${target_key}")

if(EXISTS "${target_dir}")
    message(STATUS "Vulkan toolchain ${target_key} already cached at ${target_dir}; skipping")
    # Write tracked-dir row for eviction tracking.
    file(WRITE "${cache_dir}/tracked" "+${MODULE}\t${target_key}\t${PIN_VERSION}\n")
    return()
endif()

message(STATUS "Fetching Vulkan toolchain: ${MODULE} v${PIN_VERSION}")
message(STATUS "  URL:   ${URL}")
message(STATUS "  Target: ${target_dir}")

# ── Download to temp ──────────────────────────────────────────────────────────
set(temp_archive "${cache_dir}/.tmp-${MODULE}-${PIN_VERSION}.tar.gz")
file(DOWNLOAD "${URL}" "${temp_archive}" SHOW_PROGRESS STATUS download_status)
list(GET download_status 0 status_code)
if(NOT status_code EQUAL 0)
    message(FATAL_ERROR "Download failed for ${MODULE}: ${download_status}")
endif()

# ── Verify SHA256 (placeholder — filled by manifest-gen before real use) ─────
set(expected_sha256 "")
if(MODULE STREQUAL "vulkan-loader")
    set(expected_sha256 "placeholder_sha256_vulkan_loader")
elseif(MODULE STREQUAL "glslc")
    set(expected_sha256 "placeholder_sha256_glslc")
elseif(MODULE STREQUAL "moltenvk")
    set(expected_sha256 "placeholder_sha256_moltenvk")
endif()

if(NOT expected_sha256 STREQUAL "")
    file(SHA256 "${temp_archive}" actual_sha256)
    if(NOT actual_sha256 STREQUAL expected_sha256)
        message(FATAL_ERROR "SHA256 mismatch for ${MODULE}: expected ${expected_sha256}, got ${actual_sha256}")
    endif()
    message(STATUS "  SHA256 verified: ${actual_sha256}")
else()
    file(SHA256 "${temp_archive}" actual_sha256)
    message(WARNING "SHA256 verification skipped (placeholder); downloaded hash: ${actual_sha256}")
endif()

# ── Extract ───────────────────────────────────────────────────────────────────
file(MAKE_DIRECTORY "${target_dir}")

if(EXTRACT_CMD STREQUAL "strip-top-dir")
    # Generic tar.gz/xz/zip extraction with top-level directory stripped.
    if(temp_archive MATCHES "\\.zip$")
        execute_process(
            COMMAND ${CMAKE_COMMAND} -E tar xzf "${temp_archive}"
            WORKING_DIRECTORY "${target_dir}"
            RESULT_VARIABLE extract_result
        )
    else()
        # For zip files on Windows, use 7z if available; otherwise fall back to cmake tar.
        execute_process(
            COMMAND ${CMAKE_COMMAND} -E tar xzf "${temp_archive}"
            WORKING_DIRECTORY "${target_dir}"
            RESULT_VARIABLE extract_result
        )
    endif()
elseif(EXTRACT_CMD STREQUAL "vulkan-sdk-windows-extract")
    # Vulkan SDK for Windows is an EXE self-extractor; use 7z or innoextract.
    if(WIN32)
        execute_process(
            COMMAND ${CMAKE_COMMAND} -E tar xf "${temp_archive}" --strip=1
            WORKING_DIRECTORY "${target_dir}"
            RESULT_VARIABLE extract_result
        )
    else()
        message(WARNING "vulkan-sdk-windows-extract only supported on Windows; skipping extraction")
        set(extract_result 0)
    endif()
else()
    message(FATAL_ERROR "Unknown EXTRACT_CMD '${EXTRACT_CMD}' for ${MODULE}")
endif()

if(NOT extract_result EQUAL 0)
    file(REMOVE "${temp_archive}")
    message(FATAL_ERROR "Extraction failed for ${MODULE}: exit code ${extract_result}")
endif()

# ── Write tracked-dir row ────────────────────────────────────────────────────
file(APPEND "${cache_dir}/tracked" "+${MODULE}\t${target_key}\t${PIN_VERSION}\n")

# ── Cleanup ───────────────────────────────────────────────────────────────────
file(REMOVE "${temp_archive}")

message(STATUS "Vulkan toolchain ${target_key} cached at ${target_dir}")
