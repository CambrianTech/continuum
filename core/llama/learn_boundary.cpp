// In-place learning's native boundary (IN-PROCESS-LEARNING.md, L2), in our own file: llama.cpp
// common's one fresh-adapter writer (common_lora_write_fresh, which llama-server's /train also uses),
// the native measurements as one row shape, and a shadow's optimizer state written to a path.
// llama.h's measurement callbacks differ per source (an adapter's rows carry no role; an optimizer's
// carry its shadow and role); here each is adapted to one `continuum_row`, so Rust reads one shape.
// Exceptions terminate on this side of the Rust FFI boundary.
#include "common.h"
#include "ggml-cpp.h"
#include "gguf.h"

#include <cmath>
#include <cstdio>
#include <exception>
#include <memory>
#include <new>
#include <stdexcept>
#include <string>
#include <vector>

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

// A fresh shadow's geometry: the targets it adapts (comma separated) and how.
struct continuum_fresh {
    int32_t rank;
    float alpha;
    const char *targets;
    uint32_t seed;
    int32_t top_layers;
};

// What a boundary call did, as Rust reads it (safe/learn/shadow.rs `Native`). A failure native code
// throws is caught HERE: an exception through these noexcept functions is std::terminate (the 5090,
// 2026-11-26: std::bad_alloc while measuring aborted the core), and a caught one is told apart from a
// refusal, so Rust never reads a stale native failure string for it.
enum continuum_outcome : int {
    CONTINUUM_DONE = 0,
    CONTINUUM_REFUSED = 1, // native code refused; its own failure string is this call's
    CONTINUUM_NO_MEMORY = 2, // an allocation failed (std::bad_alloc)
    CONTINUUM_THREW = 3, // any other exception
};

// Where a call says why it failed: Rust's own text for THIS call (safe/learn/shadow.rs `Said`), handed in by the
// caller and filled before the call returns, so a failure's reason travels with its outcome and never through a
// global a later call could overwrite or an earlier one leave behind.
struct continuum_said {
    void (*text)(const char *text, void *data);
    void *data;
};

static void say(const continuum_said *said, const char *text) {
    said->text(text, said->data);
}

// One boundary call's own channels back to Rust: where measured rows go (null for a call that measures nothing) and
// where its failure is said.
struct continuum_call {
    const continuum_rows_sink *sink;
    continuum_said said;
};

// An optimizer state file: where it is written and the generation identity it is bound to (recorded in the manifest).
struct continuum_state_file {
    const char *path;
    const char *binding;
};

// Run `call`, its bool answer as done or refused, a throw as the failure it is with what it said. Every exception is
// caught here because one through these noexcept functions is std::terminate; none is dropped: a std::exception says
// its what(), and any other is THREW with nothing said, which Rust names as such.
template <typename F> static int guarded(const continuum_call *channels, F call) noexcept {
    try {
        return call() ? CONTINUUM_DONE : CONTINUUM_REFUSED;
    } catch (const std::bad_alloc &) {
        return CONTINUUM_NO_MEMORY;
    } catch (const std::exception & e) {
        say(&channels->said, e.what());
        return CONTINUUM_THREW;
    } catch (...) {
        return CONTINUUM_THREW;
    }
}

static void adapter_row(const char *device, const char *buffer_type, size_t bytes, bool host, void *data) {
    const auto *sink = static_cast<const continuum_rows_sink *>(data);
    const continuum_row row{device, buffer_type, nullptr, bytes, host};
    sink->row(&row, sink->data);
}

static void optimizer_row(const llama_adapter_lora * /*shadow*/, const char *device, const char *buffer_type,
        const char *kind, size_t bytes, bool host, void *data) {
    const auto *sink = static_cast<const continuum_rows_sink *>(data);
    const continuum_row row{device, buffer_type, kind, bytes, host};
    sink->row(&row, sink->data);
}

// Write a fresh adapter at `path` for every target the model has. With a `sink` it writes nothing and
// reports each tensor's bytes there (common's dry run); without one it writes the file.
// Returns a continuum_outcome.
extern "C" int continuum_lora_write_fresh(const llama_model *model, const char *path, const continuum_fresh *fresh,
        const continuum_call *channels) noexcept {
    return guarded(channels, [&] {
        std::vector<std::string> named;
        const std::string targets(fresh->targets);
        size_t start = 0;
        while (start <= targets.size()) {
            const size_t comma = targets.find(',', start);
            const size_t end = comma == std::string::npos ? targets.size() : comma;
            if (end > start) {
                named.push_back(targets.substr(start, end - start));
            }
            if (comma == std::string::npos) {
                break;
            }
            start = comma + 1;
        }
        auto *measure = channels->sink != nullptr ? adapter_row : nullptr;
        void *data = const_cast<continuum_rows_sink *>(channels->sink);
        return common_lora_write_fresh(model, path, fresh->rank, fresh->alpha, named, fresh->seed, fresh->top_layers, measure, data);
    });
}

// What loading the adapter at `path` would hold, allocating nothing. Returns a continuum_outcome.
extern "C" int continuum_adapter_measure(llama_model *model, const char *path, const continuum_call *channels) noexcept {
    return guarded(channels, [&] { return llama_adapter_lora_measure(model, path, adapter_row, const_cast<continuum_rows_sink *>(channels->sink)); });
}

// Whether every weight of the adapter at `path` is a finite number: done when they all are, refused when one is not.
// A file that cannot be read, or a tensor that is not F32 (what llama_adapter_lora_save writes), is no answer at all:
// it throws, so it fails with its reason instead of reading as "not finite". Returns a continuum_outcome.
extern "C" int continuum_adapter_file_finite(const char *path, const continuum_call *channels) noexcept {
    return guarded(channels, [&] {
        ggml_context *tensors = nullptr;
        const gguf_context_ptr file(gguf_init_from_file(path, {/*.no_alloc =*/false, /*.ctx =*/&tensors}));
        const ggml_context_ptr held(tensors);
        if (!file || !held) {
            throw std::runtime_error("the adapter file could not be read"); // no path: reasons reach shared probes
        }
        for (int64_t i = 0; i < gguf_get_n_tensors(file.get()); ++i) {
            const char *name = gguf_get_tensor_name(file.get(), i);
            const ggml_tensor *tensor = ggml_get_tensor(held.get(), name);
            if (tensor == nullptr) {
                throw std::runtime_error(std::string("the adapter file names a tensor it does not hold: ") + name);
            }
            if (tensor->type != GGML_TYPE_F32) {
                throw std::runtime_error(std::string("the adapter's tensor is not F32: ") + name);
            }
            const auto *weights = static_cast<const float *>(tensor->data);
            for (int64_t at = 0; at < ggml_nelements(tensor); ++at) {
                if (!std::isfinite(weights[at])) {
                    return false;
                }
            }
        }
        return true;
    });
}

// What learning a reply of `reply` rows ending a lesson of `lesson` rows, in tiles of `tile` rows, would hold
// (llama_opt_learn_cost), as rows, allocating nothing on the device: its optimizer's state, the walk's host memory, and
// per buffer the shared compute its largest tile needs in all and what the buffer already holds.
extern "C" int continuum_opt_learn_cost(llama_context *ctx, llama_opt_params params, uint32_t tile, uint32_t reply, uint32_t lesson,
        const continuum_call *channels) noexcept {
    return guarded(channels, [&] { return llama_opt_learn_cost(ctx, params, tile, reply, lesson, optimizer_row, const_cast<continuum_rows_sink *>(channels->sink)); });
}

extern "C" int continuum_opt_in_place_cost(llama_context *ctx, llama_opt_params params, uint32_t rows, uint32_t context,
        const continuum_call *channels) noexcept {
    return guarded(channels, [&] { return llama_opt_in_place_cost(ctx, params, rows, context, optimizer_row, const_cast<continuum_rows_sink *>(channels->sink)); });
}

// Write `shadow`'s optimizer state to `path`, bound to `binding` (the generation's identity the caller
// also records in its manifest). Returns a continuum_outcome (refused: the reason is llama_opt_failure's).
// The file is closed whatever happens, and checked closed when it was written.
extern "C" int continuum_opt_shadow_state_write_path(llama_context *ctx, const llama_adapter_lora *shadow,
        const continuum_state_file *into, const continuum_call *channels) noexcept {
    return guarded(channels, [&] {
        std::unique_ptr<FILE, int (*)(FILE *)> file(std::fopen(into->path, "wb"), &std::fclose);
        if (!file) {
            throw std::runtime_error("the optimizer state file could not be opened for writing"); // no path: shared probes
        }
        const bool written = llama_opt_shadow_state_write(ctx, shadow, file.get(), into->binding);
        const bool closed = std::fclose(file.release()) == 0; // closed on every path, and checked
        if (!written) {
            return false; // the write's own cause (llama_opt_failure) is this call's, whatever the close did
        }
        if (!closed) {
            throw std::runtime_error("the optimizer state file was written but could not be closed: its bytes may not be on disk");
        }
        return true;
    });
}
