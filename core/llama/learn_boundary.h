// The learning boundary's one guard (learn_boundary.cpp, and the probe its tests call): how a call into native
// code is answered to Rust. A throw stops here (an exception through a noexcept function is std::terminate; the
// 5090, 2026-11-26: std::bad_alloc while measuring aborted the core), and what it said is copied while it lives,
// into the caller's own buffer for this one call, so Rust reads this call's reason and never one a previous call
// left (Codex on b32e31b7). The text is the node's own: Rust writes it to the node's log and exports only the
// exception's standard kind and a fingerprint of the text (Codex on #6511: what() can hold any path, on any OS).
// Before this the text was dropped: every refusal read "native code threw" (the M5, 2026-12-22 02:25Z and
// 02:37Z, learn_cost), whatever had failed.
#pragma once

#include <cstddef>
#include <exception>
#include <new>
#include <stdexcept>
#include <system_error>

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

// What a throw said, for this call only, in fixed buffers: copying allocates nothing, so it holds on the way out
// of any throw. `kind` is its standard family (continuum_thrown_kind); `truncated` says the text went on past
// its buffer.
struct continuum_thrown {
    char text[256];
    size_t len;
    bool truncated;
    int kind;
};

// A std::exception's family, by the standard's own hierarchy, the most derived first: the same on every compiler,
// where a type name is not (Itanium "St13runtime_error", MSVC "class std::runtime_error").
enum continuum_thrown_kind : int {
    CONTINUUM_KIND_OTHER = 0, // a std::exception of no family below
    CONTINUUM_KIND_OUT_OF_RANGE = 1,
    CONTINUUM_KIND_LENGTH = 2,
    CONTINUUM_KIND_INVALID_ARGUMENT = 3,
    CONTINUUM_KIND_DOMAIN = 4,
    CONTINUUM_KIND_LOGIC = 5,
    CONTINUUM_KIND_SYSTEM = 6, // std::system_error, and the file and stream errors built on it
    CONTINUUM_KIND_RANGE = 7,
    CONTINUUM_KIND_OVERFLOW = 8,
    CONTINUUM_KIND_UNDERFLOW = 9,
    CONTINUUM_KIND_RUNTIME = 10,
};

inline int continuum_kind_of(const std::exception &e) noexcept {
    if (dynamic_cast<const std::out_of_range *>(&e)) return CONTINUUM_KIND_OUT_OF_RANGE;
    if (dynamic_cast<const std::length_error *>(&e)) return CONTINUUM_KIND_LENGTH;
    if (dynamic_cast<const std::invalid_argument *>(&e)) return CONTINUUM_KIND_INVALID_ARGUMENT;
    if (dynamic_cast<const std::domain_error *>(&e)) return CONTINUUM_KIND_DOMAIN;
    if (dynamic_cast<const std::logic_error *>(&e)) return CONTINUUM_KIND_LOGIC;
    if (dynamic_cast<const std::system_error *>(&e)) return CONTINUUM_KIND_SYSTEM;
    if (dynamic_cast<const std::range_error *>(&e)) return CONTINUUM_KIND_RANGE;
    if (dynamic_cast<const std::overflow_error *>(&e)) return CONTINUUM_KIND_OVERFLOW;
    if (dynamic_cast<const std::underflow_error *>(&e)) return CONTINUUM_KIND_UNDERFLOW;
    if (dynamic_cast<const std::runtime_error *>(&e)) return CONTINUUM_KIND_RUNTIME;
    return CONTINUUM_KIND_OTHER;
}

// What a boundary call did, as Rust reads it (safe/learn/shadow.rs `Native`).
enum continuum_outcome : int {
    CONTINUUM_DONE = 0,
    CONTINUUM_REFUSED = 1, // native code refused; its own failure string is this call's
    CONTINUUM_NO_MEMORY = 2, // an allocation failed (std::bad_alloc)
    CONTINUUM_THREW = 3, // a std::exception; its what() is in the call's continuum_thrown
    CONTINUUM_THREW_FOREIGN = 4, // a throw that is not a std::exception: it carries no text
};

// Copy `from` into `into`, cut to fit; whether it was cut.
template <size_t N> bool continuum_copy_cut(char (&into)[N], const char *from, size_t &len) noexcept {
    size_t at = 0;
    for (; at + 1 < N && from[at] != '\0'; ++at) {
        into[at] = from[at];
    }
    into[at] = '\0';
    len = at;
    return from[at] != '\0';
}

// Copy what `e` said and its type into `thrown` while `e` is alive.
inline void continuum_keep_thrown(continuum_thrown &thrown, const std::exception &e) noexcept {
    thrown.truncated = continuum_copy_cut(thrown.text, e.what(), thrown.len);
    thrown.kind = continuum_kind_of(e);
}

// Run `call`, its bool answer as done or refused, a throw as the failure it is, with its text when it has one.
template <typename F> int continuum_guarded(continuum_thrown &thrown, F call) noexcept {
    thrown.len = 0;
    thrown.truncated = false;
    thrown.text[0] = '\0';
    thrown.kind = CONTINUUM_KIND_OTHER;
    try {
        return call() ? CONTINUUM_DONE : CONTINUUM_REFUSED;
    } catch (const std::bad_alloc &) {
        return CONTINUUM_NO_MEMORY;
    } catch (const std::exception &e) {
        continuum_keep_thrown(thrown, e);
        return CONTINUUM_THREW;
    } catch (...) {
        return CONTINUUM_THREW_FOREIGN;
    }
}
