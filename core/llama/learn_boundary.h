// The learning boundary's one guard (learn_boundary.cpp, and the probe its tests call): how a call into native
// code is answered to Rust. A throw stops here (an exception through a noexcept function is std::terminate; the
// 5090, 2026-11-26: std::bad_alloc while measuring aborted the core), and what it said is copied while it lives,
// into the caller's own buffer for this one call, so Rust reads this call's reason and never one a previous call
// left (Codex on b32e31b7). Before this the text was dropped: every refusal read "native code threw" (the M5,
// 2026-12-22 02:25Z and 02:37Z, learn_cost), whatever had failed.
#pragma once

#include <cstddef>
#include <exception>
#include <new>

// One measured row: where it lives, what it is held for (null for an adapter's weights), its size.
struct continuum_row {
    const char *device;
    const char *buffer_type;
    const char *role;
    size_t bytes;
    bool host;
};

// Where measured rows go: Rust's one callback and its data.
struct continuum_rows_sink {
    void (*row)(const continuum_row *row, void *data);
    void *data;
};

// What a throw said, for this call only. A fixed buffer: copying the text allocates nothing, so it holds on the
// way out of any throw. `truncated` says the text went on past it.
struct continuum_thrown {
    char text[256];
    size_t len;
    bool truncated;
};

// What a boundary call did, as Rust reads it (safe/learn/shadow.rs `Native`).
enum continuum_outcome : int {
    CONTINUUM_DONE = 0,
    CONTINUUM_REFUSED = 1, // native code refused; its own failure string is this call's
    CONTINUUM_NO_MEMORY = 2, // an allocation failed (std::bad_alloc)
    CONTINUUM_THREW = 3, // a std::exception; its what() is in the call's continuum_thrown
    CONTINUUM_THREW_FOREIGN = 4, // a throw that is not a std::exception: it carries no text
};

// Copy `what` into `thrown` while the exception that owns it is alive.
inline void continuum_keep_thrown(continuum_thrown &thrown, const char *what) noexcept {
    size_t at = 0;
    for (; at + 1 < sizeof thrown.text && what[at] != '\0'; ++at) {
        thrown.text[at] = what[at];
    }
    thrown.text[at] = '\0';
    thrown.len = at;
    thrown.truncated = what[at] != '\0';
}

// Run `call`, its bool answer as done or refused, a throw as the failure it is, with its text when it has one.
template <typename F> int continuum_guarded(continuum_thrown &thrown, F call) noexcept {
    thrown.len = 0;
    thrown.truncated = false;
    thrown.text[0] = '\0';
    try {
        return call() ? CONTINUUM_DONE : CONTINUUM_REFUSED;
    } catch (const std::bad_alloc &) {
        return CONTINUUM_NO_MEMORY;
    } catch (const std::exception &e) {
        continuum_keep_thrown(thrown, e.what());
        return CONTINUUM_THREW;
    } catch (...) {
        return CONTINUUM_THREW_FOREIGN;
    }
}
