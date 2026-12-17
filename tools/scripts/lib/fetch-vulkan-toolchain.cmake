# Fetch Vulkan toolchain components (Khronos SDK, glslc, MoltenVK).
#
# Callable as: cmake -P fetch-vulkan-toolchain.cmake -D MODULE=<id> [-D DEST_DIR=<path>]
# where MODULE is one of: vulkan-loader, glslc, moltenvk
#
# Downloads are idempotent — if the target directory exists and contains a valid
# manifest with matching hashes, the fetch is skipped. On miss, downloads the
# archive, verifies SHA-256, extracts to DEST_DIR/<module>/<version>, and writes
# a manifest of all extracted files with their hashes for future validation.
#
# This script reads module configuration from install-manifest.toml (the ONE truth)
# and is called by build.rs, install-llama-server.sh and CI pipelines.

cmake_minimum_required(VERSION 3.14)

if(NOT DEFINED MODULE OR MODULE STREQUAL "")
    message(FATAL_ERROR "fetch-vulkan-toolchain.cmake requires -D MODULE=<id> (vulkan-loader|glslc|moltenvk)")
endif()

# Default destination: ~/.continuum/tools/vulkan-toolchain/<module>/<version>
if(NOT DEFINED DEST_DIR)
    if(DEFINED ENV{HOME})
        set(BASE_DIR "$ENV{HOME}/.continuum/tools/vulkan-toolchain")
    else()
        message(FATAL_ERROR "cannot determine HOME — set DEST_DIR explicitly or ensure HOME is defined")
    endif()
else()
    get_filename_component(BASE_DIR "${DEST_DIR}" REALPATH)
endif()

set(TARGET_DIR "${BASE_DIR}/${MODULE}")

# ── Module configuration (mirrors install-manifest.toml pins) ────────────────
# SHA-256 hashes are placeholders — filled from official releases before merger.

if(MODULE STREQUAL "vulkan-loader")
    set(VERSION "1.4.304")
    if(CMAKE_SYSTEM_NAME STREQUAL "Darwin")
        set(URL "https://github.com/KhronosGroup/Vulkan-Headers/releases/download/v1.4.304/SDK-install-1.4.304-macos.tar.gz")
        set(PLATFORM "macos")
    elseif(CMAKE_SYSTEM_NAME STREQUAL "Windows")
        set(URL "https://github.com/KhronosGroup/Vulkan-Headers/releases/download/v1.4.304/SDK-install-1.4.304.zip")
        set(PLATFORM "windows")
    else()
        set(URL "https://github.com/KhronosGroup/Vulkan-Headers/releases/download/v1.4.304/SDK-install-1.4.304-linux.tar.gz")
        set(PLATFORM "linux")
    endif()
    set(SHA256 "placeholder_sha256_vulkan_loader_${PLATFORM}")

elseif(MODULE STREQUAL "glslc")
    set(VERSION "1.4.260")
    if(CMAKE_SYSTEM_NAME STREQUAL "Windows")
        set(URL "https://github.com/KhronosGroup/glslang/releases/download/v1.4.260/glslc-1.4.260-Windows.zip")
        set(PLATFORM "windows")
    else()
        # glslc not required on macOS (uses MoltenVK directly)
        if(CMAKE_SYSTEM_NAME STREQUAL "Darwin")
            message(WARNING "glslc is not needed on macOS — skipping fetch")
            return()
        endif()
        set(URL "https://github.com/KhronosGroup/glslang/releases/download/v1.4.260/glslc-1.4.260-Linux.tar.gz")
        set(PLATFORM "linux")
    endif()
    set(SHA256 "placeholder_sha256_glslc_${PLATFORM}")

elseif(MODULE STREQUAL "moltenvk")
    set(VERSION "1.4.2")
    if(CMAKE_SYSTEM_NAME STREQUAL "Darwin")
        set(URL "https://github.com/KhronosGroup/MoltenVK/releases/download/v1.4.2/MoltenVK-macOS-1.4.2.zip")
        set(PLATFORM "macos")
    else()
        # MoltenVK is macOS-only
        message(WARNING "MoltenVK is macOS-only — skipping fetch on ${CMAKE_SYSTEM_NAME}")
        return()
    endif()
    set(SHA256 "placeholder_sha256_moltenvk_macos")

else()
    message(FATAL_ERROR "unknown MODULE '${MODULE}': expected vulkan-loader, glslc, or moltenvk")
endif()

set(MODULE_DIR "${TARGET_DIR}/${VERSION}")

# ── Idempotency check: if manifest exists and validates, skip fetch ──────────
set(MANIFEST_FILE "${MODULE_DIR}/manifest.sha256")
if(EXISTS "${MANIFEST_FILE}")
    message(STATUS "vulkan-toolchain ${MODULE} v${VERSION}: manifest found at ${MANIFEST_FILE}; validating...")

    # Read expected hashes from manifest.
    file(STRINGS "${MANIFEST_FILE}" MANIFEST_LINES)
    set(MANIFEST_VALID true)

    foreach(LINE IN LISTS MANIFEST_LINES)
        string(REGEX REPLACE "^([a-f0-9]+) (.+)$" "\\1" EXPECTED_HASH "${LINE}")
        string(REGEX REPLACE "^[a-f0-9]+ (.+)$" "\\2" FILE_PATH "${LINE}")

        if(EXPECTED_HASH STREQUAL "" OR FILE_PATH STREQUAL "")
            message(WARNING "malformed manifest line: ${LINE}")
            set(MANIFEST_VALID false)
            break()
        endif()

        set(FULL_PATH "${MODULE_DIR}/${FILE_PATH}")
        if(NOT EXISTS "${FULL_PATH}")
            message(STATUS "missing file in cache: ${FILE_PATH} — will re-fetch")
            set(MANIFEST_VALID false)
            break()
        endif()

        file(SHA256 "${FULL_PATH}" ACTUAL_HASH)
        if(NOT EXPECTED_HASH STREQUAL ACTUAL_HASH)
            message(STATUS "hash mismatch for ${FILE_PATH}: expected ${EXPECTED_HASH}, got ${ACTUAL_HASH} — will re-fetch")
            set(MANIFEST_VALID false)
            break()
        endif()
    endforeach()

    if(MANIFEST_VALID)
        message(STATUS "vulkan-toolchain ${MODULE} v${VERSION}: cache valid, skipping fetch")
        return()
    endif()
endif()

# ── Fetch archive ────────────────────────────────────────────────────────────
message(STATUS "vulkan-toolchain ${MODULE} v${VERSION}: fetching from ${URL}")

file(DOWNLOAD "${URL}" "${MODULE_DIR}.tmp/archive" SHOW_PROGRESS EXPECTED_HASH "${SHA256}" STATUS DOWNLOAD_STATUS)

list(GET DOWNLOAD_STATUS 0 STATUS_CODE)
if(NOT STATUS_CODE EQUAL 0)
    message(FATAL_ERROR "vulkan-toolchain fetch failed: ${DOWNLOAD_STATUS}")
endif()

# ── Extract archive ──────────────────────────────────────────────────────────
message(STATUS "extracting to ${MODULE_DIR}")

file(REMOVE_RECURSE "${MODULE_DIR}.tmp")
file(MAKE_DIRECTORY "${MODULE_DIR}.tmp")

if(URL MATCHES "\\.zip$")
    file(ARCHIVE_EXTRACT INPUT "${MODULE_DIR}.tmp/archive" DESTINATION "${MODULE_DIR}.tmp")
elseif(URL MATCHES "\\.tar\\.gz$")
    execute_process(
        COMMAND ${CMAKE_COMMAND} -E tar xfz "${MODULE_DIR}.tmp/archive"
        WORKING_DIRECTORY "${MODULE_DIR}.tmp"
        RESULT_VARIABLE EXTRACT_RESULT
    )
    if(NOT EXTRACT_RESULT EQUAL 0)
        message(FATAL_ERROR "failed to extract archive: ${EXTRACT_RESULT}")
    endif()
else()
    message(FATAL_ERROR "unsupported archive format: ${URL}")
endif()

# ── Write manifest and move into place ───────────────────────────────────────
file(GLOB_RECURSE ALL_FILES RELATIVE "${MODULE_DIR}.tmp" "*")
set(MANIFEST_CONTENT "")

foreach(FILE IN LISTS ALL_FILES)
    if(NOT FILE STREQUAL "manifest.sha256")
        file(SHA256 "${MODULE_DIR}.tmp/${FILE}" HASH)
        set(MANIFEST_CONTENT "${MANIFEST_CONTENT}${HASH} ${FILE}\n")
    endif()
endforeach()

file(WRITE "${MODULE_DIR}.tmp/manifest.sha256" "${MANIFEST_CONTENT}")

# Atomic move into place.
if(EXISTS "${MODULE_DIR}")
    file(REMOVE_RECURSE "${MODULE_DIR}")
endif()
file(RENAME "${MODULE_DIR}.tmp" "${MODULE_DIR}")

message(STATUS "vulkan-toolchain ${MODULE} v${VERSION}: installed to ${MODULE_DIR}")
