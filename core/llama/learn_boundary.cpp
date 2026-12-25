// In-place learning's native boundary (IN-PROCESS-LEARNING.md, L2), in our own file: llama.cpp
// common's one fresh-adapter writer (common_lora_write_fresh, which llama-server's /train also uses),
// the native measurements as one row shape, and a shadow's optimizer state written to a path.
// llama.h's measurement callbacks differ per source (an adapter's rows carry no role; an optimizer's
// carry its shadow and role); here each is adapted to one `continuum_row`, so Rust reads one shape.
// A throw stops here and its text reaches Rust (learn_boundary.h).
#include "learn_boundary.h"

#include "common.h"
#include "ggml-cpp.h"
#include "gguf.h"

#include <cmath>
#include <cstdio>
#include <memory>
#include <stdexcept>
#include <string>
#include <vector>

// A fresh shadow's geometry: the targets it adapts (comma separated) and how.
struct continuum_fresh {
    int32_t rank;
    float alpha;
    const char *targets;
    uint32_t seed;
    int32_t top_layers;
    const char *path; // where the adapter is written; empty to measure only
};

// where a shadow's optimizer state is written, and the binding it is written under
struct continuum_shadow_file {
    const char *path;
    const char *binding;
};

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
// Returns a continuum_outcome; a throw's text is in `thrown` (every entry point below takes one, never null).
extern "C" int continuum_lora_write_fresh(const llama_model *model, const continuum_fresh *fresh, const continuum_rows_sink *sink,
        continuum_thrown *thrown) noexcept {
    return continuum_guarded(*thrown, [&] {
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
        auto *measure = sink != nullptr ? adapter_row : nullptr;
        void *data = const_cast<continuum_rows_sink *>(sink);
        return common_lora_write_fresh(model, fresh->path, fresh->rank, fresh->alpha, named, fresh->seed, fresh->top_layers, measure, data);
    });
}

// What loading the adapter at `path` would hold, allocating nothing. Returns a continuum_outcome.
extern "C" int continuum_adapter_measure(llama_model *model, const char *path, const continuum_rows_sink *sink,
        continuum_thrown *thrown) noexcept {
    return continuum_guarded(*thrown, [&] { return llama_adapter_lora_measure(model, path, adapter_row, const_cast<continuum_rows_sink *>(sink)); });
}

// Whether every weight of the adapter at `path` is a finite number: done when they all are, refused when one is not. A
// file that cannot be read, or a tensor that is not F32 (what llama_adapter_lora_save writes), answers nothing about its
// weights: it throws, so it fails with its own cause and never reads as "not finite". Returns a continuum_outcome.
extern "C" int continuum_adapter_file_finite(const char *path, continuum_thrown *thrown) noexcept {
    return continuum_guarded(*thrown, [&] {
        ggml_context *tensors = nullptr;
        const gguf_context_ptr file(gguf_init_from_file(path, {/*.no_alloc =*/false, /*.ctx =*/&tensors}));
        const ggml_context_ptr held(tensors);
        if (!file || !held) {
            throw std::runtime_error("the adapter file could not be read");
        }
        for (int64_t i = 0; i < gguf_get_n_tensors(file.get()); ++i) {
            const char *name = gguf_get_tensor_name(file.get(), i);
            const ggml_tensor *tensor = ggml_get_tensor(held.get(), name);
            if (tensor == nullptr || tensor->type != GGML_TYPE_F32) {
                throw std::runtime_error(std::string("the adapter file's tensor is missing or not F32: ") + name);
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
        const continuum_rows_sink *sink, continuum_thrown *thrown) noexcept {
    return continuum_guarded(*thrown, [&] { return llama_opt_learn_cost(ctx, params, tile, reply, lesson, optimizer_row, const_cast<continuum_rows_sink *>(sink)); });
}

extern "C" int continuum_opt_in_place_cost(llama_context *ctx, llama_opt_params params, uint32_t rows, uint32_t context,
        const continuum_rows_sink *sink, continuum_thrown *thrown) noexcept {
    return continuum_guarded(*thrown, [&] { return llama_opt_in_place_cost(ctx, params, rows, context, optimizer_row, const_cast<continuum_rows_sink *>(sink)); });
}

// Write `shadow`'s optimizer state to `path`, bound to `binding` (the generation's identity the caller
// also records in its manifest). Returns a continuum_outcome (refused: the reason is llama_opt_failure's, so a file
// that would not open or close, which that never names, throws). The file is closed whatever happens.
extern "C" int continuum_opt_shadow_state_write_path(llama_context *ctx, const llama_adapter_lora *shadow,
        const continuum_shadow_file *file, continuum_thrown *thrown) noexcept {
    return continuum_guarded(*thrown, [&] {
        std::unique_ptr<FILE, int (*)(FILE *)> out(std::fopen(file->path, "wb"), &std::fclose);
        if (!out) {
            throw std::runtime_error("the optimizer state file could not be opened for writing");
        }
        const bool written = llama_opt_shadow_state_write(ctx, shadow, out.get(), file->binding);
        const bool closed = std::fclose(out.release()) == 0; // closed on every path that returns
        if (written && !closed) {
            throw std::runtime_error("the optimizer state was written but its file did not close: its bytes may not be on disk");
        }
        return written; // a failed write's own cause is this call's, whatever the close did
    });
}
